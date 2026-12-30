//! Unix domain control socket server for `runixctl`.
//!
//! The listener and every accepted connection are non-blocking and driven by
//! the epoll loop. A stalled or slow client can never block supervision:
//! connections have a hard deadline ([`CONNECTION_TIMEOUT`]) and bounded
//! input/output buffers.

use runix_core::{
    RunMode,
    protocol::{MAX_REQUEST_LEN, Request, Response},
};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::epoll::{self, EventData, EventFlags};

use crate::log;
use crate::supervisor::{Runtime, Supervisor};

/// Hard lifetime limit for one control connection.
pub const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BUDGET: usize = 8;
const MAX_CLIENTS: usize = 32;
const MAX_CLIENTS_PER_UID: usize = 8;
const MAX_WATCHERS: usize = 8;
const MAX_WATCH_BUF: usize = 32 * 1024;
const MAX_RESPONSE: usize = 256 * 1024;
const ACCEPT_BACKOFF: Duration = Duration::from_millis(250);

use crate::epoll_tokens::{Registry, TokenAllocator};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Admin,
    ReadOnly,
}

/// Decide access from kernel-supplied SO_PEERCRED credentials.
pub(crate) fn access_for(mode: RunMode, uid: libc::uid_t) -> Option<Access> {
    match mode {
        RunMode::Pid1 => Some(if uid == 0 {
            Access::Admin
        } else {
            Access::ReadOnly
        }),
        RunMode::Subreaper => {
            if uid == unsafe { libc::geteuid() } {
                Some(Access::Admin)
            } else {
                None
            }
        }
    }
}

/// Non-blocking control socket listener.
pub struct ControlServer {
    listener: UnixListener,
    path: PathBuf,
    mode: RunMode,
}

/// Check from the root down: a validated entry must not be replaceable by
/// another UID. A sticky ancestor (e.g. /tmp) protects its owned children.
pub fn prepare_control_dir(dir: &Path, mode: RunMode) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unsafe control directory: {}", dir.display()),
        )
    };
    let dir = std::path::absolute(dir)?;
    let owner = match mode {
        RunMode::Pid1 => 0,
        RunMode::Subreaper => unsafe { libc::geteuid() },
    };
    let perms = if mode == RunMode::Pid1 { 0o755 } else { 0o700 };
    let opened = crate::safe_dir::parent(&dir, perms)?;
    let meta = opened.metadata()?;
    if meta.uid() != owner
        || (mode == RunMode::Pid1 && meta.gid() != 0)
        || meta.mode() & 0o7777 != perms
    {
        return Err(denied());
    }
    Ok(())
}

fn bind_control_listener(path: &Path, run_mode: RunMode) -> io::Result<UnixListener> {
    let mode = if run_mode == RunMode::Pid1 {
        0o666
    } else {
        0o600
    };
    // PID 1 is single-threaded and starts with umask 0000: set the umask around
    // bind so control.sock is born 0666, with no permissive window. In
    // subreaper mode the directory is already 0700, so applying 0600 after bind
    // cannot expose the socket to another UID and avoids a process-wide umask
    // race for multithreaded test callers.
    let old_mask = if run_mode == RunMode::Pid1 {
        Some(unsafe { libc::umask(0o777 & !mode) })
    } else {
        None
    };
    let result = UnixListener::bind(path);
    if let Some(old_mask) = old_mask {
        unsafe {
            libc::umask(old_mask);
        }
    }
    let listener = result?;
    if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        let _ = fs::remove_file(path);
        return Err(err);
    }
    if let Err(err) = listener.set_nonblocking(true) {
        let _ = fs::remove_file(path);
        return Err(err);
    }
    Ok(listener)
}

impl ControlServer {
    /// Bind the control socket at `path`, replacing a stale socket file.
    pub fn bind(path: &Path, mode: RunMode) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        crate::safe_dir::validate(&path)?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        prepare_control_dir(parent, mode)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() => fs::remove_file(&path)?,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let listener = bind_control_listener(&path, mode)?;
        Ok(Self {
            listener,
            path,
            mode,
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
    uid: libc::uid_t,
    admin: bool,
    stream: UnixStream,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    request_done: bool,
    streaming: bool,
    epoll_out: bool,
    accepted_at: Instant,
}

/// Registry of in-flight control connections driven by the event loop.
pub struct ControlConnections {
    retry_at: Option<Instant>,
    tokens: TokenAllocator,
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
            retry_at: None,
            tokens: TokenAllocator::new(Registry::Control),
            conns: BTreeMap::new(),
        }
    }

    /// Accept a bounded batch. Disarm the listener on capacity or fd pressure.
    pub fn accept_all(
        &mut self,
        epoll_fd: &OwnedFd,
        server: &ControlServer,
        now: Instant,
    ) -> std::io::Result<()> {
        if self.retry_at.is_some() {
            return Ok(());
        }
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for _ in 0..ACCEPT_BUDGET {
            if self.conns.len() >= MAX_CLIENTS {
                break;
            }
            let stream = match server.accept() {
                Ok(Some(stream)) => stream,
                Ok(None) => break,
                Err(err)
                    if matches!(err.raw_os_error(), Some(libc::ENFILE) | Some(libc::EMFILE)) =>
                {
                    return self.pause(epoll_fd, server, now);
                }
                Err(err) => return Err(err),
            };
            let uid = match peer_uid(&stream) {
                Ok(uid) => uid,
                Err(err) => {
                    log::warn(format_args!(
                        "control socket peer credentials failed: {err}"
                    ));
                    rejected += 1;
                    continue;
                }
            };
            let access = match access_for(server.mode, uid) {
                Some(access) => access,
                None => {
                    rejected += 1;
                    continue;
                }
            };
            let admin = access == Access::Admin;
            if self.conns.values().filter(|conn| conn.uid == uid).count() >= MAX_CLIENTS_PER_UID {
                rejected += 1;
                continue;
            }
            if let Err(err) = stream.set_nonblocking(true) {
                log::warn(format_args!(
                    "control socket nonblocking setup failed: {err}"
                ));
                rejected += 1;
                continue;
            }
            let token = self.tokens.allocate()?;
            if let Err(err) =
                epoll::add(epoll_fd, &stream, EventData::new_u64(token), EventFlags::IN)
            {
                return Err(io::Error::from(err));
            }
            self.conns.insert(
                token,
                ControlConnection {
                    uid,
                    admin,
                    stream,
                    in_buf: Vec::new(),
                    out_buf: Vec::new(),
                    out_pos: 0,
                    request_done: false,
                    streaming: false,
                    epoll_out: false,
                    accepted_at: now,
                },
            );
            accepted += 1;
        }
        if self.conns.len() >= MAX_CLIENTS || (accepted == 0 && rejected > 0) {
            self.pause(epoll_fd, server, now)?;
        }
        Ok(())
    }

    fn pause(
        &mut self,
        epoll_fd: &OwnedFd,
        server: &ControlServer,
        now: Instant,
    ) -> io::Result<()> {
        epoll::delete(epoll_fd, server)?;
        self.retry_at = Some(now + ACCEPT_BACKOFF);
        Ok(())
    }

    pub fn resume(
        &mut self,
        epoll_fd: &OwnedFd,
        server: &ControlServer,
        token: u64,
        now: Instant,
    ) -> io::Result<()> {
        if self.retry_at.is_some_and(|deadline| now >= deadline) {
            if self.conns.len() == MAX_CLIENTS {
                self.retry_at = Some(now + ACCEPT_BACKOFF);
            } else {
                epoll::add(epoll_fd, server, EventData::new_u64(token), EventFlags::IN)?;
                self.retry_at = None;
            }
        }
        Ok(())
    }

    /// Earliest connection deadline.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.conns
            .values()
            .filter(|conn| !conn.streaming)
            .map(|conn| conn.accepted_at + CONNECTION_TIMEOUT)
            .chain(self.retry_at)
            .min()
    }

    /// Close connections that exceeded [`CONNECTION_TIMEOUT`].
    pub fn expire(&mut self, epoll_fd: &OwnedFd, now: Instant) {
        let expired: Vec<u64> = self
            .conns
            .iter()
            .filter(|(_, conn)| {
                !conn.streaming
                    && now.saturating_duration_since(conn.accepted_at) >= CONNECTION_TIMEOUT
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
        let watcher_count = self.conns.values().filter(|c| c.streaming).count();
        let Some(conn) = self.conns.get_mut(&token) else {
            return Ok(());
        };
        let mut retire = false;

        if conn.streaming {
            let mut probe = [0u8; 64];
            loop {
                match conn.stream.read(&mut probe) {
                    Ok(0) => {
                        retire = true;
                        break;
                    }
                    Ok(_) => continue,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        retire = true;
                        break;
                    }
                }
            }
            if !retire && write_pending(conn, &rt.epoll, token).is_err() {
                retire = true;
            }
            if retire && let Some(conn) = self.conns.remove(&token) {
                let _ = epoll::delete(&rt.epoll, &conn.stream);
            }
            return Ok(());
        }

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
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        log::warn(format_args!("control socket read failed: {err}"));
                        retire = true;
                        break;
                    }
                }
            }

            if !retire && (too_long || eof || conn.in_buf.contains(&b'\n')) {
                conn.request_done = true;
                let raw = String::from_utf8_lossy(&conn.in_buf).into_owned();
                let response = if too_long {
                    log::info(format_args!("control request rejected: request too long"));
                    Response::Err("request too long".to_string())
                } else {
                    match Request::parse(&raw) {
                        Ok(Request::Watch) => {
                            if watcher_count >= MAX_WATCHERS {
                                log::info(format_args!(
                                    "control request WATCH -> ERR too many watch subscribers"
                                ));
                                Response::Err("too many watch subscribers".to_string())
                            } else {
                                conn.streaming = true;
                                log::info(format_args!("control request WATCH -> streaming"));
                                Response::Ok(Vec::new())
                            }
                        }
                        Ok(request) => {
                            let response = if conn.admin {
                                supervisor.handle_request(&request, rt, now)
                            } else {
                                supervisor.handle_read_only(&request, &rt.logs, now)
                            };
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
                conn.out_buf = bounded_wire(&response);
                conn.out_pos = 0;
                conn.in_buf.clear();
            }
        }

        if !retire && conn.request_done && write_pending(conn, &rt.epoll, token).is_err() {
            retire = true;
        }
        if (retire || (!conn.streaming && conn.request_done && conn.out_pos >= conn.out_buf.len()))
            && let Some(conn) = self.conns.remove(&token)
        {
            let _ = epoll::delete(&rt.epoll, &conn.stream);
        }
        Ok(())
    }

    /// Broadcast queued unit state transitions to active `WATCH` subscribers.
    /// Subscribers whose buffered backlog exceeds [`MAX_WATCH_BUF`] are evicted
    /// immediately so a stalled consumer can never block or bloat PID 1.
    pub fn broadcast_events(&mut self, epoll_fd: &OwnedFd) {
        let (items, dropped) = crate::events::drain();
        if items.is_empty() && dropped == 0 {
            return;
        }
        if !self.conns.values().any(|c| c.streaming) {
            return;
        }
        let mut payload = String::new();
        if dropped > 0 {
            payload.push_str(&crate::events::encode_dropped_ndjson(dropped));
        }
        for ev in &items {
            payload.push_str(&crate::events::encode_ndjson(ev));
        }
        let bytes = payload.as_bytes();
        let mut evict = Vec::new();
        for (&token, conn) in &mut self.conns {
            if !conn.streaming {
                continue;
            }
            if conn.out_pos > 0 {
                if conn.out_pos >= conn.out_buf.len() {
                    conn.out_buf.clear();
                } else {
                    conn.out_buf.drain(..conn.out_pos);
                }
                conn.out_pos = 0;
            }
            if conn.out_buf.len().saturating_add(bytes.len()) > MAX_WATCH_BUF {
                log::warn(format_args!(
                    "evicting slow watch subscriber (backlog exceeded {MAX_WATCH_BUF} bytes)"
                ));
                evict.push(token);
                continue;
            }
            conn.out_buf.extend_from_slice(bytes);
            if write_pending(conn, epoll_fd, token).is_err() {
                evict.push(token);
            }
        }
        for token in evict {
            if let Some(conn) = self.conns.remove(&token) {
                let _ = epoll::delete(epoll_fd, &conn.stream);
            }
        }
    }

    /// Close every in-flight connection.
    pub fn cleanup(&mut self, epoll_fd: &OwnedFd) {
        for (_, conn) in std::mem::take(&mut self.conns) {
            let _ = epoll::delete(epoll_fd, &conn.stream);
        }
    }
}

fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: cred has len bytes of writable storage. Read only on full success.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != size_of::<libc::ucred>() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(unsafe { cred.assume_init() }.uid)
}

fn bounded_wire(response: &Response) -> Vec<u8> {
    let fits = match response {
        Response::Ok(lines) => {
            let mut remaining = MAX_RESPONSE - 3;
            lines.iter().all(|line| {
                if line.len() >= remaining {
                    return false;
                }
                remaining -= line.len() + 1;
                true
            })
        }
        Response::Err(message) => message.len() <= MAX_RESPONSE - 5,
    };
    if fits {
        response.to_wire().into_bytes()
    } else {
        b"ERR response too large\n".to_vec()
    }
}

/// Write at most one bounded chunk without blocking.
fn write_pending(
    conn: &mut ControlConnection,
    epoll_fd: &OwnedFd,
    token: u64,
) -> std::io::Result<()> {
    let end = conn.out_buf.len().min(conn.out_pos + 16 * 1024);
    match conn.stream.write(&conn.out_buf[conn.out_pos..end]) {
        Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
        Ok(n) => conn.out_pos += n,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) => {}
        Err(err) => {
            log::warn(format_args!("control socket write failed: {err}"));
            return Err(err);
        }
    }
    if conn.out_pos < conn.out_buf.len() {
        if !conn.epoll_out {
            epoll::modify(
                epoll_fd,
                &conn.stream,
                EventData::new_u64(token),
                EventFlags::IN | EventFlags::OUT,
            )?;
            conn.epoll_out = true;
        }
    } else if conn.epoll_out {
        epoll::modify(
            epoll_fd,
            &conn.stream,
            EventData::new_u64(token),
            EventFlags::IN,
        )?;
        conn.epoll_out = false;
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
        let server = ControlServer::bind(&path, RunMode::Subreaper).unwrap();
        assert!(path.exists());
        assert_eq!(server.path(), path.as_path());
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(prepare_control_dir(Path::new("/tmp"), RunMode::Subreaper).is_err());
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
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path, RunMode::Subreaper).unwrap();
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
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path, RunMode::Subreaper).unwrap();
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
    fn access_policy_matrix() {
        let me = unsafe { libc::geteuid() };
        assert_eq!(access_for(RunMode::Pid1, 0), Some(Access::Admin));
        if me != 0 {
            assert_eq!(access_for(RunMode::Pid1, me), Some(Access::ReadOnly));
        }
        assert_eq!(access_for(RunMode::Subreaper, me), Some(Access::Admin));
        assert_eq!(access_for(RunMode::Subreaper, me.wrapping_add(1)), None);
    }

    #[test]
    fn pid1_nonroot_client_is_limited_to_in_memory_queries() {
        use crate::children::ChildTable;
        use crate::logs::LogRegistry;
        use crate::notify::NotifyRegistry;
        use crate::sockets::SocketRegistry;
        use crate::supervisor::Runtime;

        let dir = std::env::temp_dir().join(format!(
            "runix-control-auth-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let units_dir = dir.join("units");
        fs::create_dir_all(&units_dir).unwrap();
        fs::write(
            units_dir.join("loaded.service"),
            "[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        fs::write(
            units_dir.join("unloaded.service"),
            "[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        let path = dir.join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = ControlServer {
            listener,
            path: path.clone(),
            mode: RunMode::Pid1,
        };
        let loaded = runix_core::units::parse_unit(
            "loaded.service",
            "[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        let mut sup = Supervisor::new(
            vec![loaded],
            None,
            runix_core::units::UnitLoader::new(vec![units_dir]),
            dir.join("enabled"),
        )
        .unwrap();
        let epoll_fd = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: epoll_fd,
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };
        let mut conns = ControlConnections::new();
        let request =
            |conns: &mut ControlConnections, sup: &mut Supervisor, rt: &mut Runtime, text: &str| {
                let mut client = UnixStream::connect(&path).unwrap();
                client.write_all(text.as_bytes()).unwrap();
                client.write_all(b"\n").unwrap();
                let now = Instant::now();
                conns.accept_all(&rt.epoll, &server, now).unwrap();
                let token = *conns.conns.keys().next().expect("accepted connection");
                conns.handle_event(token, sup, rt, now).unwrap();
                let mut response = String::new();
                client.read_to_string(&mut response).unwrap();
                Response::parse(&response).unwrap()
            };

        assert!(matches!(
            request(&mut conns, &mut sup, &mut rt, "STATUS"),
            Response::Ok(_)
        ));
        assert!(matches!(
            request(&mut conns, &mut sup, &mut rt, "BLAME"),
            Response::Ok(_)
        ));
        let Response::Ok(details) = request(&mut conns, &mut sup, &mut rt, "STATUS loaded.service")
        else {
            panic!("loaded status failed");
        };
        assert!(details.iter().any(|line| line.contains("(loaded)")));

        if unsafe { libc::geteuid() } != 0 {
            // A non-root STATUS for an unloaded unit is refused and must not
            // load it into the supervisor.
            assert_eq!(
                request(&mut conns, &mut sup, &mut rt, "STATUS unloaded.service"),
                Response::Err("unit not loaded: unloaded.service".to_string())
            );
            assert!(!sup.is_loaded("unloaded.service"));
            for command in [
                "START loaded.service",
                "STOP loaded.service",
                "RESTART loaded.service",
                "RELOAD loaded.service",
                "ENABLE unloaded.service",
                "DISABLE loaded.service",
                "CAT loaded.service",
                "OVERRIDE loaded.service",
                "POWEROFF",
                "REBOOT",
            ] {
                assert_eq!(
                    request(&mut conns, &mut sup, &mut rt, command),
                    Response::Err("permission denied: root required".to_string()),
                    "{command}"
                );
            }
        }
        conns.cleanup(&rt.epoll);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_uid_client_limit_pauses_listener() {
        let dir = std::env::temp_dir().join(format!(
            "runix-control-limit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path, RunMode::Subreaper).unwrap();
        let epoll_fd = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        epoll::add(&epoll_fd, &server, EventData::new_u64(3), EventFlags::IN).unwrap();
        let clients: Vec<UnixStream> = (0..MAX_CLIENTS_PER_UID + 2)
            .map(|_| UnixStream::connect(&path).unwrap())
            .collect();
        let now = Instant::now();
        let mut conns = ControlConnections::new();
        conns.accept_all(&epoll_fd, &server, now).unwrap();
        assert_eq!(conns.conns.len(), MAX_CLIENTS_PER_UID);
        conns.accept_all(&epoll_fd, &server, now).unwrap();
        assert_eq!(conns.conns.len(), MAX_CLIENTS_PER_UID);
        assert!(conns.retry_at.is_some());
        assert!(
            conns
                .next_deadline()
                .is_some_and(|deadline| deadline >= now + ACCEPT_BACKOFF)
        );
        drop(clients);
        conns.cleanup(&epoll_fd);
        server.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_pending_restores_in_interest_after_partial_write() {
        let (server_end, client_end) = UnixStream::pair().unwrap();
        server_end.set_nonblocking(true).unwrap();
        client_end.set_nonblocking(true).unwrap();
        let epoll_fd = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let token = 42u64;
        epoll::add(
            &epoll_fd,
            &server_end,
            EventData::new_u64(token),
            EventFlags::IN,
        )
        .unwrap();
        let mut conn = ControlConnection {
            uid: 0,
            admin: true,
            stream: server_end,
            in_buf: Vec::new(),
            out_buf: vec![b'x'; 20 * 1024],
            out_pos: 0,
            request_done: true,
            streaming: true,
            epoll_out: false,
            accepted_at: Instant::now(),
        };
        write_pending(&mut conn, &epoll_fd, token).unwrap();
        assert!(conn.out_pos < conn.out_buf.len());
        assert!(conn.epoll_out);

        let mut reader = client_end;
        let mut buf = [0u8; 32 * 1024];
        while conn.out_pos < conn.out_buf.len() {
            let _ = reader.read(&mut buf);
            write_pending(&mut conn, &epoll_fd, token).unwrap();
        }
        assert!(!conn.epoll_out);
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
