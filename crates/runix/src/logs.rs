//! Service stdout/stderr logging.
//!
//! Each service gets two non-blocking pipes (stdout and stderr) registered in
//! the level-triggered epoll loop. Each dispatch reads at most one chunk; complete
//! lines are forwarded to the console with a `runix: <unit>: <line>` prefix.
//!
//! Backpressure policy (see Milestone 1 review): if a service writes faster
//! than the sink drains and the per-service pending buffer exceeds
//! [`LOG_BUFFER_LIMIT`], the oldest pending bytes are dropped and counted.
//! A rate-limited warning reports how many bytes were dropped. The supervision
//! loop never blocks waiting for a service's log output.

use rustix::event::epoll::{self, EventData, EventFlags};
use rustix::io::ioctl_fionbio;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

use crate::log;

/// Maximum bytes kept for one incomplete log line per service pipe.
pub const LOG_BUFFER_LIMIT: usize = 64 * 1024;
/// Minimum interval between "dropped bytes" warnings for one service pipe.
pub const LOG_NOTICE_INTERVAL: Duration = Duration::from_secs(1);
/// Number of recent lines retained per unit for failure diagnostics.
pub const RECENT_LINES_PER_UNIT: usize = 20;
/// Maximum bytes stored per retained line.
pub const RECENT_LINE_LIMIT: usize = 512;
const READ_CHUNK: usize = 4096;
use crate::epoll_tokens::{Registry, TokenAllocator};

/// Line buffering with bounded memory and dropped-byte accounting.
#[derive(Debug)]
pub struct LineBuffer {
    max_bytes: usize,
    pending: Vec<u8>,
    dropped_bytes: u64,
    last_notice: Option<Instant>,
    notice_interval: Duration,
}

impl LineBuffer {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            pending: Vec::new(),
            dropped_bytes: 0,
            last_notice: None,
            notice_interval: LOG_NOTICE_INTERVAL,
        }
    }

    /// Feed raw bytes, returning every complete line produced.
    ///
    /// If the remaining incomplete line grows beyond `max_bytes`, the oldest
    /// bytes are dropped and added to the dropped-byte counter.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.pending.drain(..=pos).collect();
            let mut line = String::from_utf8_lossy(&line_bytes[..pos]).into_owned();
            if line.ends_with('\r') {
                line.pop();
            }
            lines.push(line);
        }
        if self.pending.len() > self.max_bytes {
            let excess = self.pending.len() - self.max_bytes;
            self.pending.drain(..excess);
            self.dropped_bytes += excess as u64;
        }
        lines
    }

    /// Flush a leftover partial line at EOF.
    pub fn finish(&mut self) -> Vec<String> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let line_bytes = std::mem::take(&mut self.pending);
        let mut line = String::from_utf8_lossy(&line_bytes).into_owned();
        if line.ends_with('\r') {
            line.pop();
        }
        vec![line]
    }

    /// Rate-limited drop notice: returns the number of dropped bytes to report,
    /// resetting the counter, or `None` if nothing to report yet.
    pub fn take_drop_notice(&mut self, now: Instant) -> Option<u64> {
        if self.dropped_bytes == 0 {
            return None;
        }
        let due = match self.last_notice {
            None => true,
            Some(last) => now.saturating_duration_since(last) >= self.notice_interval,
        };
        if due {
            let count = self.dropped_bytes;
            self.dropped_bytes = 0;
            self.last_notice = Some(now);
            Some(count)
        } else {
            None
        }
    }
}

/// One log pipe (stdout or stderr) belonging to a service.
struct LogPipe {
    unit: String,
    fd: OwnedFd,
    buffer: LineBuffer,
    eof: bool,
}

impl LogPipe {
    fn new(unit: &str, fd: OwnedFd) -> Self {
        Self {
            unit: unit.to_string(),
            fd,
            buffer: LineBuffer::new(LOG_BUFFER_LIMIT),
            eof: false,
        }
    }

    /// Bound both the number of lines and bytes processed in one dispatch.
    fn read_lines(&mut self) -> io::Result<Vec<String>> {
        let mut lines = Vec::new();
        {
            let mut chunk = [0u8; READ_CHUNK];
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    chunk.as_mut_ptr() as *mut libc::c_void,
                    chunk.len(),
                )
            };
            if n > 0 {
                lines.extend(self.buffer.feed(&chunk[..n as usize]));
            } else if n == 0 {
                lines.extend(self.buffer.finish());
                self.eof = true;
            } else {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EAGAIN) | Some(libc::EINTR) => {}
                    _ => return Err(err),
                }
            }
        }
        Ok(lines)
    }
}

/// Collection of service log pipes indexed by their epoll token.
pub struct LogRegistry {
    tokens: TokenAllocator,
    pipes: BTreeMap<u64, LogPipe>,
    /// Most recent output lines per unit, kept even when console logging is
    /// suppressed so a failed service can report why it failed.
    recent: BTreeMap<String, VecDeque<String>>,
}

impl Default for LogRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl LogRegistry {
    pub fn new() -> Self {
        Self {
            tokens: TokenAllocator::new(Registry::Logs),
            pipes: BTreeMap::new(),
            recent: BTreeMap::new(),
        }
    }

    /// Remember one output line for failure diagnostics (bounded per unit).
    fn remember_line(&mut self, unit: &str, line: &str) {
        let mut stored = line[..line.floor_char_boundary(RECENT_LINE_LIMIT)].to_string();
        if stored.len() < line.len() {
            stored.push_str("...");
        }
        let entry = self.recent.entry(unit.to_string()).or_default();
        if entry.len() >= RECENT_LINES_PER_UNIT {
            entry.pop_front();
        }
        entry.push_back(stored);
    }

    /// Most recent output lines for `unit`, oldest first.
    pub fn recent_lines(&self, unit: &str) -> Vec<String> {
        self.recent
            .get(unit)
            .map(|lines| lines.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Drop retained output for `unit` (called when a new service start begins).
    pub fn clear_recent(&mut self, unit: &str) {
        self.recent.remove(unit);
    }

    /// Set `fd` non-blocking, add it to epoll and remember it under a fresh
    /// token.
    pub fn register(&mut self, epoll_fd: &OwnedFd, unit: &str, fd: OwnedFd) -> io::Result<u64> {
        ioctl_fionbio(&fd, true)?;
        let token = self.tokens.allocate()?;
        epoll::add(epoll_fd, &fd, EventData::new_u64(token), EventFlags::IN)?;
        self.pipes.insert(token, LogPipe::new(unit, fd));
        Ok(token)
    }

    /// Handle readability on one log pipe: emit all complete lines, emit a
    /// rate-limited drop notice if needed, and unregister at EOF.
    pub fn handle_event(&mut self, epoll_fd: &OwnedFd, token: u64, now: Instant) -> io::Result<()> {
        let (unit, lines, dropped, eof) = {
            let Some(pipe) = self.pipes.get_mut(&token) else {
                return Ok(());
            };
            let lines = match pipe.read_lines() {
                Ok(lines) => lines,
                Err(err) => {
                    log::warn(format_args!("{}: log read failed: {err}", pipe.unit));
                    pipe.eof = true;
                    Vec::new()
                }
            };
            let dropped = pipe.buffer.take_drop_notice(now);
            let eof = pipe.eof;
            (pipe.unit.clone(), lines, dropped, eof)
        };
        for line in lines {
            self.remember_line(&unit, &line);
            log::service(&unit, &line);
        }
        if let Some(count) = dropped {
            log::warn(format_args!(
                "{unit}: dropped {count} bytes of log output (log sink too slow)"
            ));
        }
        if eof && let Some(pipe) = self.pipes.remove(&token) {
            let _ = epoll::delete(epoll_fd, &pipe.fd);
        }
        Ok(())
    }

    /// Emit pending drop notices on the periodic tick.
    pub fn flush_drop_notices(&mut self, now: Instant) {
        for pipe in self.pipes.values_mut() {
            if let Some(count) = pipe.buffer.take_drop_notice(now) {
                log::warn(format_args!(
                    "{}: dropped {count} bytes of log output (log sink too slow)",
                    pipe.unit
                ));
            }
        }
    }

    /// Read whatever is available on every registered pipe.
    pub fn drain_all(&mut self, epoll_fd: &OwnedFd) -> io::Result<()> {
        let tokens: Vec<u64> = self.pipes.keys().copied().collect();
        for token in tokens {
            self.handle_event(epoll_fd, token, Instant::now())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_buffer_splits_and_flushes() {
        let mut buf = LineBuffer::new(1024);
        assert_eq!(buf.feed(b"hello"), Vec::<String>::new());
        assert_eq!(buf.feed(b" world\nsecond"), vec!["hello world".to_string()]);
        assert_eq!(buf.feed(b" line\r\n"), vec!["second line".to_string()]);
        assert_eq!(buf.feed(b"partial"), Vec::<String>::new());
        assert_eq!(buf.finish(), vec!["partial".to_string()]);
        assert_eq!(buf.finish(), Vec::<String>::new());
        assert_eq!(buf.pending.len(), 0);
    }

    #[test]
    fn line_buffer_handles_blank_lines_and_invalid_utf8() {
        let mut buf = LineBuffer::new(1024);
        assert_eq!(
            buf.feed(b"\n\xff\xfe\n"),
            vec!["".to_string(), "\u{fffd}\u{fffd}".to_string()]
        );
    }

    #[test]
    fn line_buffer_drops_oldest_bytes_when_line_exceeds_limit() {
        let mut buf = LineBuffer::new(8);
        // 5 bytes complete line, no drops
        assert_eq!(buf.feed(b"12345\n"), vec!["12345".to_string()]);
        assert_eq!(buf.dropped_bytes, 0);
        // Incomplete line of 12 bytes: keep the newest 8 ("efghijkl")
        assert_eq!(buf.feed(b"abcdefghijkl"), Vec::<String>::new());
        assert_eq!(buf.pending.len(), 8);
        assert_eq!(buf.dropped_bytes, 4);
        // Completing the line yields the retained tail
        assert_eq!(buf.feed(b"mnop\n"), vec!["efghijklmnop".to_string()]);
    }

    #[test]
    fn one_dispatch_reads_at_most_one_bounded_chunk() {
        use std::os::fd::FromRawFd;
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let mut writer = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fds[1]) });
        use std::io::Write;
        writer.write_all(&vec![b'x'; 5000]).unwrap();
        drop(writer);
        let epoll =
            rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap();
        let mut logs = LogRegistry::new();
        let token = logs.register(&epoll, "demo.service", read_fd).unwrap();
        logs.handle_event(&epoll, token, Instant::now()).unwrap();
        assert!(logs.pipes.contains_key(&token));
        assert!(!logs.pipes[&token].eof);
        assert_eq!(logs.recent_lines("demo.service").len(), 0);
        logs.handle_event(&epoll, token, Instant::now()).unwrap();
        assert!(logs.pipes.contains_key(&token));
        assert_eq!(logs.recent_lines("demo.service").len(), 0);
        logs.handle_event(&epoll, token, Instant::now()).unwrap();
        assert!(!logs.pipes.contains_key(&token));
        assert_eq!(logs.recent_lines("demo.service").len(), 1);
    }

    #[test]
    fn recent_lines_truncate_multibyte_utf8_on_character_boundary() {
        let mut logs = LogRegistry::new();
        let prefix = "a".repeat(RECENT_LINE_LIMIT - 1);
        for tail in ["💡", "é", "\u{fffd}"] {
            logs.remember_line("utf8.service", &format!("{prefix}{tail}tail"));
        }
        for stored in logs.recent_lines("utf8.service") {
            assert_eq!(stored, format!("{prefix}..."));
            assert!(stored.len() <= RECENT_LINE_LIMIT + 3);
        }
    }

    #[test]
    fn recent_lines_are_bounded_and_truncated() {
        let mut logs = LogRegistry::new();
        for i in 0..(RECENT_LINES_PER_UNIT + 5) {
            logs.remember_line("demo.service", &format!("line-{i}"));
        }
        let recent = logs.recent_lines("demo.service");
        assert_eq!(recent.len(), RECENT_LINES_PER_UNIT);
        assert_eq!(recent.first().unwrap(), "line-5");
        assert_eq!(
            recent.last().unwrap(),
            &format!("line-{}", RECENT_LINES_PER_UNIT + 4)
        );
        assert!(logs.recent_lines("other.service").is_empty());
        logs.clear_recent("demo.service");
        assert!(logs.recent_lines("demo.service").is_empty());

        let long = "x".repeat(RECENT_LINE_LIMIT + 50);
        logs.remember_line("long.service", &long);
        let stored = logs.recent_lines("long.service");
        assert_eq!(stored[0].len(), RECENT_LINE_LIMIT + 3);
        assert!(stored[0].ends_with("..."));
        for tail in ["💡", std::str::from_utf8(b"\xef\xbf\xbd").unwrap()] {
            let prefix = "a".repeat(RECENT_LINE_LIMIT - 1);
            logs.remember_line("unicode", &format!("{prefix}{tail}"));
            assert_eq!(
                logs.recent_lines("unicode").last().unwrap(),
                &format!("{prefix}...")
            );
        }
    }

    #[test]
    fn drop_notice_is_rate_limited_and_resets_counter() {
        let mut buf = LineBuffer::new(4);
        let _ = buf.feed(b"abcdefgh"); // drops 4 bytes (pending "efgh")
        let t0 = Instant::now();
        assert_eq!(buf.dropped_bytes, 4);
        assert_eq!(buf.take_drop_notice(t0), Some(4));
        assert_eq!(buf.dropped_bytes, 0);
        assert_eq!(buf.take_drop_notice(t0), None);

        let _ = buf.feed(b"ijkl"); // 4 more dropped, but within interval
        assert_eq!(buf.take_drop_notice(t0 + Duration::from_millis(500)), None);
        assert_eq!(buf.dropped_bytes, 4);
        assert_eq!(
            buf.take_drop_notice(t0 + Duration::from_millis(1000)),
            Some(4)
        );
    }
}
