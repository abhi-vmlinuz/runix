//! Milestone 4 integration tests: NOTIFY_SOCKET readiness, the runixctl
//! control socket protocol, enable/disable, and enabled-based boot selection.

use runix_core::protocol::Response;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "runix-control-test-{}-{}-{n}",
        std::process::id(),
        label
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn send(socket: &Path, request: &str) -> Result<Response, String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("connect: {e}"))?;
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let _ = stream.flush();
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| format!("read: {e}"))?;
    Response::parse(&response)
}

fn wait_for_file(path: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {}",
            path.display()
        );
        sleep(Duration::from_millis(20));
    }
}

fn send_ready(trigger: &Path, expected_socket: &Path) {
    wait_for_file(expected_socket, "notify socket");
    fs::write(trigger, b"go").unwrap();
}

fn unit_row(lines: &[String], unit: &str) -> Option<String> {
    lines
        .iter()
        .find(|line| line.split_whitespace().next() == Some(unit))
        .cloned()
}

fn unit_state(lines: &[String], unit: &str) -> Option<String> {
    unit_row(lines, unit).and_then(|line| line.split_whitespace().nth(1).map(str::to_string))
}

fn unit_pid(lines: &[String], unit: &str) -> Option<String> {
    unit_row(lines, unit).and_then(|line| line.split_whitespace().nth(2).map(str::to_string))
}

fn wait_for_unit_state(socket: &Path, unit: &str, state: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let lines = status_lines(socket);
        if unit_state(&lines, unit).as_deref() == Some(state) {
            return lines;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {unit} state={state}; last status: {lines:?}"
        );
        sleep(Duration::from_millis(20));
    }
}

fn status_lines(socket: &Path) -> Vec<String> {
    match send(socket, "STATUS").unwrap() {
        Response::Ok(lines) => lines,
        other => panic!("STATUS failed: {other:?}"),
    }
}

fn wait_for_running(socket: &Path) -> Vec<String> {
    wait_for_unit_state(socket, "notify-demo.service", "running")
}

fn run_instance(root: &Path, args: &[&str], run_for: Duration) -> String {
    let bin = env!("CARGO_BIN_EXE_runix");
    let socket = root.join("control.sock");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(root.join("units"))
        .arg("--enabled-dir")
        .arg(root.join("enabled"))
        .arg("--control-socket")
        .arg(&socket)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let pid = child.id() as i32;
    sleep(run_for);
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
    assert!(status.success(), "runix failed:\n{stderr}");
    stderr
}

#[test]
fn notify_readiness_and_control_lifecycle() {
    let root = temp_dir("lifecycle");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    let trigger = root.join("notify-trigger");
    let notify_helper = root.join("notify_service.py");
    fs::write(
        &notify_helper,
        r#"import os, socket, sys, time
sock = os.environ["NOTIFY_SOCKET"]
print(f"NOTIFY_SOCKET={sock}", flush=True)
while not os.path.exists(sys.argv[1]):
    time.sleep(0.02)
s = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
s.sendto(b"READY=1\nSTATUS=all systems go\n", sock)
time.sleep(300)
"#,
    )
    .unwrap();
    fs::write(
        units.join("notify-demo.service"),
        format!(
            r#"
[Unit]
Description=Notify demo
[Service]
Type=notify
Restart=no
ExecStart=/usr/bin/python3 {} {}
"#,
            notify_helper.display(),
            trigger.display()
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("notify-demo.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    let runix_pid = child.id();
    let expected_socket = std::env::temp_dir()
        .join(format!("runix-notify-{runix_pid}"))
        .join("notify-demo.service.sock");

    wait_for_file(&socket, "control socket");
    sleep(Duration::from_millis(50));

    // Before READY=1 a Type=notify unit is still `starting`.
    let lines = status_lines(&socket);
    assert_eq!(
        unit_state(&lines, "notify-demo.service").as_deref(),
        Some("starting"),
        "expected starting, got {lines:?}"
    );

    // START while already starting is idempotent and reports the state.
    assert_eq!(
        send(&socket, "START notify-demo.service").unwrap(),
        Response::Ok(vec![
            "notify-demo.service: already active (state=starting)".to_string()
        ])
    );

    // A datagram from outside the unit must not be able to satisfy READY=1.
    wait_for_file(&expected_socket, "notify socket");
    let spoof = UnixDatagram::unbound().unwrap();
    spoof
        .send_to(b"READY=1\nSTATUS=spoofed\n", &expected_socket)
        .unwrap();
    sleep(Duration::from_millis(80));
    let lines = status_lines(&socket);
    assert_eq!(
        unit_state(&lines, "notify-demo.service").as_deref(),
        Some("starting"),
        "outside notify sender was accepted: {lines:?}"
    );

    // The service itself got NOTIFY_SOCKET and READY=1 moves it to running.
    send_ready(&trigger, &expected_socket);
    let lines = wait_for_running(&socket);
    assert!(
        unit_pid(&lines, "notify-demo.service").is_some_and(|pid| pid != "-"),
        "{lines:?}"
    );

    assert_eq!(
        send(&socket, "STOP notify-demo.service").unwrap(),
        Response::Ok(vec!["notify-demo.service: stop requested".to_string()])
    );
    let lines = wait_for_unit_state(&socket, "notify-demo.service", "stopped");
    assert_eq!(
        unit_pid(&lines, "notify-demo.service").as_deref(),
        Some("-"),
        "{lines:?}"
    );

    // enable / disable
    assert_eq!(
        send(&socket, "ENABLE notify-demo.service").unwrap(),
        Response::Ok(vec![format!(
            "enabled notify-demo.service -> {}",
            fs::canonicalize(units.join("notify-demo.service"))
                .unwrap()
                .display()
        )])
    );
    let link = enabled.join("notify-demo.service");
    assert!(link.symlink_metadata().is_ok(), "enabled symlink missing");
    assert_eq!(
        send(&socket, "DISABLE notify-demo.service").unwrap(),
        Response::Ok(vec!["disabled notify-demo.service".to_string()])
    );
    assert!(
        link.symlink_metadata().is_err(),
        "enabled symlink not removed"
    );
    assert_eq!(
        send(&socket, "DISABLE notify-demo.service").unwrap(),
        Response::Ok(vec!["notify-demo.service: already disabled".to_string()])
    );

    // start again: requires a fresh READY=1
    let _ = fs::remove_file(&trigger);
    assert_eq!(
        send(&socket, "START notify-demo.service").unwrap(),
        Response::Ok(vec!["notify-demo.service: start requested".to_string()])
    );
    send_ready(&trigger, &expected_socket);
    wait_for_running(&socket);

    // restart (async: stop, then start again waiting for READY=1)
    let _ = fs::remove_file(&trigger);
    assert_eq!(
        send(&socket, "RESTART notify-demo.service").unwrap(),
        Response::Ok(vec!["notify-demo.service: restart requested".to_string()])
    );
    let lines = wait_for_unit_state(&socket, "notify-demo.service", "starting");
    assert_eq!(
        unit_state(&lines, "notify-demo.service").as_deref(),
        Some("starting"),
        "{lines:?}"
    );

    // error cases
    assert_eq!(
        send(&socket, "START nope.service").unwrap(),
        Response::Err("unit not found: nope.service".to_string())
    );
    assert_eq!(
        send(&socket, "FROB nope.service").unwrap(),
        Response::Err("unknown command: FROB".to_string())
    );

    unsafe {
        libc::kill(runix_pid as i32, libc::SIGTERM);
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
    assert!(stderr.contains("control socket listening: "), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "runix: notify-demo.service: NOTIFY_SOCKET={}",
            expected_socket.display()
        )),
        "service did not see NOTIFY_SOCKET:\n{stderr}"
    );
    assert!(
        stderr.contains("notify-demo.service: rejecting notification from pid "),
        "{stderr}"
    );
    assert!(
        stderr.contains("notify-demo.service: readiness received (READY=1)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("notify-demo.service: status: all systems go"),
        "{stderr}"
    );
    assert!(
        stderr.contains("control request STOP notify-demo.service -> OK"),
        "{stderr}"
    );
    assert!(
        stderr.contains("control request RESTART notify-demo.service -> OK"),
        "{stderr}"
    );
    assert!(
        stderr.contains("subreaper mode: exiting cleanly"),
        "{stderr}"
    );
    // cleanup: control socket and notify dir removed
    assert!(!socket.exists(), "control socket left behind");
    assert!(
        !std::env::temp_dir()
            .join(format!("runix-notify-{runix_pid}"))
            .exists(),
        "notify dir left behind"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stalled_and_oversized_control_clients_do_not_block_other_requests() {
    let root = temp_dir("stalled");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("demo.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("demo.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    sleep(Duration::from_millis(50));

    // A stalled client (connected, sends nothing) and a partial client.
    let _stalled = UnixStream::connect(&socket).unwrap();
    let mut partial = UnixStream::connect(&socket).unwrap();
    partial.write_all(b"STAT").unwrap();

    // Another client must still get an answer promptly.
    let started = Instant::now();
    let response = send(&socket, "STATUS").unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "STATUS took too long with stalled clients: {elapsed:?}"
    );
    match response {
        Response::Ok(lines) => assert_eq!(
            unit_state(&lines, "demo.service").as_deref(),
            Some("running"),
            "{lines:?}"
        ),
        other => panic!("unexpected response: {other:?}"),
    }

    // Completing the partial request works too.
    partial.write_all(b"US\n").unwrap();
    let mut partial_response = String::new();
    partial.read_to_string(&mut partial_response).unwrap();
    match Response::parse(&partial_response).unwrap() {
        Response::Ok(lines) => assert_eq!(
            unit_state(&lines, "demo.service").as_deref(),
            Some("running"),
            "{lines:?}"
        ),
        other => panic!("unexpected partial response: {other:?}"),
    }

    // Oversized requests are rejected without wedging the server.
    let mut big = UnixStream::connect(&socket).unwrap();
    let oversized = format!("{}\n", "A".repeat(5000));
    big.write_all(oversized.as_bytes()).unwrap();
    let mut big_response = String::new();
    big.read_to_string(&mut big_response).unwrap();
    assert_eq!(
        Response::parse(&big_response).unwrap(),
        Response::Err("request too long".to_string())
    );

    let response = send(&socket, "STATUS").unwrap();
    assert!(matches!(response, Response::Ok(_)), "{response:?}");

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
        stderr.contains("subreaper mode: exiting cleanly"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn repeated_stop_does_not_reset_in_flight_exec_stop() {
    let root = temp_dir("repeat-stop");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("slowstop.service"),
        r#"
[Service]
Type=simple
Restart=no
TimeoutStopSec=2s
ExecStart=/bin/sh -c 'exec sleep 30'
ExecStop=/bin/sh -c 'echo stop-hook-ran; sleep 0.25'
"#,
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("slowstop.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    wait_for_unit_state(&socket, "slowstop.service", "running");

    assert_eq!(
        send(&socket, "STOP slowstop.service").unwrap(),
        Response::Ok(vec!["slowstop.service: stop requested".to_string()])
    );
    sleep(Duration::from_millis(30));
    assert_eq!(
        send(&socket, "STOP slowstop.service").unwrap(),
        Response::Ok(vec!["slowstop.service: stop requested".to_string()])
    );
    wait_for_unit_state(&socket, "slowstop.service", "stopped");

    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    assert!(child.wait().unwrap().success());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(
        stderr.matches("slowstop.service: started ExecStop").count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.contains("(slowstop.service (ExecStop)) exited with code 0"))
            .count(),
        1,
        "{stderr}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cat_and_override_control_commands() {
    let root = temp_dir("catoverride");
    let native = root.join("native");
    let vendor = root.join("vendor");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&native).unwrap();
    fs::create_dir_all(&vendor).unwrap();
    let vendor_unit = vendor.join("demo.service");
    let unit_text = "[Unit]\nDescription=Demo\n[Service]\nType=oneshot\nExecStart=/bin/true\n";
    fs::write(&vendor_unit, unit_text).unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&native)
        .arg("--unit-dir")
        .arg(&vendor)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("demo.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    sleep(Duration::from_millis(50));

    // CAT prints the resolved unit with its source path header.
    let cat = send(&socket, "CAT demo.service").unwrap();
    let Response::Ok(lines) = cat else {
        panic!("CAT failed: {cat:?}");
    };
    assert_eq!(lines[0], format!("# {}", vendor_unit.display()));
    let body = lines[1..].join("\n");
    assert!(body.contains("Description=Demo"), "{body}");
    assert!(body.contains("ExecStart=/bin/true"), "{body}");

    // OVERRIDE copies the vendor unit into the first (native) unit dir.
    let overridden = send(&socket, "OVERRIDE demo.service").unwrap();
    let native_unit = native.join("demo.service");
    assert_eq!(
        overridden,
        Response::Ok(vec![format!(
            "overridden demo.service: {} -> {}",
            vendor_unit.display(),
            native_unit.display()
        )])
    );
    assert_eq!(fs::read_to_string(&native_unit).unwrap(), unit_text);

    // Overriding again is refused because the override is already the source.
    let again = send(&socket, "OVERRIDE demo.service").unwrap();
    match again {
        Response::Err(msg) => assert!(msg.contains("already overridden"), "{msg}"),
        other => panic!("expected error, got {other:?}"),
    }

    // CAT of an unknown unit is an error.
    let missing = send(&socket, "CAT nope.service").unwrap();
    match missing {
        Response::Err(msg) => assert!(msg.contains("cannot read nope.service"), "{msg}"),
        other => panic!("expected error, got {other:?}"),
    }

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
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn poweroff_and_reboot_requests_shut_down_runix() {
    for (command, expected_action) in [("POWEROFF", "PowerOff"), ("REBOOT", "Reboot")] {
        let root = temp_dir(&format!("power-{command}"));
        let units = root.join("units");
        let enabled = root.join("enabled");
        let socket = root.join("control.sock");
        fs::create_dir_all(&units).unwrap();
        fs::write(
            units.join("demo.service"),
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\n",
        )
        .unwrap();

        let bin = env!("CARGO_BIN_EXE_runix");
        let mut child = Command::new(bin)
            .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
            .arg(&units)
            .arg("--enabled-dir")
            .arg(&enabled)
            .arg("--control-socket")
            .arg(&socket)
            .arg("demo.service")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn runix");
        wait_for_file(&socket, "control socket");
        sleep(Duration::from_millis(100));

        assert_eq!(
            send(&socket, command).unwrap(),
            Response::Ok(vec![format!("{} requested", command.to_ascii_lowercase())])
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait().unwrap() {
                Some(_) => break,
                None if Instant::now() < deadline => sleep(Duration::from_millis(20)),
                None => {
                    unsafe {
                        libc::kill(child.id() as i32, libc::SIGKILL);
                    }
                    panic!("runix did not shut down after {command}");
                }
            }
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
            stderr.contains(&format!("control requested shutdown ({expected_action})")),
            "{stderr}"
        );
        assert!(
            stderr.contains("runix: stopping demo.service: sending SIGTERM"),
            "{stderr}"
        );
        assert!(
            stderr.contains("subreaper mode: exiting cleanly"),
            "{stderr}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
#[test]
fn enabled_dir_selects_units_at_boot() {
    let root = temp_dir("enabled");
    let units = root.join("units");
    let enabled = root.join("enabled");
    fs::create_dir_all(&units).unwrap();
    fs::create_dir_all(&enabled).unwrap();
    fs::write(
        units.join("a.service"),
        "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo a-ran'\n",
    )
    .unwrap();
    fs::write(
        units.join("b.service"),
        "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo b-ran'\n",
    )
    .unwrap();

    // Only a.service enabled -> boot loads just a.service.
    std::os::unix::fs::symlink(units.join("a.service"), enabled.join("a.service")).unwrap();
    let stderr = run_instance(&root, &[], Duration::from_millis(400));
    assert!(stderr.contains("loaded 1 unit(s)"), "{stderr}");
    assert!(stderr.contains("runix: a.service: a-ran"), "{stderr}");
    assert!(!stderr.contains("b.service"), "{stderr}");

    // Nothing enabled -> fallback to all concrete units in the unit dirs.
    fs::remove_file(enabled.join("a.service")).unwrap();
    let stderr = run_instance(&root, &[], Duration::from_millis(400));
    assert!(stderr.contains("loaded 2 unit(s)"), "{stderr}");
    assert!(stderr.contains("runix: a.service: a-ran"), "{stderr}");
    assert!(stderr.contains("runix: b.service: b-ran"), "{stderr}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn control_start_pulls_in_requires_and_wants_closure() {
    let root = temp_dir("closure");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    let marker_req = root.join("req-ran");
    let marker_want = root.join("want-ran");
    let marker_app = root.join("app-ran");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("base.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\n",
    )
    .unwrap();
    fs::write(
        units.join("req.service"),
        format!(
            "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            marker_req.display()
        ),
    )
    .unwrap();
    fs::write(
        units.join("want.service"),
        format!(
            "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            marker_want.display()
        ),
    )
    .unwrap();
    fs::write(
        units.join("app.service"),
        format!(
            "[Unit]\nRequires=req.service\nWants=want.service\nAfter=req.service want.service\n[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo ok > {}'\n",
            marker_app.display()
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("base.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    let resp = send(&socket, "START app").unwrap();
    assert!(matches!(resp, Response::Ok(_)), "{resp:?}");
    wait_for_file(&marker_app, "app-ran");
    assert!(marker_req.exists(), "Requires= dependency was not started");
    assert!(marker_want.exists(), "Wants= dependency was not started");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let _ = child.wait();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn reload_runs_exec_reload_with_mainpid() {
    let root = temp_dir("reload");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    let marker = root.join("reloaded.txt");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("srv.service"),
        format!(
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\nExecReload=/bin/sh -c 'echo $MAINPID > {}'\n",
            marker.display()
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("srv.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(Response::Ok(lines)) = send(&socket, "STATUS srv")
            && lines.iter().any(|l| l.starts_with("running (PID "))
        {
            break;
        }
        sleep(Duration::from_millis(20));
    }
    let resp = send(&socket, "RELOAD srv").unwrap();
    assert!(matches!(resp, Response::Ok(_)), "{resp:?}");
    wait_for_file(&marker, "reloaded.txt");
    let reloaded_pid = fs::read_to_string(&marker).unwrap();
    let reloaded_pid = reloaded_pid.trim();
    assert!(
        reloaded_pid.parse::<u32>().is_ok_and(|p| p > 0),
        "expected numeric MAINPID, got {reloaded_pid:?}"
    );
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let _ = child.wait();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn enable_loads_unit_and_status_reports_per_unit_details() {
    let root = temp_dir("dynamic");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("base.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\n",
    )
    .unwrap();
    fs::write(
        units.join("keyd.service"),
        "[Unit]\nDescription=Key remapping daemon\n[Service]\nType=simple\nRestart=no\nStandardOutput=null\nExecStart=/bin/sh -c 'exec sleep 30'\n",
    )
    .unwrap();
    fs::write(
        units.join("ondemand.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'exec sleep 30'\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("base.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    sleep(Duration::from_millis(100));

    // Only the unit passed on the command line is loaded initially.
    let lines = status_lines(&socket);
    assert!(
        lines.iter().any(|line| line.starts_with("base.service ")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("keyd.service ")),
        "{lines:?}"
    );
    let Response::Ok(stopped_details) = send(&socket, "STATUS keyd").unwrap() else {
        panic!("STATUS keyd failed");
    };
    let stopped_report = runix_core::protocol::UnitStatusReport::decode(&stopped_details)
        .expect("structured status");
    assert_eq!(
        stopped_report.header,
        "○ keyd.service — Key remapping daemon"
    );
    assert_eq!(stopped_report.state, "stopped");
    assert_eq!(stopped_report.state_summary, "stopped");
    assert_eq!(
        stopped_report.unit_line,
        format!("Unit: {} (disabled)", units.join("keyd.service").display())
    );
    for expected in [
        "Type: simple · User: root:root",
        "Exec: /bin/sh -c exec sleep 30",
        "Standard streams: stdin=null stdout=null stderr=capture",
        "Restart: no (100ms), consecutive restarts: 0",
        "Last exit: -",
    ] {
        assert!(
            stopped_report.process.contains(&expected.to_string()),
            "missing {expected:?} in {stopped_report:?}"
        );
    }
    assert!(
        stopped_report
            .process
            .iter()
            .any(|line| line.starts_with("Memory: ") && line.contains(" · Processes: ")),
        "{stopped_report:?}"
    );
    for dep in ["Requires", "Wants", "After", "Before"] {
        assert!(
            stopped_report
                .deps
                .contains(&(dep.to_string(), "-".to_string())),
            "missing {dep} in {stopped_report:?}"
        );
    }

    // ENABLE loads the unit into the running supervisor (without starting it).
    let enabled_response = send(&socket, "ENABLE keyd").unwrap();
    match enabled_response {
        Response::Ok(lines) => assert!(
            lines[0].starts_with("enabled keyd.service -> "),
            "{lines:?}"
        ),
        other => panic!("ENABLE failed: {other:?}"),
    }
    let lines = status_lines(&socket);
    assert_eq!(
        unit_state(&lines, "keyd.service").as_deref(),
        Some("stopped"),
        "{lines:?}"
    );
    assert_eq!(
        unit_pid(&lines, "keyd.service").as_deref(),
        Some("-"),
        "{lines:?}"
    );

    // START accepts the unit without the .service suffix.
    assert_eq!(
        send(&socket, "START keyd").unwrap(),
        Response::Ok(vec!["keyd.service: start requested".to_string()])
    );
    let lines = wait_for_unit_state(&socket, "keyd.service", "running");
    assert!(
        unit_pid(&lines, "keyd.service").is_some_and(|pid| pid != "-"),
        "{lines:?}"
    );

    // Per-unit STATUS reports detailed properties.
    let Response::Ok(details) = send(&socket, "STATUS keyd").unwrap() else {
        panic!("STATUS keyd failed");
    };
    let report =
        runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
    assert_eq!(report.header, "● keyd.service — Key remapping daemon");
    assert_eq!(report.state, "running");
    assert!(
        report.state_summary.starts_with("running (PID ")
            && report.state_summary.contains(" · up "),
        "{report:?}"
    );
    assert!(
        report.unit_line.starts_with("Unit: ") && report.unit_line.ends_with("(enabled)"),
        "{report:?}"
    );
    for expected in [
        "Type: simple · User: root:root",
        "Standard streams: stdin=null stdout=null stderr=capture",
        "Restart: no (100ms), consecutive restarts: 0",
        "Last exit: -",
    ] {
        assert!(
            report.process.contains(&expected.to_string()),
            "missing {expected:?} in {report:?}"
        );
    }
    for dep in ["Requires", "Wants", "After", "Before"] {
        assert!(
            report.deps.contains(&(dep.to_string(), "-".to_string())),
            "missing {dep} in {report:?}"
        );
    }
    assert!(
        report
            .process
            .iter()
            .any(|line| line.starts_with("Exec: /bin/sh -c ")),
        "{details:?}"
    );
    assert!(
        report
            .process
            .iter()
            .any(|line| line.starts_with("Memory: ") && line.contains(" · Processes: ")),
        "{report:?}"
    );

    // START also loads an installed-but-never-enabled unit on demand.
    assert_eq!(
        send(&socket, "START ondemand").unwrap(),
        Response::Ok(vec!["ondemand.service: start requested".to_string()])
    );
    wait_for_unit_state(&socket, "ondemand.service", "running");

    // Unknown units still report the familiar error.
    assert_eq!(
        send(&socket, "STATUS nope.service").unwrap(),
        Response::Err("unit not found: nope.service".to_string())
    );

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
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn failed_unit_overview_and_status_show_exit_and_output() {
    let root = temp_dir("failure-status");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("fail.service"),
        "[Unit]\nDescription=Failing demo\n[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'echo boom-cause; echo boom-stderr >&2; exit 42'\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("fail.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    let lines = wait_for_unit_state(&socket, "fail.service", "failed");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("Summary: 1 unit (1 failed)")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"Failed: fail.service: exited with code 42".to_string()),
        "{lines:?}"
    );

    let Response::Ok(details) = send(&socket, "STATUS fail").unwrap() else {
        panic!("STATUS fail failed");
    };
    let report =
        runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
    assert_eq!(report.header, "✗ fail.service — Failing demo");
    assert_eq!(report.state, "failed");
    assert!(
        report.state_summary.starts_with("failed (exit code 42) · ")
            && report.state_summary.ends_with(" ago"),
        "{report:?}"
    );
    for expected in [
        "Exec: /bin/sh -c echo boom-cause; echo boom-stderr >&2; exit 42",
        "Last exit: exited with code 42",
    ] {
        assert!(
            report.process.contains(&expected.to_string()),
            "missing {expected:?} in {report:?}"
        );
    }
    assert!(
        report.recent.contains(&"boom-cause".to_string()),
        "{report:?}"
    );
    assert!(
        report.recent.contains(&"boom-stderr".to_string()),
        "{report:?}"
    );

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
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn recent_output_is_limited_to_last_ten_lines() {
    let root = temp_dir("recent-cap");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("noisy.service"),
        "[Unit]\nDescription=Noisy failure\n[Service]\nType=simple\nRestart=no\nExecStart=/bin/sh -c 'seq 1 15 | sed s/^/line-/; exit 3'\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("noisy.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    wait_for_unit_state(&socket, "noisy.service", "failed");
    let Response::Ok(details) = send(&socket, "STATUS noisy").unwrap() else {
        panic!("STATUS noisy failed");
    };
    let report =
        runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
    assert!(
        report.state_summary.starts_with("failed (exit code 3) · "),
        "{report:?}"
    );
    assert!(
        report
            .process
            .contains(&"Last exit: exited with code 3".to_string()),
        "{report:?}"
    );
    for n in 6..=15 {
        assert!(
            report.recent.contains(&format!("line-{n}")),
            "missing line-{n} in {report:?}"
        );
    }
    for n in 1..=5 {
        assert!(
            !report.recent.contains(&format!("line-{n}")),
            "line-{n} should have been dropped: {report:?}"
        );
    }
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
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn start_and_restart_pick_up_edited_unit_and_reject_broken_edit() {
    let root = temp_dir("reload-edit");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    let old_stop_marker = root.join("old-stop-ran");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("a.service"),
        format!(
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 1111\nExecStop=/bin/sh -c 'echo old > {}'\n",
            old_stop_marker.display()
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("a.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    wait_for_unit_state(&socket, "a.service", "running");

    let running_exec = |sock: &Path| -> String {
        let Response::Ok(details) = send(sock, "STATUS a.service").unwrap() else {
            panic!("STATUS a.service failed");
        };
        let report =
            runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
        report
            .process
            .into_iter()
            .find(|line| line.starts_with("Exec: "))
            .expect("Exec line")
    };
    assert_eq!(running_exec(&socket), "Exec: /bin/sleep 1111");

    // Broken edit must return an error and keep the old service running.
    fs::write(units.join("a.service"), "[Service\nbroken").unwrap();
    match send(&socket, "RESTART a.service").unwrap() {
        Response::Err(_) => {}
        other => panic!("expected error on broken restart, got {other:?}"),
    }
    assert_eq!(running_exec(&socket), "Exec: /bin/sleep 1111");

    // Valid edit + restart must run the OLD ExecStop, then start the NEW ExecStart (2222).
    fs::write(
        units.join("a.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 2222\n",
    )
    .unwrap();
    match send(&socket, "RESTART a.service").unwrap() {
        Response::Ok(_) => {}
        other => panic!("RESTART failed: {other:?}"),
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if running_exec(&socket) == "Exec: /bin/sleep 2222" {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(running_exec(&socket), "Exec: /bin/sleep 2222");
    assert!(
        old_stop_marker.exists(),
        "restart must run old ExecStop before swapping to the new definition"
    );

    // Stop, edit to 3333, and start must pick up 3333.
    match send(&socket, "STOP a.service").unwrap() {
        Response::Ok(_) => {}
        other => panic!("STOP failed: {other:?}"),
    }
    wait_for_unit_state(&socket, "a.service", "stopped");
    fs::write(
        units.join("a.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 3333\n",
    )
    .unwrap();
    match send(&socket, "START a.service").unwrap() {
        Response::Ok(_) => {}
        other => panic!("START failed: {other:?}"),
    }
    wait_for_unit_state(&socket, "a.service", "running");
    assert_eq!(running_exec(&socket), "Exec: /bin/sleep 3333");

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
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn watch_streams_ndjson_state_transitions() {
    use std::io::{BufRead, BufReader};
    let root = temp_dir("watch-stream");
    let units = root.join("units");
    let enabled = root.join("enabled");
    let socket = root.join("control.sock");
    fs::create_dir_all(&units).unwrap();
    fs::write(
        units.join("w.service"),
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/sleep 60\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args(["--tick-ms", "50", "--stop-grace-ms", "200", "--unit-dir"])
        .arg(&units)
        .arg("--enabled-dir")
        .arg(&enabled)
        .arg("--control-socket")
        .arg(&socket)
        .arg("w.service")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");
    wait_for_file(&socket, "control socket");
    wait_for_unit_state(&socket, "w.service", "running");

    let mut watcher = UnixStream::connect(&socket).expect("connect watcher");
    watcher
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    watcher.write_all(b"WATCH\n").unwrap();
    let mut reader = BufReader::new(watcher);
    let mut header = String::new();
    reader.read_line(&mut header).unwrap();
    assert_eq!(header.trim(), "OK");

    let _ = send(&socket, "STOP w.service").unwrap();
    let mut seen_stopped = false;
    let mut line = String::new();
    for _ in 0..8 {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line.contains("\"unit\":\"w.service\"") && line.contains("\"to\":\"stopped\"") {
            seen_stopped = true;
            assert!(
                line.contains("\"v\":1") && line.contains("\"seq\":"),
                "{line}"
            );
            break;
        }
    }
    assert!(seen_stopped, "did not observe stopped event: {line}");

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
    let _ = fs::remove_dir_all(&root);
}
