//! Last-resort panic handling for PID 1.
//!
//! The release profile uses `panic = "abort"` to keep the static binary
//! small. In PID 1 that would be fatal: `abort()` kills the process and the
//! kernel panics with "Attempted to kill init". The panic hook runs *before*
//! the runtime calls `abort()`, so when running as PID 1 the hook never
//! returns: it prints the panic bypassing `runix.log_level=quiet` and enters
//! emergency recovery mode (unless `runix.on_fatal=` opts into park, reboot,
//! or poweroff). In subreaper mode the normal abort is fine (the test harness
//! sees a non-zero exit and stderr contains the panic).

use crate::emergency;
use crate::log;
use runix_core::RunMode;

/// Install the process-wide panic hook for the given mode.
pub fn install(mode: RunMode) {
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("runix: panic: {info}\n");
        if mode != RunMode::Pid1 {
            use std::io::Write;
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(msg.as_bytes());
            let _ = err.flush();
            // Subreaper: return and let the runtime abort as usual.
            return;
        }

        // PID 1: returning from this hook lets the runtime call abort(), which
        // kills PID 1 and panics the kernel. Never return.
        log::emergency_raw(&msg);
        emergency::enter(&format!("panic: {info}"));
    }));
}
