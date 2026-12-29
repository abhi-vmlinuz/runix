//! `runix`: minimal Linux init system and service supervisor.
//!
//! Milestone 1: mode detection (PID 1 vs. user-space subreaper), early PID 1
//! mounts, epoll + signalfd + timerfd event loop, SIGCHLD reaping and clean
//! shutdown. The `.service` parser, DAG, cgroups and control socket arrive in
//! later milestones (see `Overview.md`).

mod cgroups;
mod children;
mod control;
mod epoll_tokens;
mod event_loop;
mod log;
mod logs;
mod mounts;
mod notify;
mod panic_guard;
mod safe_dir;
mod signals;
mod sockets;
mod supervisor;
mod users;

use runix_core::cli::{Config, HELP};
use runix_core::{RunMode, VERSION};
use std::process::ExitCode;

fn main() -> ExitCode {
    let pid = std::process::id();
    let mode = RunMode::from_pid(pid);
    log::init();
    // Install before anything else can panic: a Rust panic in PID 1 must not
    // abort the process and panic the kernel.
    panic_guard::install(mode);

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match Config::parse(args) {
        Ok(cfg) => cfg,
        Err(err) => {
            log::error(format_args!("{err}"));
            if mode != RunMode::Pid1 {
                eprint!("{HELP}");
            }
            return exit_or_park_in_pid1(mode, 2);
        }
    };
    if cfg.help {
        print!("{HELP}");
        return exit_or_park_in_pid1(mode, 0);
    }
    if cfg.version {
        println!("runix {VERSION}");
        return exit_or_park_in_pid1(mode, 0);
    }

    log::info(format_args!(
        "runix {VERSION} starting (pid {pid}, mode {mode:?})"
    ));

    match mode {
        RunMode::Pid1 => {
            if cfg.no_mounts {
                log::info(format_args!("--no-mounts set: skipping early mounts"));
            } else {
                log::info(format_args!("stage 1: mounting early filesystems"));
                if let Err(err) = mounts::mount_early() {
                    log::error(format_args!("{err}"));
                    return exit_or_park_in_pid1(mode, 1);
                }
            }
            // /run is now mounted (tmpfs); open the persistent log sink.
            log::init_file(mode);
        }
        RunMode::Subreaper => {
            log::init_file(mode);
            // prctl(PR_SET_CHILD_SUBREAPER, 1): nonzero marks this process as
            // the reaper for orphaned descendants. Note that passing 0 would
            // *clear* the flag, so the arg must be 1.
            let rc = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
            if rc != 0 {
                log::error(format_args!(
                    "PR_SET_CHILD_SUBREAPER failed: {}",
                    std::io::Error::last_os_error()
                ));
                return exit_or_park_in_pid1(mode, 1);
            }
            log::info(format_args!("PR_SET_CHILD_SUBREAPER enabled"));
        }
    }

    // Debug/test builds only: lets the integration tests exercise the panic
    // hook. Not compiled into the release binary.
    #[cfg(debug_assertions)]
    if std::env::var_os("RUNIX_TEST_PANIC").is_some() {
        panic!("test panic requested by RUNIX_TEST_PANIC");
    }

    match event_loop::run(&cfg, mode) {
        Ok(code) => exit_or_park_in_pid1(mode, code),
        Err(err) => {
            log::error(format_args!("fatal: {err}"));
            exit_or_park_in_pid1(mode, 1)
        }
    }
}

/// Return normally in subreaper mode, but never return in PID 1 mode.
///
/// Exiting PID 1 makes the kernel panic with "Attempted to kill init", so any
/// fatal path in PID 1 logs and parks forever instead.
fn exit_or_park_in_pid1(mode: RunMode, code: u8) -> ExitCode {
    if mode == RunMode::Pid1 {
        log::error(format_args!(
            "fatal error in PID 1; syncing and rebooting in 5s"
        ));
        unsafe {
            libc::sync();
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
        if let Err(err) = rustix::system::reboot(rustix::system::RebootCommand::Restart) {
            log::error(format_args!(
                "emergency reboot failed ({err}); parking forever instead of panicking the kernel"
            ));
        }
        loop {
            std::thread::park();
        }
    }
    ExitCode::from(code)
}
