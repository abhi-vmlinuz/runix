//! Emergency recovery mode for PID 1.
//!
//! When PID 1 hits an unrecoverable startup error or panic, unconditionally
//! rebooting causes an infinite bootloop on persistent errors. Instead, the
//! default policy prints the failure bypassing `runix.log_level=quiet` (to the
//! console, `/dev/kmsg`, and log file when available), asks Plymouth to release
//! the VT if installed, spawns an interactive maintenance shell (`/sbin/sulogin`
//! falling back to `/bin/sh`), and keeps PID 1 alive reaping orphaned children.
//!
//! Automatic reboot/poweroff is strictly opt-in via `runix.on_fatal=reboot`,
//! `runix.on_fatal=poweroff`, or `runix.on_fatal=park`.

use crate::log;
use rustix::system::RebootCommand;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// Action to take on an unrecoverable PID 1 failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatalPolicy {
    Emergency,
    Park,
    Reboot,
    PowerOff,
}

const SHELL_CANDIDATES: &[&str] = &[
    "/sbin/sulogin",
    "/usr/sbin/sulogin",
    "/usr/bin/sulogin",
    "/bin/sh",
    "/usr/bin/sh",
];

const PLYMOUTH_CANDIDATES: &[&str] = &["/usr/bin/plymouth", "/bin/plymouth"];
const PLYMOUTH_QUIT_TIMEOUT: Duration = Duration::from_secs(2);
const QUICK_EXIT_WINDOW: Duration = Duration::from_millis(500);
const MAX_QUICK_EXITS: u32 = 3;

/// Parse `runix.on_fatal=<policy>` from kernel cmdline text (last wins).
pub fn parse_fatal_policy_cmdline(cmdline: &str) -> FatalPolicy {
    let mut policy = FatalPolicy::Emergency;
    for arg in cmdline.split_whitespace() {
        if let Some(value) = arg.strip_prefix("runix.on_fatal=") {
            match value.trim().to_ascii_lowercase().as_str() {
                "emergency" | "shell" => policy = FatalPolicy::Emergency,
                "park" | "halt" => policy = FatalPolicy::Park,
                "reboot" | "restart" => policy = FatalPolicy::Reboot,
                "poweroff" | "off" => policy = FatalPolicy::PowerOff,
                _ => {}
            }
        }
    }
    policy
}

fn read_fatal_policy() -> FatalPolicy {
    std::fs::read_to_string("/proc/cmdline")
        .map(|s| parse_fatal_policy_cmdline(&s))
        .unwrap_or(FatalPolicy::Emergency)
}

/// Best-effort handoff if Plymouth is holding the console. Never blocks longer
/// than `PLYMOUTH_QUIT_TIMEOUT` and does nothing when Plymouth is absent.
fn quit_plymouth() {
    let Some(bin) = PLYMOUTH_CANDIDATES.iter().find(|p| Path::new(p).exists()) else {
        return;
    };
    let Ok(cpath) = CString::new(*bin) else {
        return;
    };
    let Ok(carg) = CString::new("quit") else {
        return;
    };
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return;
    }
    if pid == 0 {
        unblock_all_signals();
        let argv = [cpath.as_ptr(), carg.as_ptr(), std::ptr::null()];
        unsafe {
            libc::execv(cpath.as_ptr(), argv.as_ptr());
            libc::_exit(127);
        }
    }
    let deadline = Instant::now() + PLYMOUTH_QUIT_TIMEOUT;
    loop {
        let mut status: libc::c_int = 0;
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid
            || (rc < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR))
        {
            break;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn unblock_all_signals() {
    unsafe {
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
    }
}

fn attach_console_stdio() {
    let Ok(cpath) = CString::new("/dev/console") else {
        return;
    };
    unsafe {
        libc::setsid();
        let fd = libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        if fd >= 0 {
            let _ = libc::ioctl(fd, libc::TIOCSCTTY as _, 0);
            for target in [0, 1, 2] {
                if fd != target {
                    let _ = libc::dup2(fd, target);
                }
            }
            if fd > 2 {
                libc::close(fd);
            }
        }
    }
}

fn spawn_shell(path: &str) -> Option<libc::pid_t> {
    let cpath = CString::new(Path::new(path).as_os_str().as_bytes()).ok()?;
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        log::emergency(format_args!(
            "fork failed for {path}: {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    if pid == 0 {
        unblock_all_signals();
        attach_console_stdio();
        let argv = [cpath.as_ptr(), std::ptr::null()];
        unsafe {
            libc::execv(cpath.as_ptr(), argv.as_ptr());
            libc::_exit(127);
        }
    }
    Some(pid)
}

fn wait_shell_and_reap(shell_pid: libc::pid_t) -> libc::c_int {
    loop {
        let mut status: libc::c_int = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return -1;
        }
        if pid == shell_pid {
            return status;
        }
        // Any other PID is an orphaned child; reaping keeps PID 1 clean.
    }
}

fn park_forever(message: &str) -> ! {
    log::emergency(format_args!("{message}"));
    loop {
        let mut status: libc::c_int = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            std::thread::park();
        }
    }
}

/// Handle an unrecoverable PID 1 failure without exiting PID 1 or panicking the kernel.
pub fn enter(reason: &str) -> ! {
    log::emergency(format_args!("fatal PID 1 error: {reason}"));
    unsafe {
        libc::sync();
    }

    match read_fatal_policy() {
        FatalPolicy::Park => {
            park_forever("parking PID 1 (runix.on_fatal=park)");
        }
        FatalPolicy::Reboot => {
            log::emergency(format_args!("rebooting in 5s (runix.on_fatal=reboot)"));
            std::thread::sleep(Duration::from_secs(5));
            if let Err(err) = rustix::system::reboot(RebootCommand::Restart) {
                park_forever(&format!("emergency reboot failed ({err}); parking PID 1"));
            }
            park_forever("reboot syscall returned; parking PID 1");
        }
        FatalPolicy::PowerOff => {
            log::emergency(format_args!("powering off in 5s (runix.on_fatal=poweroff)"));
            std::thread::sleep(Duration::from_secs(5));
            if let Err(err) = rustix::system::reboot(RebootCommand::PowerOff) {
                park_forever(&format!("emergency poweroff failed ({err}); parking PID 1"));
            }
            park_forever("poweroff syscall returned; parking PID 1");
        }
        FatalPolicy::Emergency => {
            quit_plymouth();
            log::emergency(format_args!(
                "entering emergency mode (type 'exit' to respawn shell; use 'reboot -f' / 'poweroff -f' or SysRq to leave)"
            ));

            let mut idx = 0usize;
            let mut quick_exits = 0u32;
            while idx < SHELL_CANDIDATES.len() {
                let candidate = SHELL_CANDIDATES[idx];
                if !Path::new(candidate).exists() {
                    idx += 1;
                    continue;
                }
                log::emergency(format_args!("spawning maintenance shell: {candidate}"));
                let started = Instant::now();
                let Some(shell_pid) = spawn_shell(candidate) else {
                    idx += 1;
                    continue;
                };
                let status = wait_shell_and_reap(shell_pid);
                if libc::WIFEXITED(status) {
                    log::emergency(format_args!(
                        "maintenance shell {candidate} exited with code {}",
                        libc::WEXITSTATUS(status)
                    ));
                } else if libc::WIFSIGNALED(status) {
                    log::emergency(format_args!(
                        "maintenance shell {candidate} killed by signal {}",
                        libc::WTERMSIG(status)
                    ));
                }

                if started.elapsed() < QUICK_EXIT_WINDOW {
                    quick_exits += 1;
                    if quick_exits >= MAX_QUICK_EXITS {
                        log::emergency(format_args!(
                            "maintenance shell {candidate} exited repeatedly; trying next fallback"
                        ));
                        idx += 1;
                        quick_exits = 0;
                    }
                } else {
                    quick_exits = 0;
                }
            }
            park_forever(
                "no working emergency shell available; parking PID 1 (use SysRq or power button)",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fatal_policy_from_cmdline() {
        assert_eq!(parse_fatal_policy_cmdline(""), FatalPolicy::Emergency);
        assert_eq!(
            parse_fatal_policy_cmdline("root=/dev/vda splash runix.log_level=quiet"),
            FatalPolicy::Emergency
        );
        assert_eq!(
            parse_fatal_policy_cmdline("runix.on_fatal=park"),
            FatalPolicy::Park
        );
        assert_eq!(
            parse_fatal_policy_cmdline("runix.on_fatal=reboot"),
            FatalPolicy::Reboot
        );
        assert_eq!(
            parse_fatal_policy_cmdline("runix.on_fatal=reboot runix.on_fatal=poweroff"),
            FatalPolicy::PowerOff
        );
        assert_eq!(
            parse_fatal_policy_cmdline("runix.on_fatal=bogus"),
            FatalPolicy::Emergency
        );
    }
}
