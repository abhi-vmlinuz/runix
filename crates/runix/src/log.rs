//! Tiny logging helpers.
//!
//! When run as PID 1 the kernel gives us `/dev/console` as stdin/stdout/stderr,
//! so writing to stderr reaches the serial console (and therefore the VM log).
//! No allocation-heavy formatting machinery, no async, no buffering.

use std::fmt::Arguments;
use std::io::Write;

/// Write one line: `runix: <message>`.
///
/// Write errors are ignored on purpose: an init system must keep running
/// even if the console disappears.
pub fn info(args: Arguments<'_>) {
    write_line("", args);
}

/// Write one warning line: `runix: warning: <message>`.
pub fn warn(args: Arguments<'_>) {
    write_line("warning: ", args);
}

/// Write one error line: `runix: error: <message>`.
pub fn error(args: Arguments<'_>) {
    write_line("error: ", args);
}

/// Write one service log line: `runix: <unit>: <message>`.
pub fn service(unit: &str, message: &str) {
    let mut out = std::io::stderr().lock();
    let _ = writeln!(out, "runix: {unit}: {message}");
    let _ = out.flush();
}

fn write_line(prefix: &str, args: Arguments<'_>) {
    let mut out = std::io::stderr().lock();
    let _ = writeln!(out, "runix: {prefix}{args}");
    let _ = out.flush();
}
