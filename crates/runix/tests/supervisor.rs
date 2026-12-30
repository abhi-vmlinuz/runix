//! Milestone 3 integration tests: run the real `runix` binary in subreaper
//! mode with temporary unit directories and verify supervision behavior:
//! cgroup placement, log capture, signal shutdown, restart backoff, start
//! limit, ordering, oneshot handling, missing requirements and cycle errors.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::Duration;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempUnits {
    dir: PathBuf,
}

impl TempUnits {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "runix-supervisor-test-{}-{}-{n}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.dir.join(name), content).unwrap();
    }
}

impl Drop for TempUnits {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct RunResult {
    status: std::process::ExitStatus,
    stderr: String,
}

fn run_runix(dir: &Path, args: &[&str], run_for: Duration) -> RunResult {
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut cmd = Command::new(bin);
    cmd.args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn runix");
    let pid = child.id() as i32;
    sleep(run_for);
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    RunResult { status, stderr }
}

/// True if the calling process has a writable delegated cgroup v2 directory.
fn host_cgroup_available() -> bool {
    let Ok(cgroups) = fs::read_to_string("/proc/self/cgroup") else {
        return false;
    };
    let Some(rel) = cgroups.lines().find_map(|l| l.strip_prefix("0::")) else {
        return false;
    };
    let Ok(mounts) = fs::read_to_string("/proc/self/mounts") else {
        return false;
    };
    let Some(mount) = mounts.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let _ = fields.next()?;
        let target = fields.next()?;
        let fstype = fields.next()?;
        (fstype == "cgroup2").then(|| PathBuf::from(target))
    }) else {
        return false;
    };
    let mut dir = mount;
    for part in rel
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
    {
        dir.push(part);
    }
    let probe = dir.join(format!("runix-probe-{}", std::process::id()));
    match fs::create_dir(&probe) {
        Ok(()) => {
            let _ = fs::remove_dir(&probe);
            true
        }
        Err(_) => false,
    }
}

#[test]
fn starts_unit_in_cgroup_captures_logs_and_stops_on_sigterm() {
    let units = TempUnits::new("cgroup");
    units.write(
        "demo.service",
        r#"
[Unit]
Description=Demo service

[Service]
Type=simple
Restart=no
ExecStart=/bin/sh -c 'echo "DEMO_CGROUP=$(cat /proc/self/cgroup)"; echo "hello from demo"; trap "" TERM; while true; do sleep 0.2; done'
"#,
    );
    let result = run_runix(&units.dir, &["demo.service"], Duration::from_millis(700));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(stderr.contains("mode Subreaper"), "{stderr}");
    assert!(stderr.contains("loaded 1 unit(s)"), "{stderr}");
    assert!(stderr.contains("started demo.service (pid "), "{stderr}");
    assert!(
        stderr.contains("runix: demo.service: DEMO_CGROUP=0::"),
        "service cgroup line missing:\n{stderr}"
    );
    assert!(
        stderr.contains("runix: demo.service: hello from demo"),
        "service log line missing:\n{stderr}"
    );
    assert!(
        stderr.contains("stopping demo.service: sending SIGTERM"),
        "{stderr}"
    );
    assert!(
        stderr.contains("sent cgroup.kill to demo.service"),
        "{stderr}"
    );
    assert!(
        stderr.contains("subreaper mode: exiting cleanly"),
        "{stderr}"
    );

    if host_cgroup_available() && stderr.contains("cgroups active: ") {
        let base = stderr
            .lines()
            .find_map(|line| line.strip_prefix("runix: cgroups active: "))
            .unwrap();
        assert!(base.contains("/runix-"), "unexpected base: {base}");
        let unit_cgroup = format!("{base}/demo.service");
        let rel_cgroup = unit_cgroup
            .strip_prefix("/sys/fs/cgroup")
            .unwrap_or(&unit_cgroup);
        assert!(
            stderr.contains(&format!("DEMO_CGROUP=0::{rel_cgroup}")),
            "service was not placed in {rel_cgroup}:\n{stderr}"
        );
        assert!(
            !Path::new(&unit_cgroup).exists(),
            "unit cgroup should be removed after shutdown: {unit_cgroup}"
        );
    } else if host_cgroup_available() {
        panic!("host cgroup is writable but runix did not activate cgroups:\n{stderr}");
    }
}

#[test]
fn full_console_pipe_does_not_block_supervision_or_shutdown() {
    let units = TempUnits::new("console-full");
    units.write(
        "noisy.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'yes x | head -c 300000; exec sleep 30'\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("noisy.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    // Hold the read end without draining it so the console pipe fills up.
    let stderr = child.stderr.take().unwrap();
    sleep(Duration::from_millis(450));
    let pid = child.id() as i32;
    let started = std::time::Instant::now();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if started.elapsed() < Duration::from_secs(2) => {
                sleep(Duration::from_millis(10));
            }
            None => {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
                panic!("runix blocked on a full console pipe");
            }
        }
    };
    drop(stderr);
    assert!(status.success(), "runix status: {status}");
}

#[test]
fn restart_backoff_and_start_limit() {
    let units = TempUnits::new("restart");
    units.write(
        "crash.service",
        r#"
[Unit]
Description=Always crashing service

[Service]
Type=simple
Restart=always
RestartSec=50ms
ExecStart=/bin/sh -c 'exit 1'
"#,
    );
    let result = run_runix(&units.dir, &["crash.service"], Duration::from_millis(2500));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    for (attempt, delay) in [(1, 50), (2, 100), (3, 200), (4, 400), (5, 800)] {
        let expected =
            format!("scheduling restart of crash.service in {delay}ms (attempt {attempt})");
        assert!(
            stderr.contains(&expected),
            "missing '{expected}':\n{stderr}"
        );
    }
    assert!(
        stderr.contains("start limit reached for crash.service: 5 starts within 10s; giving up"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("started crash.service (pid ").count(),
        5,
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("(crash.service) exited with code 1").count(),
        5,
        "{stderr}"
    );
}

#[test]
fn ordering_oneshot_failure_and_missing_requires() {
    let units = TempUnits::new("order");
    units.write(
        "b.service",
        "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo b-ran'\n",
    );
    units.write(
        "a.service",
        "[Unit]\nAfter=b.service\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo a-ran'\n",
    );
    units.write(
        "fail.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'echo fail-ran; exit 1'\n",
    );
    units.write(
        "broken.service",
        "[Unit]\nRequires=missing.service\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo broken-ran'\n",
    );

    let result = run_runix(&units.dir, &[], Duration::from_millis(500));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(stderr.contains("loaded 4 unit(s)"), "{stderr}");

    let pos_b = stderr.find("started b.service (pid ").expect("b started");
    let pos_a = stderr.find("started a.service (pid ").expect("a started");
    assert!(
        pos_b < pos_a,
        "b.service must start before a.service:\n{stderr}"
    );

    assert!(stderr.contains("runix: b.service: b-ran"), "{stderr}");
    assert!(stderr.contains("runix: a.service: a-ran"), "{stderr}");
    // oneshot exits 0 -> stopped, no restart
    assert!(stderr.contains("runix: a.service: stopped"), "{stderr}");
    assert!(
        !stderr.contains("scheduling restart of a.service"),
        "{stderr}"
    );

    // failing unit with Restart=no stays failed and does not restart
    assert!(stderr.contains("runix: fail.service: fail-ran"), "{stderr}");
    assert!(
        stderr.contains("runix: error: fail.service: main process exited with code 1"),
        "{stderr}"
    );
    assert!(
        stderr.contains("runix: error: fail.service: last output: fail-ran"),
        "{stderr}"
    );
    assert!(
        stderr.contains("runix: error: fail.service: failed"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of fail.service"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("started fail.service (pid ").count(),
        1,
        "{stderr}"
    );

    // missing Requires= prevents start
    assert!(
        stderr.contains("not starting broken.service: missing required unit(s) missing.service"),
        "{stderr}"
    );
    assert!(!stderr.contains("broken-ran"), "{stderr}");
    assert!(!stderr.contains("started broken.service"), "{stderr}");
}

#[test]
fn working_directory_environment_pre_and_stop_commands() {
    let units = TempUnits::new("hooks");
    units.write(
        "pre.service",
        r#"
[Unit]
Description=ExecStartPre / ExecStop / env / cwd
[Service]
Type=notify
Restart=no
WorkingDirectory=/tmp
Environment=GREETING=hello
ExecStartPre=/bin/sh -c 'echo pre-ran >&2'
ExecStart=/bin/sh -c 'echo "main-ran pwd=$(pwd) greeting=$GREETING"; exec sleep 30'
ExecStop=/bin/sh -c 'echo stop-ran >&2'
"#,
    );
    units.write(
        "badpre.service",
        r#"
[Service]
Type=simple
Restart=no
ExecStartPre=/bin/sh -c 'echo pre-failing >&2; exit 1'
ExecStart=/bin/sh -c 'echo main-should-not-run'
"#,
    );
    let result = run_runix(&units.dir, &[], Duration::from_millis(600));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    // ExecStartPre/ExecStop output inherits the console (stderr in this test).
    assert!(stderr.contains("runix: pre.service: pre-ran"), "{stderr}");
    assert!(
        stderr.contains("runix: pre.service: main-ran pwd=/tmp greeting=hello"),
        "{stderr}"
    );
    assert!(stderr.contains("runix: pre.service: stop-ran"), "{stderr}");
    // Type=notify waits for READY=1 on NOTIFY_SOCKET
    assert!(
        stderr.contains("pre.service: waiting for READY=1 on NOTIFY_SOCKET"),
        "{stderr}"
    );
    // order: pre -> main -> stop
    let pre = stderr.find("runix: pre.service: pre-ran").unwrap();
    let main = stderr.find("runix: pre.service: main-ran").unwrap();
    let stop = stderr.find("runix: pre.service: stop-ran").unwrap();
    assert!(pre < main && main < stop, "{stderr}");

    // ExecStartPre failure prevents ExecStart and marks the unit failed
    assert!(stderr.contains("pre-failing"), "{stderr}");
    assert!(
        stderr.contains("runix: error: badpre.service: ExecStartPre failed"),
        "{stderr}"
    );
    assert!(!stderr.contains("main-should-not-run"), "{stderr}");
    assert!(!stderr.contains("started badpre.service"), "{stderr}");
}

#[test]
fn forking_parent_exit_keeps_service_running_in_cgroup() {
    let units = TempUnits::new("forking");
    units.write(
        "forks.service",
        r#"
[Unit]
Description=Forking service
[Service]
Type=forking
Restart=no
ExecStart=/bin/sh -c '(sleep 30) & echo parent-done; exit 0'
"#,
    );
    let result = run_runix(&units.dir, &["forks.service"], Duration::from_millis(600));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("runix: forks.service: parent-done"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "forks.service: forking parent exited 0; service stays running (cgroup managed, no PIDFile)"
        ),
        "{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of forks.service"),
        "{stderr}"
    );
    // The background sleep is still alive at shutdown and must be stopped
    // (killed via cgroup/SIGTERM) so runix exits promptly.
    assert!(
        stderr.contains("stopping forks.service: sending SIGTERM")
            || stderr.contains("sent cgroup.kill to forks.service"),
        "{stderr}"
    );
    assert!(
        stderr.contains("subreaper mode: exiting cleanly"),
        "{stderr}"
    );
}

#[test]
fn oneshot_runs_all_execstart_lines_in_order() {
    let units = TempUnits::new("oneshot-multi");
    units.write(
        "multi.service",
        r#"
[Unit]
Description=Multi ExecStart oneshot
[Service]
Type=oneshot
Restart=no
ExecStart=/bin/sh -c 'echo part1'
ExecStart=/bin/sh -c 'echo part2'
ExecStart=/bin/sh -c 'echo part3'
"#,
    );
    let result = run_runix(&units.dir, &["multi.service"], Duration::from_millis(500));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    let p1 = stderr
        .find("runix: multi.service: part1")
        .unwrap_or_else(|| panic!("{stderr}"));
    let p2 = stderr
        .find("runix: multi.service: part2")
        .unwrap_or_else(|| panic!("{stderr}"));
    let p3 = stderr
        .find("runix: multi.service: part3")
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(p1 < p2 && p2 < p3, "{stderr}");
    assert_eq!(
        stderr.matches("started multi.service (pid ").count(),
        3,
        "{stderr}"
    );
    assert!(stderr.contains("runix: multi.service: stopped"), "{stderr}");
    assert!(
        !stderr.contains("scheduling restart of multi.service"),
        "{stderr}"
    );
}

#[test]
fn service_environment_is_clean_and_unit_env_applies() {
    let units = TempUnits::new("env");
    units.write(
        "env.service",
        r#"
[Service]
Type=oneshot
Restart=no
Environment=CUSTOM=hello
ExecStart=/bin/sh -c 'echo "leak=$$RUNIX_LEAK_TEST custom=$$CUSTOM path=$$PATH"'
"#,
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("env.service")
        .env("RUNIX_LEAK_TEST", "should-not-leak")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(400));
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains(
            "runix: env.service: leak= custom=hello path=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        ),
        "unexpected env:\n{stderr}"
    );
    assert!(!stderr.contains("should-not-leak"), "{stderr}");
}

#[test]
fn user_and_group_directives_accept_current_identity() {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let units = TempUnits::new("identity");
    units.write(
        "ident.service",
        &format!(
            "[Service]\nType=oneshot\nRestart=no\nUser={uid}\nGroup={gid}\nExecStart=/bin/sh -c 'echo identity-ok'\n"
        ),
    );
    let result = run_runix(&units.dir, &["ident.service"], Duration::from_millis(400));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("runix: ident.service: identity-ok"),
        "{stderr}"
    );
    assert!(stderr.contains("started ident.service (pid "), "{stderr}");
}

#[test]
fn dropin_overrides_supervised_unit() {
    let units = TempUnits::new("dropin");
    units.write(
        "one.service",
        "[Service]\nType=oneshot\nRestart=no\nEnvironment=SOURCE=base\nExecStart=/bin/sh -c 'echo source=$$SOURCE'\n",
    );
    let dropin_dir = units.dir.join("one.service.d");
    fs::create_dir_all(&dropin_dir).unwrap();
    fs::write(
        dropin_dir.join("10-override.conf"),
        "[Service]\nEnvironment=SOURCE=dropin\nExecStart=\nExecStart=/bin/sh -c 'echo source=$$SOURCE from-dropin'\n",
    )
    .unwrap();
    let result = run_runix(&units.dir, &["one.service"], Duration::from_millis(400));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("runix: one.service: source=dropin from-dropin"),
        "{stderr}"
    );
    assert!(!stderr.contains("source=base"), "{stderr}");
}

#[test]
fn start_limit_is_configurable_per_unit() {
    let units = TempUnits::new("limit");
    units.write(
        "limited.service",
        r#"
[Unit]
StartLimitBurst=2
StartLimitIntervalSec=10s
[Service]
Type=simple
Restart=always
RestartSec=10ms
ExecStart=/bin/sh -c 'exit 1'
"#,
    );
    let result = run_runix(&units.dir, &["limited.service"], Duration::from_millis(500));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("scheduling restart of limited.service in 10ms (attempt 1)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("start limit reached for limited.service: 2 starts within 10s; giving up"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("started limited.service (pid ").count(),
        2,
        "{stderr}"
    );
}

#[test]
fn forking_pidfile_is_read_and_tracked() {
    let units = TempUnits::new("forkpid");
    let pidfile = units.dir.join("forks.pid");
    units.write(
        "forks.service",
        &format!(
            "[Service]\nType=forking\nRestart=no\nPIDFile={}\nExecStart=/bin/sh -c 'sleep 30 & echo $! > {}; exit 0'\n",
            pidfile.display(),
            pidfile.display()
        ),
    );
    let result = run_runix(&units.dir, &["forks.service"], Duration::from_millis(700));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("forks.service: forking parent exited 0; main pid from PIDFile"),
        "{stderr}"
    );
    assert!(
        stderr.contains("stopping forks.service: sending SIGTERM to 1 process(es)"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of forks.service"),
        "{stderr}"
    );
}

#[test]
fn forking_pidfile_created_after_parent_exit_is_polled_without_blocking() {
    let units = TempUnits::new("delayed-pidfile");
    let pidfile = units.dir.join("delayed.pid");
    let helper = units.dir.join("daemon.py");
    fs::write(
        &helper,
        r#"import os, sys, time
time.sleep(0.06)
with open(sys.argv[1], "w") as f:
    f.write(str(os.getpid()))
time.sleep(30)
"#,
    )
    .unwrap();
    units.write(
        "delayed.service",
        &format!(
            "[Service]\nType=forking\nRestart=no\nPIDFile={}\nExecStart=/bin/sh -c '/usr/bin/python3 {} {} & exit 0'\n",
            pidfile.display(),
            helper.display(),
            pidfile.display()
        ),
    );
    let result = run_runix(&units.dir, &["delayed.service"], Duration::from_millis(700));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("delayed.service: forking parent exited 0; main pid from PIDFile"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of delayed.service"),
        "{stderr}"
    );
}

#[test]
fn forking_cgroup_empty_is_detected() {
    let units = TempUnits::new("forkempty");
    units.write(
        "forks2.service",
        r#"
[Service]
Type=forking
Restart=no
ExecStart=/bin/sh -c 'sleep 0.3 & exit 0'
"#,
    );
    let result = run_runix(&units.dir, &["forks2.service"], Duration::from_millis(900));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains(
            "forking parent exited 0; service stays running (cgroup managed, no PIDFile)"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("forks2.service: cgroup is empty; forking service exited"),
        "{stderr}"
    );
    assert!(
        stderr.contains("forks2.service: state stopping -> stopped"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("stopping forks2.service: sending SIGTERM"),
        "service should have exited before shutdown:\n{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of forks2.service"),
        "{stderr}"
    );
}

#[test]
fn dependency_activation_waits_for_predecessors_and_propagates_requires_failure() {
    let units = TempUnits::new("activation");
    units.write(
        "setup.service",
        "[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'sleep 0.3; echo setup-done'\n",
    );
    units.write(
        "app.service",
        "[Unit]\nAfter=setup.service\nRequires=setup.service\n[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'echo app-ran'\n",
    );
    units.write(
        "bad.service",
        "[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'echo bad-ran; exit 1'\n",
    );
    units.write(
        "dep.service",
        "[Unit]\nAfter=bad.service\nRequires=bad.service\n[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'echo dep-ran'\n",
    );
    units.write(
        "soft.service",
        "[Unit]\nAfter=bad.service\n[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'echo soft-ran'\n",
    );
    let result = run_runix(&units.dir, &[], Duration::from_millis(900));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(stderr.contains("loaded 5 unit(s)"), "{stderr}");

    let setup_done = stderr
        .find("runix: setup.service: setup-done")
        .unwrap_or_else(|| panic!("setup output missing:\n{stderr}"));
    let app_started = stderr
        .find("started app.service (pid ")
        .unwrap_or_else(|| panic!("app never started:\n{stderr}"));
    assert!(
        setup_done < app_started,
        "app.service must start only after setup.service finishes:\n{stderr}"
    );
    assert!(stderr.contains("runix: app.service: app-ran"), "{stderr}");

    assert!(stderr.contains("runix: bad.service: bad-ran"), "{stderr}");
    assert!(
        stderr.contains("cannot start dep.service: required unit bad.service failed"),
        "{stderr}"
    );
    assert!(!stderr.contains("dep-ran"), "{stderr}");

    // After= without Requires does not propagate failure: soft starts after bad fails.
    assert!(stderr.contains("runix: soft.service: soft-ran"), "{stderr}");
}

#[test]
fn async_pre_hook_does_not_block_other_services() {
    let units = TempUnits::new("asyncpre");
    units.write(
        "a-slowpre.service",
        "[Service]\nType=oneshot\nRestart=no\nExecStartPre=/bin/sh -c 'sleep 0.4; echo pre-done'\nExecStart=/bin/sh -c 'echo main-ran'\n",
    );
    units.write(
        "b-other.service",
        "[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/sh -c 'echo other-ran'\n",
    );
    let result = run_runix(&units.dir, &[], Duration::from_millis(800));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    let other_ran = stderr
        .find("runix: b-other.service: other-ran")
        .unwrap_or_else(|| panic!("other-ran missing:\n{stderr}"));
    let pre_done = stderr
        .find("runix: a-slowpre.service: pre-done")
        .unwrap_or_else(|| panic!("pre-done missing:\n{stderr}"));
    let main_ran = stderr
        .find("runix: a-slowpre.service: main-ran")
        .unwrap_or_else(|| panic!("main-ran missing:\n{stderr}"));
    assert!(
        other_ran < pre_done,
        "b-other.service must start while a-slowpre.service's ExecStartPre is still running:\n{stderr}"
    );
    assert!(
        pre_done < main_ran,
        "ExecStart must wait for ExecStartPre to finish:\n{stderr}"
    );
    assert!(
        stderr.contains("runix: a-slowpre.service: ExecStartPre exited with code 0"),
        "{stderr}"
    );
}

#[test]
fn start_timeout_kills_notify_service_that_never_signals_ready() {
    let units = TempUnits::new("starttimeout");
    units.write(
        "slow.service",
        r#"
[Unit]
Description=Never ready
[Service]
Type=notify
TimeoutStartSec=250ms
Restart=no
ExecStart=/bin/sh -c 'echo slow-started; exec sleep 30'
"#,
    );
    let result = run_runix(&units.dir, &["slow.service"], Duration::from_millis(800));
    let stderr = &result.stderr;
    assert!(result.status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("runix: slow.service: slow-started"),
        "{stderr}"
    );
    assert!(
        stderr.contains("start timed out for slow.service after 250ms"),
        "{stderr}"
    );
    assert!(
        stderr.contains("slow.service: state starting -> failed"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("scheduling restart of slow.service"),
        "{stderr}"
    );
}

#[test]
fn timeout_stop_sec_overrides_cli_grace() {
    let units = TempUnits::new("stoptimeout");
    units.write(
        "stubborn.service",
        r#"
[Service]
Type=simple
Restart=no
TimeoutStopSec=100ms
ExecStart=/bin/sh -c 'trap "" TERM; while true; do sleep 0.5; done'
"#,
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "1000", "--unit-dir"])
        .arg(&units.dir)
        .arg("stubborn.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(400));
    let kill_at = std::time::Instant::now();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let elapsed = kill_at.elapsed();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        elapsed < Duration::from_millis(800),
        "TimeoutStopSec=100ms should beat --stop-grace-ms 1000, took {elapsed:?}:\n{stderr}"
    );
    assert!(
        stderr.contains("sent cgroup.kill to stubborn.service"),
        "{stderr}"
    );
}

#[test]
fn standard_input_tty_connects_service_to_tty_and_reads_input() {
    let units = TempUnits::new("tty");
    // Allocate a pseudo-terminal to stand in for /dev/tty1.
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
    assert!(master >= 0, "posix_openpt failed");
    unsafe {
        assert_eq!(libc::grantpt(master), 0, "grantpt failed");
        assert_eq!(libc::unlockpt(master), 0, "unlockpt failed");
    }
    let slave_name = unsafe {
        std::ffi::CStr::from_ptr(libc::ptsname(master))
            .to_string_lossy()
            .into_owned()
    };
    let result = units.dir.join("tty-result");
    // `$$` is runix's escape for a literal dollar sign in a unit.
    let script = format!(
        "[ -t 0 ] && echo IN >> {r}; [ -t 1 ] && echo OUT >> {r}; [ -t 2 ] && echo ERR >> {r}; read line; echo \"READ:$$line\" >> {r}",
        r = result.display()
    );
    units.write(
        "tty.service",
        &format!(
            "[Service]\nType=simple\nRestart=no\nStandardInput=tty\nStandardOutput=tty\nStandardError=tty\nTTYPath={slave_name}\nExecStart=/bin/sh -c '{script}'\n"
        ),
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("tty.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(400));
    let input = b"hello-tty\n";
    let written =
        unsafe { libc::write(master, input.as_ptr() as *const libc::c_void, input.len()) };
    assert_eq!(written, input.len() as isize, "write to pty master failed");
    sleep(Duration::from_millis(600));
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    unsafe {
        libc::close(master);
    }
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(stderr.contains("started tty.service (pid "), "{stderr}");
    assert!(
        !stderr.contains("scheduling restart of tty.service"),
        "tty.service should stay running:\n{stderr}"
    );
    let observed = fs::read_to_string(&result).unwrap_or_default();
    assert!(observed.contains("IN"), "stdin was not a tty: {observed:?}");
    assert!(
        observed.contains("OUT"),
        "stdout was not a tty: {observed:?}"
    );
    assert!(
        observed.contains("ERR"),
        "stderr was not a tty: {observed:?}"
    );
    assert!(
        observed.contains("READ:hello-tty"),
        "child did not read input from tty: {observed:?}"
    );
}

#[test]
fn log_level_warn_suppresses_info_and_service_output() {
    let units = TempUnits::new("loglevel");
    let log_file = units.dir.join("runix.log");
    units.write(
        "chatty.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'echo chatty-output; exec sleep 30'\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("chatty.service")
        .env("RUNIX_LOG_LEVEL", "warn")
        .env("RUNIX_LOG_FILE", &log_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(500));
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(!stderr.contains("loaded 1 unit(s)"), "{stderr}");
    assert!(!stderr.contains("started chatty.service"), "{stderr}");
    assert!(!stderr.contains("chatty-output"), "{stderr}");
    // Persistent log file still retains info and service lines even at warn level.
    let saved = fs::read_to_string(&log_file).unwrap_or_default();
    assert!(saved.contains("loaded 1 unit(s)"), "saved:\n{saved}");
    assert!(saved.contains("started chatty.service"), "saved:\n{saved}");
    assert!(saved.contains("chatty-output"), "saved:\n{saved}");
}

#[test]
fn services_run_with_default_umask_0022() {
    let units = TempUnits::new("umask");
    units.write(
        "umask.service",
        "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'umask'\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(bin);
    cmd.args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("umask.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Give runix itself a restrictive umask; supervised services must still
    // start with the conventional 0022.
    unsafe {
        cmd.pre_exec(|| {
            libc::umask(0o077);
            Ok(())
        });
    }
    let mut child = cmd.spawn().expect("spawn runix");
    sleep(Duration::from_millis(400));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(stderr.contains("runix: umask.service: 0022"), "{stderr}");
}

#[test]
fn dependency_cycle_is_fatal() {
    let units = TempUnits::new("cycle");
    units.write(
        "a.service",
        "[Unit]\nAfter=b.service\n[Service]\nType=oneshot\nExecStart=/bin/true\n",
    );
    units.write(
        "b.service",
        "[Unit]\nAfter=a.service\n[Service]\nType=oneshot\nExecStart=/bin/true\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let out = Command::new(bin)
        .args(["--tick-ms", "50", "--unit-dir"])
        .arg(&units.dir)
        .output()
        .expect("spawn runix");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("dependency cycle: "), "{stderr}");
    assert!(
        stderr.contains("a.service") && stderr.contains("b.service"),
        "{stderr}"
    );
}

fn wait_for_file(path: &Path, label: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !path.exists() && std::time::Instant::now() < deadline {
        sleep(Duration::from_millis(20));
    }
    assert!(
        path.exists(),
        "timed out waiting for {label}: {}",
        path.display()
    );
}

#[test]
fn wants_dependency_is_auto_started_and_failure_is_soft() {
    let units = TempUnits::new("wants");
    let flag_app = units.dir.join("app-ran");
    let flag_want = units.dir.join("want-ran");
    units.write(
        "soft.service",
        &format!(
            "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}; exit 1'\n",
            flag_want.display()
        ),
    );
    units.write(
        "app.service",
        &format!(
            "[Unit]\nWants=soft.service\nAfter=soft.service\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            flag_app.display()
        ),
    );
    let enabled = units.dir.join("enabled");
    fs::create_dir_all(&enabled).unwrap();
    // Enable ONLY app.service; soft.service must be pulled in automatically
    // via Wants=, and its failure must NOT block app.service.
    std::os::unix::fs::symlink(units.dir.join("app.service"), enabled.join("app.service")).unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("--enabled-dir")
        .arg(&enabled)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&flag_app, "app-ran");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    assert!(status.success());
    assert!(flag_want.exists(), "Wants= unit was not auto-started");
    assert!(
        flag_app.exists(),
        "app.service should run even when Wants= failed"
    );
}

#[test]
fn condition_path_exists_skips_service_cleanly() {
    let units = TempUnits::new("cond");
    let missing = units.dir.join("does-not-exist");
    let skipped = units.dir.join("skipped-ran");
    let ran = units.dir.join("ran");
    let parent_ran = units.dir.join("parent-ran");
    let present = units.dir.join("present");
    fs::write(&present, "hi").unwrap();
    units.write(
        "skipme.service",
        &format!(
            "[Unit]\nConditionPathExists={}\nConditionPathExists=|!{}\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo bad > {}'\n",
            missing.display(),
            present.display(),
            skipped.display()
        ),
    );
    units.write(
        "parent.service",
        &format!(
            "[Unit]\nWants=skipme.service\nAfter=skipme.service\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            parent_ran.display()
        ),
    );
    units.write(
        "runme.service",
        &format!(
            "[Unit]\nConditionPathExists=!/does/not/exist\nConditionPathExists=|{}\nConditionPathExists=|{}\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            missing.display(),
            present.display(),
            ran.display()
        ),
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&ran, "ran");
    wait_for_file(&parent_ran, "parent-ran");
    sleep(Duration::from_millis(150));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(!skipped.exists(), "skipme.service should have been skipped");
    let skip_count = stderr
        .matches("skipme.service: skipped (condition failed")
        .count();
    assert_eq!(
        skip_count, 1,
        "skipme.service must be skipped exactly once (no Wants loop):\n{stderr}"
    );
}

#[test]
fn unit_directories_and_umask_are_applied() {
    let units = TempUnits::new("dirs");
    let out_file = units.dir.join("out.txt");
    let dir_name = format!("runix-test-{}", std::process::id());
    units.write(
        "dirs.service",
        &format!(
            "[Service]\nType=oneshot\nRuntimeDirectory={dir_name}\nRuntimeDirectoryMode=0750\nStateDirectory={dir_name}\nStateDirectoryMode=0700\nUMask=0077\nExecStart=/bin/sh -c 'printf \"%%s|%%s|%%s\" \"$(printenv RUNTIME_DIRECTORY)\" \"$(printenv STATE_DIRECTORY)\" \"$(umask)\" > {}'\n",
            out_file.display()
        ),
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&out_file, "out.txt");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    assert!(status.success());
    let text = fs::read_to_string(&out_file).unwrap();
    let parts: Vec<&str> = text.split('|').collect();
    assert_eq!(parts.len(), 3, "{text:?}");
    assert!(parts[0].ends_with(&dir_name), "{text:?}");
    assert!(parts[1].ends_with(&dir_name), "{text:?}");
    assert_eq!(parts[2], "0077", "{text:?}");
    use std::os::unix::fs::PermissionsExt;
    let rmode = fs::metadata(parts[0]).unwrap().permissions().mode() & 0o777;
    let smode = fs::metadata(parts[1]).unwrap().permissions().mode() & 0o777;
    assert_eq!(rmode, 0o750);
    assert_eq!(smode, 0o700);
    let _ = fs::remove_dir_all(parts[0]);
    let _ = fs::remove_dir_all(parts[1]);
}

#[test]
fn socket_activation_passes_listen_fds_and_pid() {
    let units = TempUnits::new("sockact");
    let sock_path = units.dir.join("echo.sock");
    let report = units.dir.join("report.txt");
    units.write(
        "echo.socket",
        &format!(
            "[Unit]\nDescription=Echo socket\n[Socket]\nListenStream={}\nSocketMode=0660\n",
            sock_path.display()
        ),
    );
    units.write(
        "echo.service",
        &format!(
            "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'printf \"%%s|%%s|%%s|%%s\" \"$(printenv LISTEN_FDS)\" \"$(printenv LISTEN_PID)\" \"$(readlink /proc/self/fd/3)\" \"$(printenv LISTEN_FDNAMES)\" > {}'\n",
            report.display()
        ),
    );
    let enabled = units.dir.join("enabled");
    fs::create_dir_all(&enabled).unwrap();
    // Enable ONLY the socket unit: echo.service must wait until a client connects.
    std::os::unix::fs::symlink(units.dir.join("echo.socket"), enabled.join("echo.socket")).unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("--enabled-dir")
        .arg(&enabled)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&sock_path, "echo.sock");
    assert!(
        !report.exists(),
        "service should not start before socket traffic"
    );

    // Trigger socket activation.
    let _client = std::os::unix::net::UnixStream::connect(&sock_path).unwrap();
    wait_for_file(&report, "report.txt");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    let text = fs::read_to_string(&report).unwrap();
    let parts: Vec<&str> = text.split('|').collect();
    assert_eq!(parts.len(), 4, "{text:?}");
    assert_eq!(parts[0], "1", "LISTEN_FDS mismatch: {text:?}");
    assert!(
        stderr.contains(&format!("started echo.service (pid {}", parts[1])),
        "LISTEN_PID={} did not match spawned pid in stderr:\n{stderr}",
        parts[1]
    );
    assert!(
        parts[2].starts_with("socket:["),
        "fd 3 should be the inherited socket, got {:?} ({text:?})",
        parts[2]
    );
    assert_eq!(parts[3], "echo.socket", "LISTEN_FDNAMES mismatch: {text:?}");
}

#[test]
fn unknown_unit_name_is_fatal() {
    let units = TempUnits::new("missing");
    units.write(
        "a.service",
        "[Service]\nType=oneshot\nExecStart=/bin/true\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let out = Command::new(bin)
        .args(["--tick-ms", "50", "--unit-dir"])
        .arg(&units.dir)
        .arg("nope.service")
        .output()
        .expect("spawn runix");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nope.service"), "{stderr}");
    assert!(stderr.contains("unit not found"), "{stderr}");
}

#[test]
fn parallel_shutdown_stops_independent_units_concurrently() {
    let units = TempUnits::new("parstop");
    let order_log = units.dir.join("stop-order.log");
    units.write(
        "base.service",
        &format!(
            r#"
[Service]
Type=simple
Restart=no
ExecStart=/bin/sh -c 'trap "echo base >> {}; exit 0" TERM; while true; do sleep 0.2; done'
"#,
            order_log.display()
        ),
    );
    for idx in 1..=3 {
        units.write(
            &format!("slow{idx}.service"),
            &format!(
                r#"
[Unit]
After=base.service
Requires=base.service
[Service]
Type=simple
Restart=no
ExecStart=/bin/sh -c 'trap "sleep 0.4; echo slow{idx} >> {}; exit 0" TERM; while true; do sleep 0.2; done'
"#,
                order_log.display()
            ),
        );
    }
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "2000", "--unit-dir"])
        .arg(&units.dir)
        .args([
            "base.service",
            "slow1.service",
            "slow2.service",
            "slow3.service",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(500));
    let shutdown_at = std::time::Instant::now();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let elapsed = shutdown_at.elapsed();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        elapsed < Duration::from_millis(1100),
        "3 independent 400ms stops should run in parallel (<1.1s), took {elapsed:?}:\n{stderr}"
    );
    assert!(
        stderr.contains("stopped all services in "),
        "expected shutdown summary in stderr:\n{stderr}"
    );
    let stopped = fs::read_to_string(&order_log).unwrap_or_default();
    let lines: Vec<&str> = stopped.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "expected 4 stop records, got {lines:?}\n{stderr}"
    );
    assert_eq!(
        lines.last().copied(),
        Some("base"),
        "base.service must stop after all dependents, got {lines:?}\n{stderr}"
    );
}

#[test]
fn exec_stop_timeout_kills_hung_hook() {
    let units = TempUnits::new("execstoptimeout");
    units.write(
        "hungstop.service",
        r#"
[Service]
Type=simple
Restart=no
TimeoutStopSec=150ms
ExecStart=/bin/sh -c 'sleep 30'
ExecStop=/bin/sh -c 'sleep 30'
"#,
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "2000", "--unit-dir"])
        .arg(&units.dir)
        .arg("hungstop.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(Duration::from_millis(300));
    let shutdown_at = std::time::Instant::now();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let elapsed = shutdown_at.elapsed();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        elapsed < Duration::from_millis(1200),
        "hung ExecStop should be killed at TimeoutStopSec=150ms, took {elapsed:?}:\n{stderr}"
    );
    assert!(
        stderr.contains("ExecStop timed out"),
        "expected ExecStop timeout log:\n{stderr}"
    );
}

#[test]
fn timer_unit_triggers_target_service_in_subreaper() {
    let units = TempUnits::new("timer");
    let marker = units.dir.join("fired.txt");
    units.write(
        "pulse.service",
        &format!(
            "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok >> {}'\n",
            marker.display()
        ),
    );
    units.write(
        "pulse.timer",
        "[Timer]\nOnStartupSec=100ms\nUnit=pulse.service\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "25", "--stop-grace-ms", "500", "--unit-dir"])
        .arg(&units.dir)
        .arg("pulse.timer")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !marker.exists() && std::time::Instant::now() < deadline {
        sleep(Duration::from_millis(25));
    }
    let fired = marker.exists();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(fired, "timer never triggered pulse.service:\n{stderr}");
    assert!(
        stderr.contains("pulse.timer: triggering pulse.service"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn no_new_privileges_is_enforced_in_child() {
    let units = TempUnits::new("nnp");
    units.write(
        "nnp.service",
        "[Service]\nType=oneshot\nNoNewPrivileges=yes\nExecStart=/bin/sh -c 'grep ^NoNewPrivs: /proc/self/status'\n",
    );
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("nnp.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    sleep(Duration::from_millis(400));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        stderr.contains("NoNewPrivs:") && stderr.contains('1'),
        "expected NoNewPrivs: 1 in child /proc/self/status:\n{stderr}"
    );
}

#[test]
fn exec_stop_post_runs_after_stop_and_crash() {
    let units = TempUnits::new("stop-post");
    let stop_marker = units.dir.join("stop-post-ran");
    let crash_marker = units.dir.join("crash-post-ran");

    units.write(
        "clean.service",
        &format!(
            "[Service]\nType=simple\nExecStart=/bin/sleep 30\nExecStopPost=/bin/sh -c 'echo clean >> {}'\nExecStopPost=/bin/sh -c 'echo second >> {}'\n",
            stop_marker.display(),
            stop_marker.display()
        ),
    );
    units.write(
        "crash.service",
        &format!(
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exit 7'\nExecStopPost=/bin/sh -c 'echo crash > {}'\n",
            crash_marker.display()
        ),
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_runix"))
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units.dir)
        .arg("clean.service")
        .arg("crash.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");

    sleep(Duration::from_millis(500));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "stderr:\n{stderr}");
    assert_eq!(
        std::fs::read_to_string(&stop_marker).unwrap_or_default(),
        "clean\nsecond\n",
        "expected both ExecStopPost lines to run on stop:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&crash_marker).unwrap_or_default(),
        "crash\n",
        "expected ExecStopPost to run after non-zero exit:\n{stderr}"
    );
}

fn send_control(socket: &Path, request: &str) -> String {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(socket).expect("connect control socket");
    stream
        .write_all(format!("{request}\n").as_bytes())
        .expect("write control request");
    let mut resp = String::new();
    stream
        .read_to_string(&mut resp)
        .expect("read control response");
    resp
}

fn wait_for_socket(socket: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !socket.exists() && std::time::Instant::now() < deadline {
        sleep(Duration::from_millis(20));
    }
    assert!(socket.exists(), "control socket did not appear: {socket:?}");
}

fn wait_for_status(socket: &Path, unit: &str, needle: &str, timeout: Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    let mut last = String::new();
    while std::time::Instant::now() < deadline {
        last = send_control(socket, &format!("STATUS {unit}"));
        if last.contains(needle) {
            return last;
        }
        sleep(Duration::from_millis(30));
    }
    last
}

fn spawn_with_socket(dir: &Path, sock: &Path, units: &[&str]) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_runix"))
        .args(["--tick-ms", "25", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(dir)
        .arg("--control-socket")
        .arg(sock)
        .args(units)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix")
}

fn stop_child(mut child: std::process::Child) -> (std::process::ExitStatus, String, Duration) {
    let start = std::time::Instant::now();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait runix");
    let elapsed = start.elapsed();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    (status, stderr, elapsed)
}

fn extract_pid(status: &str) -> String {
    let marker = "(PID\\s";
    let start = status.find(marker).expect(status) + marker.len();
    status[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect()
}

#[test]
fn failed_unit_does_not_stall_shutdown() {
    let units = TempUnits::new("i131");
    let sock = units.dir.join("ctl/control.sock");
    units.write(
        "ok.service",
        "[Service]\nType=simple\nExecStart=/bin/sleep 30\n",
    );
    units.write(
        "fail.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/false\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["ok.service", "fail.service"]);
    wait_for_socket(&sock);
    let status_out = wait_for_status(
        &sock,
        "fail.service",
        "state failed",
        Duration::from_secs(3),
    );
    assert!(status_out.contains("state failed"), "{status_out}");

    let (status, stderr, elapsed) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
    assert!(
        elapsed < Duration::from_secs(2),
        "failed unit stalled shutdown for {elapsed:?}:\n{stderr}"
    );
    assert!(
        !stderr.contains("shutdown hard deadline reached"),
        "unexpected hard deadline:\n{stderr}"
    );
}

#[test]
fn restart_rejects_removed_exec_start_and_keeps_service_running() {
    let units = TempUnits::new("i132");
    let sock = units.dir.join("ctl/control.sock");
    units.write(
        "svc.service",
        "[Service]\nType=simple\nExecStart=/bin/sleep 30\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["svc.service"]);
    wait_for_socket(&sock);
    let before = wait_for_status(
        &sock,
        "svc.service",
        "state running",
        Duration::from_secs(3),
    );
    let before_pid = extract_pid(&before);

    units.write("svc.service", "[Service]\nType=simple\n");
    let resp = send_control(&sock, "RESTART svc.service");
    assert!(resp.starts_with("ERR "), "expected ERR, got: {resp}");
    assert!(resp.contains("no ExecStart="), "got: {resp}");

    let after = send_control(&sock, "STATUS svc.service");
    assert!(after.contains("state running"), "got: {after}");
    assert_eq!(
        extract_pid(&after),
        before_pid,
        "expected pid={before_pid} preserved, got:\n{after}"
    );
    let (status, stderr, _) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
}

#[test]
fn start_refreshes_stopped_dependency_definition() {
    let units = TempUnits::new("i133");
    let sock = units.dir.join("ctl/control.sock");
    let marker = units.dir.join("dep.txt");
    units.write(
        "dep.service",
        &format!(
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'echo old > {}; exec sleep 30'\n",
            marker.display()
        ),
    );
    units.write(
        "parent.service",
        "[Unit]\nRequires=dep.service\nAfter=dep.service\n[Service]\nType=oneshot\nExecStart=/bin/true\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["dep.service"]);
    wait_for_socket(&sock);
    wait_for_status(
        &sock,
        "dep.service",
        "state running",
        Duration::from_secs(3),
    );
    let stop_resp = send_control(&sock, "STOP dep.service");
    assert!(stop_resp.starts_with("OK\n"), "got: {stop_resp}");
    wait_for_status(
        &sock,
        "dep.service",
        "state stopped",
        Duration::from_secs(3),
    );
    assert_eq!(fs::read_to_string(&marker).unwrap_or_default(), "old\n");

    units.write(
        "dep.service",
        &format!(
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'echo new > {}; exec sleep 30'\n",
            marker.display()
        ),
    );
    let resp = send_control(&sock, "START parent.service");
    assert!(resp.starts_with("OK\n"), "got: {resp}");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while fs::read_to_string(&marker).unwrap_or_default() != "new\n"
        && std::time::Instant::now() < deadline
    {
        sleep(Duration::from_millis(25));
    }
    let got = fs::read_to_string(&marker).unwrap_or_default();
    let dep_st = send_control(&sock, "STATUS dep.service");
    let parent_st = send_control(&sock, "STATUS parent.service");
    let (status, stderr, _) = stop_child(child);
    assert_eq!(
        got, "new\n",
        "dep:\n{dep_st}\nparent:\n{parent_st}\nstderr:\n{stderr}"
    );
    assert!(status.success(), "stderr:\n{stderr}");
}

#[test]
fn start_during_stopping_queues_restart() {
    let units = TempUnits::new("i134");
    let sock = units.dir.join("ctl/control.sock");
    units.write(
        "slow.service",
        "[Service]\nType=simple\nExecStart=/bin/sleep 30\nExecStop=/bin/sleep 0.3\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["slow.service"]);
    wait_for_socket(&sock);
    let before = wait_for_status(
        &sock,
        "slow.service",
        "state running",
        Duration::from_secs(3),
    );
    let before_pid = extract_pid(&before);

    let stop_resp = send_control(&sock, "STOP slow.service");
    assert!(stop_resp.starts_with("OK\n"), "stop resp: {stop_resp}");
    let start_resp = send_control(&sock, "START slow.service");
    assert!(start_resp.starts_with("OK\n"), "start resp: {start_resp}");
    assert!(
        start_resp.contains("queued after stop"),
        "expected queued-after-stop reply, got: {start_resp}"
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut after = String::new();
    while std::time::Instant::now() < deadline {
        after = send_control(&sock, "STATUS slow.service");
        if after.contains("state running")
            && after.contains("(PID\\s")
            && extract_pid(&after) != before_pid
        {
            break;
        }
        sleep(Duration::from_millis(30));
    }
    assert!(after.contains("state running"), "got:\n{after}");
    assert_ne!(
        extract_pid(&after),
        before_pid,
        "expected new PID after stop+start, got:\n{after}"
    );
    let (status, stderr, _) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
}

#[test]
fn retry_failed_requires_without_after_succeeds() {
    let units = TempUnits::new("i135");
    let sock = units.dir.join("ctl/control.sock");
    units.write(
        "zdep.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/false\n",
    );
    units.write(
        "aparent.service",
        "[Unit]\nRequires=zdep.service\n[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 30\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["zdep.service"]);
    wait_for_socket(&sock);
    let zfail = wait_for_status(
        &sock,
        "zdep.service",
        "state failed",
        Duration::from_secs(3),
    );
    assert!(zfail.contains("state failed"), "{zfail}");

    units.write(
        "zdep.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 30\n",
    );
    let resp = send_control(&sock, "START aparent.service");
    assert!(resp.starts_with("OK\n"), "got: {resp}");
    let aok = wait_for_status(
        &sock,
        "aparent.service",
        "state running",
        Duration::from_secs(3),
    );
    assert!(aok.contains("state running"), "got:\n{aok}");
    let zok = wait_for_status(
        &sock,
        "zdep.service",
        "state running",
        Duration::from_secs(3),
    );
    assert!(zok.contains("state running"), "got:\n{zok}");
    let (status, stderr, _) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
}

#[test]
fn manual_start_returns_error_on_start_limit() {
    let units = TempUnits::new("i136");
    let sock = units.dir.join("ctl/control.sock");
    units.write(
        "limited.service",
        "[Unit]\nStartLimitBurst=1\nStartLimitIntervalSec=10s\n[Service]\nType=simple\nRestart=no\nExecStart=/bin/false\n",
    );
    let child = spawn_with_socket(&units.dir, &sock, &["limited.service"]);
    wait_for_socket(&sock);
    let failed = wait_for_status(
        &sock,
        "limited.service",
        "state failed",
        Duration::from_secs(3),
    );
    assert!(failed.contains("state failed"), "{failed}");

    let resp = send_control(&sock, "START limited.service");
    assert!(resp.starts_with("ERR "), "expected ERR, got: {resp}");
    assert!(resp.contains("start limit reached"), "got: {resp}");
    let (status, stderr, _) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
}

#[test]
fn oneshot_remain_after_exit_runs_exec_stop_on_stop() {
    let units = TempUnits::new("i137");
    let sock = units.dir.join("ctl/control.sock");
    let stop_marker = units.dir.join("stop.txt");
    let post_marker = units.dir.join("post.txt");
    units.write(
        "setup.service",
        &format!(
            "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\nExecStop=/bin/sh -c 'echo stop > {}'\nExecStopPost=/bin/sh -c 'echo post > {}'\n",
            stop_marker.display(),
            post_marker.display()
        ),
    );
    let child = spawn_with_socket(&units.dir, &sock, &["setup.service"]);
    wait_for_socket(&sock);
    let running = wait_for_status(
        &sock,
        "setup.service",
        "state running",
        Duration::from_secs(3),
    );
    assert!(running.contains("state running"), "got:\n{running}");
    assert!(!stop_marker.exists(), "ExecStop must not run before stop");
    assert!(
        !post_marker.exists(),
        "ExecStopPost must not run before stop for RemainAfterExit=yes"
    );

    let stop_resp = send_control(&sock, "STOP setup.service");
    assert!(stop_resp.starts_with("OK\n"), "got: {stop_resp}");
    let stopped = wait_for_status(
        &sock,
        "setup.service",
        "state stopped",
        Duration::from_secs(3),
    );
    assert!(stopped.contains("state stopped"), "got:\n{stopped}");
    assert_eq!(
        fs::read_to_string(&stop_marker).unwrap_or_default(),
        "stop\n"
    );
    assert_eq!(
        fs::read_to_string(&post_marker).unwrap_or_default(),
        "post\n"
    );
    let (status, stderr, _) = stop_child(child);
    assert!(status.success(), "stderr:\n{stderr}");
}
