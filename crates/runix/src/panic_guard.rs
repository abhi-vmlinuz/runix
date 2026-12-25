//! Last-resort panic handling for PID 1.
//!
//! The release profile uses `panic = "abort"` to keep the static binary
//! small. In PID 1 that would be fatal: `abort()` kills the process and the
//! kernel panics with "Attempted to kill init". The panic hook runs *before*
//! the runtime calls `abort()`, so when running as PID 1 the hook never
//! returns: it logs the panic, syncs, tries a clean poweroff and parks forever
//! if the reboot syscall fails. In subreaper mode the normal abort is fine
//! (the test harness sees a non-zero exit and stderr contains the panic).

use runix_core::RunMode;
use rustix::system::RebootCommand;
use std::io::Write;

/// Install the process-wide panic hook for the given mode.
pub fn install(mode: RunMode) {
    std::panic::set_hook(Box::new(move |info| {
        {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "runix: panic: {info}");
            let _ = err.flush();
        }

        if mode != RunMode::Pid1 {
            // Subreaper: return and let the runtime abort as usual.
            return;
        }

        // PID 1: returning from this hook lets the runtime call abort(), which
        // kills PID 1 and panics the kernel. Never return.
        unsafe {
            libc::sync();
        }
        let result = rustix::system::reboot(RebootCommand::PowerOff);
        {
            let mut err = std::io::stderr().lock();
            match result {
                Ok(()) => {
                    let _ = writeln!(err, "runix: panic: powering off");
                }
                Err(e) => {
                    let _ = writeln!(
                        err,
                        "runix: panic: poweroff syscall failed ({e}); parking PID 1 forever"
                    );
                }
            }
            let _ = err.flush();
        }
        loop {
            std::thread::park();
        }
    }));
}
