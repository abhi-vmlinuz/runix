//! Tiny logging helpers.
//!
//! When run as PID 1 the kernel gives us `/dev/console` as stdin/stdout/stderr,
//! so writing to stderr reaches the serial console (and therefore the VM log).
//! Each line is assembled into one String and written with a single `write`
//! so concurrent kernel printk output cannot split the line mid-way.
//! No async, no buffering across lines.
//!
//! The console log level is controlled by `RUNIX_LOG_LEVEL` or the kernel
//! command line option `runix.log_level=` (values: `debug`, `info`, `warn`,
//! `error`, `quiet`). The default is `info`.

use std::fmt::Arguments;
use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

const LEVEL_DEBUG: u8 = 0;
const LEVEL_INFO: u8 = 1;
const LEVEL_WARN: u8 = 2;
const LEVEL_ERROR: u8 = 3;
const LEVEL_QUIET: u8 = 4;

static LOG_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_INFO);

fn parse_level(value: &str) -> Option<u8> {
    match value.trim().to_ascii_lowercase().as_str() {
        "debug" | "0" => Some(LEVEL_DEBUG),
        "info" | "1" => Some(LEVEL_INFO),
        "warn" | "warning" | "2" => Some(LEVEL_WARN),
        "error" | "err" | "3" => Some(LEVEL_ERROR),
        "quiet" | "off" | "none" | "4" => Some(LEVEL_QUIET),
        _ => None,
    }
}

/// Configure the console log level from `RUNIX_LOG_LEVEL` and the kernel
/// command line (`runix.log_level=...`, last occurrence wins). Unknown values
/// are ignored and keep the default (`info`).
pub fn init() {
    let mut level = LEVEL_INFO;
    if let Ok(value) = std::env::var("RUNIX_LOG_LEVEL")
        && let Some(parsed) = parse_level(&value)
    {
        level = parsed;
    }
    if let Ok(cmdline) = std::fs::read_to_string("/proc/cmdline") {
        for arg in cmdline.split_whitespace() {
            if let Some(value) = arg.strip_prefix("runix.log_level=")
                && let Some(parsed) = parse_level(value)
            {
                level = parsed;
            }
        }
    }
    LOG_LEVEL.store(level, Ordering::Relaxed);
}

/// True if a message at `level` should be written.
fn enabled(level: u8) -> bool {
    level >= LOG_LEVEL.load(Ordering::Relaxed)
}

/// Write one line: `runix: <message>`.
///
/// Write errors are ignored on purpose: an init system must keep running
/// even if the console disappears.
pub fn info(args: Arguments<'_>) {
    if enabled(LEVEL_INFO) {
        write_line("", args);
    }
}

/// Write one warning line: `runix: warning: <message>`.
pub fn warn(args: Arguments<'_>) {
    if enabled(LEVEL_WARN) {
        write_line("warning: ", args);
    }
}

/// Write one error line: `runix: error: <message>`.
pub fn error(args: Arguments<'_>) {
    if enabled(LEVEL_ERROR) {
        write_line("error: ", args);
    }
}

/// Write one service log line: `runix: <unit>: <message>`.
pub fn service(unit: &str, message: &str) {
    if !enabled(LEVEL_INFO) {
        return;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_log_levels() {
        assert_eq!(parse_level("debug"), Some(LEVEL_DEBUG));
        assert_eq!(parse_level("INFO"), Some(LEVEL_INFO));
        assert_eq!(parse_level("warn"), Some(LEVEL_WARN));
        assert_eq!(parse_level("warning"), Some(LEVEL_WARN));
        assert_eq!(parse_level("error"), Some(LEVEL_ERROR));
        assert_eq!(parse_level("quiet"), Some(LEVEL_QUIET));
        assert_eq!(parse_level("off"), Some(LEVEL_QUIET));
        assert_eq!(parse_level("3"), Some(LEVEL_ERROR));
        assert_eq!(parse_level("nope"), None);
    }
}
