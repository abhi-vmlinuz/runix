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
//!
//! Persistent log sink: in PID 1 mode (after `/run` is mounted), all lines at
//! `info` and above (including service output) are also appended to
//! `/run/runix/runix.log` regardless of the console log level, rotating to
//! `<path>.1` at [`MAX_LOG_FILE_BYTES`]. When `runix.log_level=debug` is set,
//! lines also include monotonic `[+S.MMMs]` timestamps and `log::debug` lines
//! are emitted to both console and file. Override the file path with
//! `RUNIX_LOG_FILE` or `runix.log_file=` (set to `none`/`off`/empty to
//! disable). In subreaper mode the file sink is disabled unless
//! `RUNIX_LOG_FILE` is explicitly set.

use runix_core::RunMode;
use std::fmt::Arguments;
use std::fs::{File, OpenOptions, Permissions};
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

const LEVEL_DEBUG: u8 = 0;
const LEVEL_INFO: u8 = 1;
const LEVEL_WARN: u8 = 2;
const LEVEL_ERROR: u8 = 3;
const LEVEL_QUIET: u8 = 4;

/// Default persistent log file in PID 1 mode.
pub const DEFAULT_LOG_FILE: &str = "/run/runix/runix.log";
/// Maximum size of the active log file before rotating to `<path>.1`.
pub const MAX_LOG_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// File mode for the persistent log file (avoids 0666 under PID 1 umask 0000).
const LOG_FILE_MODE: u32 = 0o644;

static LOG_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_INFO);
static LOG_FILE: Mutex<Option<LogSink>> = Mutex::new(None);

fn open_log_file(path: &Path, exclusive: bool) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true)
        .create_new(exclusive)
        .append(true)
        .mode(LOG_FILE_MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe log file",
        ));
    }
    // Tighten existing files created with a looser mode (e.g. 0666 from I-101).
    file.set_permissions(Permissions::from_mode(LOG_FILE_MODE))?;
    Ok(file)
}

struct LogSink {
    _parent: File,
    path: PathBuf,
    file: File,
    bytes: u64,
    max_bytes: u64,
}

impl LogSink {
    fn open(path: PathBuf, max_bytes: u64) -> std::io::Result<Self> {
        crate::safe_dir::validate(&path)?;
        let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
        let parent_dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        let parent = crate::safe_dir::parent(parent_dir, 0o755)?;
        let path = crate::safe_dir::fd_path(&parent).join(name);
        let file = open_log_file(&path, false)?;
        let bytes = file.metadata()?.len();
        Ok(Self {
            _parent: parent,
            path,
            file,
            bytes,
            max_bytes,
        })
    }

    fn write_line(&mut self, line: &str) {
        let len = line.len() as u64;
        if self.bytes > 0 && self.bytes.saturating_add(len) > self.max_bytes {
            let mut rotated = self.path.as_os_str().to_owned();
            rotated.push(".1");
            if std::fs::rename(&self.path, rotated).is_ok()
                && let Ok(fresh) = open_log_file(&self.path, true)
            {
                self.file = fresh;
                self.bytes = 0;
            }
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.bytes = self.bytes.saturating_add(len);
        }
    }
}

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

fn parse_log_file_value(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if trimmed.is_empty() || matches!(trimmed.to_ascii_lowercase().as_str(), "none" | "off") {
        None
    } else {
        Some(PathBuf::from(trimmed))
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

fn level_name(level: u8) -> &'static str {
    match level {
        LEVEL_DEBUG => "debug",
        LEVEL_INFO => "info",
        LEVEL_WARN => "warn",
        LEVEL_ERROR => "error",
        LEVEL_QUIET => "quiet",
        _ => "unknown",
    }
}

fn format_monotonic(secs: u64, nsec: u64) -> String {
    format!("[+{secs}.{:03}s] ", nsec / 1_000_000)
}

fn monotonic_prefix() -> Option<String> {
    if !is_debug() {
        return None;
    }
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 || ts.tv_sec < 0 {
        return None;
    }
    Some(format_monotonic(ts.tv_sec as u64, ts.tv_nsec as u64))
}

fn boot_header(mode: RunMode, level: u8, path: &Path) -> String {
    format!(
        "runix: === boot {} (mode={mode:?}, log_level={}, log_file={}) ===\n",
        env!("CARGO_PKG_VERSION"),
        level_name(level),
        path.display()
    )
}

/// True when debug logging (`runix.log_level=debug` / `RUNIX_LOG_LEVEL=debug`)
/// is active.
pub fn is_debug() -> bool {
    LOG_LEVEL.load(Ordering::Relaxed) == LEVEL_DEBUG
}

/// Open the persistent log file (call after `/run` is mounted in PID 1 mode).
/// Errors are ignored so logging can never prevent boot.
pub fn init_file(mode: RunMode) {
    let mut target: Option<PathBuf> = match mode {
        RunMode::Pid1 => Some(PathBuf::from(DEFAULT_LOG_FILE)),
        RunMode::Subreaper => None,
    };
    if let Ok(value) = std::env::var("RUNIX_LOG_FILE") {
        target = parse_log_file_value(&value);
    }
    if let Ok(cmdline) = std::fs::read_to_string("/proc/cmdline") {
        for arg in cmdline.split_whitespace() {
            if let Some(value) = arg.strip_prefix("runix.log_file=") {
                target = parse_log_file_value(value);
            }
        }
    }
    let sink = target.and_then(|path| {
        let mut sink = LogSink::open(path.clone(), MAX_LOG_FILE_BYTES).ok()?;
        let header = boot_header(mode, LOG_LEVEL.load(Ordering::Relaxed), &path);
        sink.write_line(&header);
        Some(sink)
    });
    if let Ok(mut guard) = LOG_FILE.lock() {
        *guard = sink;
    }
}

/// True if a message at `level` should be written to the console.
fn enabled(level: u8) -> bool {
    level >= LOG_LEVEL.load(Ordering::Relaxed)
}

fn has_file_sink() -> bool {
    LOG_FILE.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Write one debug line: `runix: debug: <message>` (only when `log_level=debug`).
pub fn debug(args: Arguments<'_>) {
    if is_debug() {
        write_line("debug: ", args, true);
    }
}

/// Write one line: `runix: <message>`.
///
/// Write errors are ignored on purpose: an init system must keep running
/// even if the console disappears.
pub fn info(args: Arguments<'_>) {
    let to_console = enabled(LEVEL_INFO);
    if to_console || has_file_sink() {
        write_line("", args, to_console);
    }
}

/// Write one warning line: `runix: warning: <message>`.
pub fn warn(args: Arguments<'_>) {
    let to_console = enabled(LEVEL_WARN);
    if to_console || has_file_sink() {
        write_line("warning: ", args, to_console);
    }
}

/// Write one error line: `runix: error: <message>`.
pub fn error(args: Arguments<'_>) {
    let to_console = enabled(LEVEL_ERROR);
    if to_console || has_file_sink() {
        write_line("error: ", args, to_console);
    }
}

/// Write an emergency line bypassing `LOG_LEVEL` (including `quiet`).
///
/// Writes best-effort to the persistent log file (using `try_lock` so panic
/// hooks cannot deadlock), `/dev/kmsg` with `<2>` (LOG_CRIT), and the console
/// (falling back to opening `/dev/console` directly).
pub fn emergency(args: Arguments<'_>) {
    let mut line = String::with_capacity(160);
    line.push_str("runix: emergency: ");
    let _ = std::fmt::write(&mut line, args);
    line.push('\n');
    write_emergency_raw(&line);
}

/// Write a pre-formatted emergency line without taking blocking locks.
pub fn emergency_raw(line: &str) {
    write_emergency_raw(line);
}

fn write_emergency_raw(line: &str) {
    let bytes = line.as_bytes();
    let mut wrote_console = false;
    if let Some(out) = console() {
        match out {
            Console::File(file) => {
                let mut file = file;
                wrote_console = file.write(bytes).is_ok();
            }
            Console::Socket(file) => {
                let n = unsafe {
                    libc::send(
                        file.as_raw_fd(),
                        bytes.as_ptr().cast(),
                        bytes.len(),
                        libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                    )
                };
                wrote_console = n >= 0;
            }
        }
    }
    if !wrote_console
        && let Ok(mut console) = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open("/dev/console")
    {
        let _ = console.write(bytes);
    }
    if let Ok(mut kmsg) = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open("/dev/kmsg")
    {
        let mut buf = Vec::with_capacity(bytes.len() + 3);
        buf.extend_from_slice(b"<2>");
        buf.extend_from_slice(bytes);
        let _ = kmsg.write(&buf);
    }
    if let Ok(mut guard) = LOG_FILE.try_lock()
        && let Some(sink) = guard.as_mut()
    {
        sink.write_line(line);
    }
}

/// Write one service log line: `runix: <unit>: <message>`.
pub fn service(unit: &str, message: &str) {
    let to_console = enabled(LEVEL_INFO);
    if !to_console && !has_file_sink() {
        return;
    }
    let mut line = String::with_capacity(unit.len() + message.len() + 28);
    if let Some(ts) = monotonic_prefix() {
        line.push_str(&ts);
    }
    line.push_str("runix: ");
    line.push_str(unit);
    line.push_str(": ");
    line.push_str(message);
    line.push('\n');
    write_atomic(&line, to_console);
}

fn write_line(prefix: &str, args: Arguments<'_>, to_console: bool) {
    let mut line = String::with_capacity(144);
    if let Some(ts) = monotonic_prefix() {
        line.push_str(&ts);
    }
    line.push_str("runix: ");
    line.push_str(prefix);
    let _ = std::fmt::write(&mut line, args);
    line.push('\n');
    write_atomic(&line, to_console);
}

// A dup shares O_NONBLOCK with the caller's stderr. Reopen pipes and ttys
// independently; sockets instead support per-send MSG_DONTWAIT.
enum Console {
    File(File),
    Socket(File),
}

fn open_console() -> Option<Console> {
    let stderr = File::from(std::io::stderr().as_fd().try_clone_to_owned().ok()?);
    let kind = stderr.metadata().ok()?.file_type();
    if kind.is_socket() {
        return Some(Console::Socket(stderr));
    }
    if kind.is_file() {
        return Some(Console::File(stderr));
    }
    // Reopen independently so O_NONBLOCK does not leak onto the caller's stderr.
    // Before /proc is mounted in PID 1 (no initramfs), /proc/self/fd/2 does not
    // exist yet; fall back to /dev/console directly.
    OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open("/proc/self/fd/2")
        .or_else(|_| {
            OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                .open("/dev/console")
        })
        .ok()
        .map(Console::File)
}

static CONSOLE: OnceLock<Console> = OnceLock::new();

fn console() -> Option<&'static Console> {
    if let Some(out) = CONSOLE.get() {
        return Some(out);
    }
    let opened = open_console()?;
    let _ = CONSOLE.set(opened);
    CONSOLE.get()
}

fn write_atomic(line: &str, to_console: bool) {
    if to_console && let Some(out) = console() {
        let bytes = line.as_bytes();
        match out {
            Console::File(file) => {
                let mut file = file;
                let _ = file.write(bytes);
            }
            Console::Socket(file) => unsafe {
                libc::send(
                    file.as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                );
            },
        }
    }
    if let Ok(mut guard) = LOG_FILE.lock()
        && let Some(sink) = guard.as_mut()
    {
        sink.write_line(line);
    }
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

    #[test]
    fn parses_log_file_values() {
        assert_eq!(parse_log_file_value(""), None);
        assert_eq!(parse_log_file_value("none"), None);
        assert_eq!(parse_log_file_value("OFF"), None);
        assert_eq!(
            parse_log_file_value("/var/log/runix.log"),
            Some(PathBuf::from("/var/log/runix.log"))
        );
    }

    #[test]
    fn log_sink_rotates_when_limit_exceeded() {
        let dir = std::env::temp_dir().join(format!(
            "runix-log-rot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("runix.log");
        let rotated = dir.join("runix.log.1");
        let mut sink = LogSink::open(path.clone(), 20).unwrap();
        sink.write_line("first line 1234\n");
        sink.write_line("second line 5678\n");
        assert!(rotated.exists(), "expected rotated log file");
        assert_eq!(
            std::fs::read_to_string(&rotated).unwrap(),
            "first line 1234\n"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "second line 5678\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_failure_keeps_active_log_and_does_not_truncate() {
        let dir = std::env::temp_dir().join(format!(
            "runix-log-rotate-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("runix.log");
        let mut sink = LogSink::open(path.clone(), 20).unwrap();
        sink.write_line("first line\n");
        // A non-empty directory at the rotated name makes rename fail.
        let rotated = dir.join("runix.log.1");
        std::fs::create_dir(&rotated).unwrap();
        std::fs::write(rotated.join("blocker"), b"x").unwrap();
        sink.write_line("second line\n");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "first line\nsecond line\n"
        );
        assert!(rotated.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_sink_enforces_0644_on_open_and_rotate() {
        let dir = std::env::temp_dir().join(format!(
            "runix-log-mode-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("runix.log");

        // Create an existing world-writable file (simulating I-101 under umask 0000).
        std::fs::write(&path, "old line\n").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o666)).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o666
        );

        let mut sink = LogSink::open(path.clone(), 20).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );

        // Rotate and confirm the fresh file also gets mode 0644.
        sink.write_line("line that triggers rotation\n");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_helpers_format_timestamps_and_boot_header() {
        assert_eq!(level_name(LEVEL_DEBUG), "debug");
        assert_eq!(level_name(LEVEL_INFO), "info");
        assert_eq!(level_name(LEVEL_WARN), "warn");
        assert_eq!(level_name(LEVEL_ERROR), "error");
        assert_eq!(level_name(LEVEL_QUIET), "quiet");
        assert_eq!(format_monotonic(0, 42_000_000), "[+0.042s] ");
        assert_eq!(format_monotonic(12, 345_999_999), "[+12.345s] ");
        let header = boot_header(RunMode::Pid1, LEVEL_DEBUG, Path::new("/var/log/runix.log"));
        assert!(header.starts_with("runix: === boot "));
        assert!(header.contains("mode=Pid1"));
        assert!(header.contains("log_level=debug"));
        assert!(header.contains("log_file=/var/log/runix.log"));
        assert!(header.ends_with(" ===\n"));
    }
}
