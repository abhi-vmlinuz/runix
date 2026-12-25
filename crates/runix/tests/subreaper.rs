//! Tier 1 host test: run the `runix` binary as an unprivileged subreaper,
//! verify it adopts an orphaned grandchild and shuts down cleanly on SIGTERM.

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

#[test]
fn subreaper_adopts_orphans_and_shuts_down_cleanly() {
    let bin = env!("CARGO_BIN_EXE_runix");
    let mut child = Command::new(bin)
        .args([
            "--tick-ms",
            "50",
            "--",
            "/bin/sh",
            "-c",
            "( sleep 0.3; exit 42 ) & exit 0",
        ])
        .env("RUNIX_LOG_TICKS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runix");

    let pid = child.id() as i32;
    sleep(Duration::from_millis(900));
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
        .expect("read runix stderr");

    assert!(
        status.success(),
        "runix should exit cleanly, got {status}; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("mode Subreaper"),
        "expected Subreaper mode; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("PR_SET_CHILD_SUBREAPER enabled"),
        "expected subreaper prctl log; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("(adopted) exited with code 42"),
        "expected adopted orphan reaping with code 42; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("timer tick"),
        "expected timerfd tick; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("subreaper mode: exiting cleanly"),
        "expected clean shutdown log; stderr:\n{stderr}"
    );
}

#[test]
fn version_and_help_exit_zero() {
    let bin = env!("CARGO_BIN_EXE_runix");

    let out = Command::new(bin).arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("runix "),
        "unexpected version output: {stdout}"
    );

    let out = Command::new(bin).arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("--no-mounts"));
}

#[test]
fn panic_hook_runs_before_abort_in_subreaper_mode() {
    let bin = env!("CARGO_BIN_EXE_runix");
    let out = Command::new(bin)
        .env("RUNIX_TEST_PANIC", "1")
        .output()
        .expect("spawn runix");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("runix: panic:")
            && stderr.contains("test panic requested by RUNIX_TEST_PANIC"),
        "panic hook output missing; stderr:\n{stderr}"
    );
    // In subreaper mode the hook returns: release builds (panic = "abort")
    // abort with SIGABRT, debug/test builds unwind and exit with code 101.
    assert!(!out.status.success());
    assert!(
        out.status.signal() == Some(libc::SIGABRT) || out.status.code() == Some(101),
        "unexpected status: {:?}",
        out.status
    );
}

#[test]
fn unknown_option_exits_with_code_2() {
    let bin = env!("CARGO_BIN_EXE_runix");
    let out = Command::new(bin)
        .arg("--definitely-not-an-option")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown option"));
}
