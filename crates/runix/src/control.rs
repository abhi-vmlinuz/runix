//! Unix domain control socket server for `runixctl`.
//!
//! The listener and every accepted connection are non-blocking and driven by
//! the epoll loop. A stalled or slow client can never block supervision:
//! connections have a hard deadline ([`CONNECTION_TIMEOUT`]) and bounded
//! input/output buffers.

use runix_core::protocol::{MAX_REQUEST_LEN, Request, Response};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::epoll::{self, EventData, EventFlags};

use crate::log;
use crate::supervisor::{Runtime, Supervisor};

/// Hard lifetime limit for one control connection.
pub const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Epoll tokens for accepted control connections start here.
/// (log pipes start at 1000, notify sockets at 1\_000\_000).
pub const FIRST_CONTROL_CONN_TOKEN: u64 = 10_000_000;

/// Non-blocking control socket listener.
pub struct ControlServer {
    listener: UnixListener,
    path: PathBuf,
}

impl ControlServer {
    /// Bind the control socket at `path`, replacing a stale socket file.
    pub fn bind(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Accept one pending connection, or `None` if none is queued.
    pub fn accept(&self) -> std::io::Result<Option<UnixStream>> {
        match self.listener.accept() {
            Ok((stream, _)) => Ok(Some(stream)),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.raw_os_error() == Some(libc::EINTR) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    /// Remove the socket file from disk.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl AsFd for ControlServer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.listener.as_fd()
    }
}

struct ControlConnection {
    stream: UnixStream,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    request_done: bool,
    accepted_at: Instant,
}

/// Registry of in-flight control connections driven by the event loop.
pub struct ControlConnections {
    next_token: u64,
    conns: BTreeMap<u64, ControlConnection>,
}

impl Default for ControlConnections {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlConnections {
    pub fn new() -> Self {
        Self {
            next_token: FIRST_CONTROL_CONN_TOKEN,
            conns: BTreeMap::new(),
        }
    }

    /// Accept every pending connection and register it in epoll.
    pub fn accept_all(
        &mut self,
        epoll_fd: &OwnedFd,
        server: &ControlServer,
        now: Instant,
    ) -> std::io::Result<()> {
        while let Some(stream) = server.accept()? {
            stream.set_nonblocking(true)?;
            let token = self.next_token;
            self.next_token += 1;
            epoll::add(epoll_fd, &stream, EventData::new_u64(token), EventFlags::IN)?;
            self.conns.insert(
                token,
                ControlConnection {
                    stream,
                    in_buf: Vec::new(),
                    out_buf: Vec::new(),
                    out_pos: 0,
                    request_done: false,
                    accepted_at: now,
                },
            );
        }
        Ok(())
    }

    /// Earliest connection deadline.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.conns
            .values()
            .map(|conn| conn.accepted_at + CONNECTION_TIMEOUT)
            .min()
    }

    /// Close connections that exceeded [`CONNECTION_TIMEOUT`].
    pub fn expire(&mut self, epoll_fd: &OwnedFd, now: Instant) {
        let expired: Vec<u64> = self
            .conns
            .iter()
            .filter(|(_, conn)| {
                now.saturating_duration_since(conn.accepted_at) >= CONNECTION_TIMEOUT
            })
            .map(|(token, _)| *token)
            .collect();
        for token in expired {
            if let Some(conn) = self.conns.remove(&token) {
                let _ = epoll::delete(epoll_fd, &conn.stream);
                log::warn(format_args!(
                    "control connection closed after timeout ({} ms)",
                    CONNECTION_TIMEOUT.as_millis()
                ));
            }
        }
    }

    /// Handle readability/writability for one connection token.
    pub fn handle_event(
        &mut self,
        token: u64,
        supervisor: &mut Supervisor,
        rt: &mut Runtime,
        now: Instant,
    ) -> std::io::Result<()> {
        let finished = {
            let Some(conn) = self.conns.get_mut(&token) else {
                return Ok(());
            };

            if !conn.request_done {
                let mut too_long = false;
                let mut eof = false;
                loop {
                    let mut chunk = [0u8; 1024];
                    match conn.stream.read(&mut chunk) {
                        Ok(0) => {
                            eof = true;
                            break;
                        }
                        Ok(n) => {
                            conn.in_buf.extend_from_slice(&chunk[..n]);
                            if conn.in_buf.len() > MAX_REQUEST_LEN {
                                too_long = true;
                                break;
                            }
                            if conn.in_buf.contains(&b'\n') {
                                break;
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(err) => return Err(err),
                    }
                }

                if too_long || eof || conn.in_buf.contains(&b'\n') {
                    conn.request_done = true;
                    let raw = String::from_utf8_lossy(&conn.in_buf).into_owned();
                    let response = if too_long {
                        log::info(format_args!("control request rejected: request too long"));
                        Response::Err("request too long".to_string())
                    } else {
                        match Request::parse(&raw) {
                            Ok(request) => {
                                let response = supervisor.handle_request(&request, rt, now);
                                match &response {
                                    Response::Ok(lines) => log::info(format_args!(
                                        "control request {request} -> OK ({} line(s))",
                                        lines.len()
                                    )),
                                    Response::Err(message) => log::info(format_args!(
                                        "control request {request} -> ERR {message}"
                                    )),
                                }
                                response
                            }
                            Err(err) => {
                                log::info(format_args!("control request rejected: {err}"));
                                Response::Err(err)
                            }
                        }
                    };
                    conn.out_buf = response.to_wire().into_bytes();
                    conn.out_pos = 0;
                    conn.in_buf.clear();
                }
            }

            if conn.request_done {
                write_pending(conn, &rt.epoll, token)?;
                conn.out_pos >= conn.out_buf.len()
            } else {
                false
            }
        };

        if finished && let Some(conn) = self.conns.remove(&token) {
            let _ = epoll::delete(&rt.epoll, &conn.stream);
        }
        Ok(())
    }

    /// Close every in-flight connection.
    pub fn cleanup(&mut self, epoll_fd: &OwnedFd) {
        for (_, conn) in std::mem::take(&mut self.conns) {
            let _ = epoll::delete(epoll_fd, &conn.stream);
        }
    }
}

/// Write as much of the response as possible without blocking.
fn write_pending(
    conn: &mut ControlConnection,
    epoll_fd: &OwnedFd,
    token: u64,
) -> std::io::Result<()> {
    while conn.out_pos < conn.out_buf.len() {
        match conn.stream.write(&conn.out_buf[conn.out_pos..]) {
            Ok(0) => break,
            Ok(n) => conn.out_pos += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                // Wait for EPOLLOUT before writing the rest.
                let _ = epoll::modify(
                    epoll_fd,
                    &conn.stream,
                    EventData::new_u64(token),
                    EventFlags::IN | EventFlags::OUT,
                );
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                // Client vanished; consider the response done.
                log::warn(format_args!("control socket write failed: {err}"));
                conn.out_pos = conn.out_buf.len();
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdUnixListener;

    #[test]
    fn bind_replaces_stale_socket_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "runix-control-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path).unwrap();
        assert!(path.exists());
        assert_eq!(server.path(), path.as_path());
        assert!(server.accept().unwrap().is_none());
        server.cleanup();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connections_have_deadlines() {
        let dir = std::env::temp_dir().join(format!(
            "runix-control-deadline-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path).unwrap();
        let epoll_fd = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let _client = UnixStream::connect(&path).unwrap();
        let now = Instant::now();
        let mut conns = ControlConnections::new();
        conns.accept_all(&epoll_fd, &server, now).unwrap();
        assert_eq!(conns.conns.len(), 1);
        let deadline = conns.next_deadline().unwrap();
        assert_eq!(deadline, now + CONNECTION_TIMEOUT);
        // Nothing expires before the deadline.
        conns.expire(&epoll_fd, now + Duration::from_millis(100));
        assert_eq!(conns.conns.len(), 1);
        // Expired after the timeout.
        conns.expire(&epoll_fd, now + CONNECTION_TIMEOUT);
        assert_eq!(conns.conns.len(), 0);
        conns.cleanup(&epoll_fd);
        server.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accept_all_is_nonblocking_on_empty_queue() {
        let dir = std::env::temp_dir().join(format!(
            "runix-control-empty-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path).unwrap();
        let epoll_fd = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut conns = ControlConnections::new();
        let now = Instant::now();
        conns.accept_all(&epoll_fd, &server, now).unwrap();
        assert!(conns.conns.is_empty());
        conns.cleanup(&epoll_fd);
        server.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn std_listener_sanity() {
        // Ensures the temp-dir/UnixListener pattern used by tests works on this host.
        let dir = std::env::temp_dir().join(format!("runix-std-listener-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.sock");
        let _l = StdUnixListener::bind(&path).unwrap();
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
