//! Tiny logging helpers.
//!
//! When run as PID 1 the kernel gives us `/dev/console` as stdin/stdout/stderr,
//! so writing to stderr reaches the serial console (and therefore the VM log).
//! Each line is assembled into one String and written with a single `write`
//! so concurrent kernel printk output cannot split the line mid-way.
//! No async, no buffering across lines.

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
    let mut line = String::with_capacity(unit.len() + message.len() + 16);
    line.push_str("runix: ");
    line.push_str(unit);
    line.push_str(": ");
    line.push_str(message);
    line.push('\n');
    write_atomic(&line);
}

fn write_line(prefix: &str, args: Arguments<'_>) {
    let mut line = String::with_capacity(128);
    line.push_str("runix: ");
    line.push_str(prefix);
    let _ = std::fmt::write(&mut line, args);
    line.push('\n');
    write_atomic(&line);
}

/// Single write syscall to stderr; errors are ignored.
fn write_atomic(line: &str) {
    let mut out = std::io::stderr().lock();
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}
