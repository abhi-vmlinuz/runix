//! Signal handling through `signalfd(2)`.
//!
//! Instead of async-signal-safe callbacks, every interesting signal is
//! blocked with `sigprocmask` and read synchronously from a file descriptor
//! in the epoll loop. That is the classic signalfd pattern and works for
//! PID 1 as well (the kernel treats a blocked signal consumed through
//! signalfd as handled, unlike a signal with no handler at all).

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Signals watched by the supervisor.
pub const WATCHED: [i32; 5] = [
    libc::SIGCHLD,
    libc::SIGTERM,
    libc::SIGINT,
    libc::SIGPWR,
    libc::SIGQUIT,
];

/// Block the watched signals and return a non-blocking `signalfd` for them.
pub fn setup_signalfd() -> io::Result<OwnedFd> {
    unsafe {
        let mut mask: libc::sigset_t = zeroed();
        libc::sigemptyset(&mut mask);
        for sig in WATCHED {
            libc::sigaddset(&mut mask, sig);
        }
        if libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

/// Read all pending signals from the signalfd.
///
/// Returns signal numbers; an interrupted or would-block read ends the drain.
pub fn read_signals(fd: &OwnedFd) -> io::Result<Vec<i32>> {
    let mut signals = Vec::new();
    loop {
        unsafe {
            let mut info: libc::signalfd_siginfo = zeroed();
            let n = libc::read(
                fd.as_raw_fd(),
                &mut info as *mut libc::signalfd_siginfo as *mut libc::c_void,
                size_of::<libc::signalfd_siginfo>(),
            );
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EAGAIN) => break,
                    Some(libc::EINTR) => continue,
                    _ => return Err(err),
                }
            }
            if n == 0 {
                break;
            }
            if n as usize == size_of::<libc::signalfd_siginfo>() {
                signals.push(info.ssi_signo as i32);
            }
        }
    }
    Ok(signals)
}

/// Reset the signal mask to empty in a freshly forked child.
///
/// Blocked signal masks survive `execve(2)`, so without this every service
/// spawned by `runix` would inherit our blocked SIGCHLD/SIGTERM/... and
/// behave strangely. Called from `Command::pre_exec`.
///
/// # Safety
/// Only async-signal-safe calls (`sigemptyset`, `pthread_sigmask`) are used,
/// which is what `pre_exec` requires.
pub unsafe fn reset_mask_in_child() {
    unsafe {
        let mut empty: libc::sigset_t = zeroed();
        libc::sigemptyset(&mut empty);
        libc::pthread_sigmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
    }
}
