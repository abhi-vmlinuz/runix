//! `runix`: minimal Linux init system and service supervisor.
//!
//! Milestone 1: mode detection (PID 1 vs. user-space subreaper), early PID 1
//! mounts, epoll + signalfd + timerfd event loop, SIGCHLD reaping and clean
//! shutdown. The `.service` parser, DAG, cgroups and control socket arrive in
//! later milestones (see `Overview.md`).

mod cgroups;
mod children;
mod control;
mod emergency;
mod epoll_tokens;
mod event_loop;
mod events;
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
    let (cfg, ignored_args) = match mode {
        RunMode::Pid1 => Config::parse_pid1(args),
        RunMode::Subreaper => match Config::parse(args) {
            Ok(cfg) => (cfg, Vec::new()),
            Err(err) => {
                log::error(format_args!("{err}"));
                eprint!("{HELP}");
                return ExitCode::from(2);
            }
        },
    };
    if mode == RunMode::Subreaper {
        if cfg.help {
            print!("{HELP}");
            return ExitCode::from(0);
        }
        if cfg.version {
            println!("runix {VERSION}");
            return ExitCode::from(0);
        }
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
                    emergency::enter(&format!("early mount failed: {err}"));
                }
            }
            // /proc and /run are now mounted; re-read /proc/cmdline log level
            // (needed on initramfs-less boots) and open the persistent log sink.
            log::init();
            log::init_file(mode);
            if cfg.help || cfg.version {
                log::warn(format_args!(
                    "ignoring --help/--version in PID 1 mode; continuing boot"
                ));
            }
            for arg in &ignored_args {
                log::warn(format_args!(
                    "ignoring non-unit kernel cmdline argument: {arg}"
                ));
            }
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
                return ExitCode::from(1);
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
        Ok(code) => {
            if mode == RunMode::Pid1 {
                emergency::enter(&format!("event loop exited unexpectedly (code {code})"));
            }
            ExitCode::from(code)
        }
        Err(err) => {
            if mode == RunMode::Pid1 {
                emergency::enter(&err.to_string());
            }
            log::error(format_args!("fatal: {err}"));
            ExitCode::from(1)
        }
    }
}
