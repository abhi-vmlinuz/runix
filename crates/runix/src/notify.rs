//! `sd_notify(3)` / `NOTIFY_SOCKET` support.
//!
//! For each `Type=notify` unit `runix` binds a per-unit Unix datagram socket
//! and exports its path as `NOTIFY_SOCKET`. The service sends newline-separated
//! `KEY=VALUE` assignments (the sd_notify protocol); the event loop reads the
//! datagrams and forwards the parsed pairs to `Supervisor::on_notify`.
//!
//! Paths:
//! * PID 1: `/run/runix/notify/<unit>.sock`
//! * Subreaper: `<temp_dir>/runix-notify-<pid>/<unit>.sock`

use runix_core::RunMode;
use rustix::event::epoll::{self, EventData, EventFlags};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::cgroups::sanitize_unit_name;

use crate::epoll_tokens::{Registry, TokenAllocator};
const MAX_DATAGRAM_BYTES: usize = 64 * 1024;
/// Maximum bytes of a socket file name before hashing.
const MAX_SOCKET_FILE_LEN: usize = 64;

/// `(unit_name, parsed NOTIFY_SOCKET key/value pairs)`.
pub type NotifyEvent = (String, NotifyMessage);

pub struct NotifyMessage {
    pub sender: i32,
    pub pairs: Vec<(String, String)>,
}

struct NotifySocket {
    unit: String,
    path: PathBuf,
    fd: OwnedFd,
}

/// Owns all per-unit NOTIFY_SOCKET datagram sockets.
pub struct NotifyRegistry {
    dir: PathBuf,
    tokens: TokenAllocator,
    sockets: BTreeMap<u64, NotifySocket>,
}

impl NotifyRegistry {
    /// Configure the notify socket directory for the current mode.
    ///
    /// The directory is created lazily by [`NotifyRegistry::register`], so
    /// runs without `Type=notify` units never touch the filesystem.
    pub fn new(mode: RunMode) -> Self {
        let dir = match mode {
            RunMode::Pid1 => PathBuf::from("/run/runix/notify"),
            RunMode::Subreaper => {
                std::env::temp_dir().join(format!("runix-notify-{}", std::process::id()))
            }
        };
        Self {
            dir,
            tokens: TokenAllocator::new(Registry::Notify),
            sockets: BTreeMap::new(),
        }
    }

    /// Deterministic socket path for a unit (before binding).
    pub fn socket_path(&self, unit: &str) -> PathBuf {
        self.dir.join(socket_file_name(unit))
    }

    /// Bind the per-unit datagram socket, register it in epoll and return its
    /// path (to be exported as `NOTIFY_SOCKET`).
    pub fn register(&mut self, epoll_fd: &OwnedFd, unit: &str) -> io::Result<PathBuf> {
        let path = self.socket_path(unit);
        if self
            .sockets
            .values()
            .any(|s| s.path == path && s.unit != unit)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "notify socket name collision",
            ));
        }
        let token = self.tokens.allocate()?;
        // Drop any stale socket for this unit first.
        self.unregister(epoll_fd, unit)?;

        match std::fs::DirBuilder::new().mode(0o755).create(&self.dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let meta = std::fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe notify directory",
            ));
        }
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o755))?;
        let _ = std::fs::remove_file(&path);
        let fd = bind_unix_dgram(&path)?;
        if let Err(err) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)) {
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        if let Err(err) = epoll::add(epoll_fd, &fd, EventData::new_u64(token), EventFlags::IN) {
            let _ = std::fs::remove_file(&path);
            return Err(err.into());
        }
        self.sockets.insert(
            token,
            NotifySocket {
                unit: unit.to_string(),
                path: path.clone(),
                fd,
            },
        );
        Ok(path)
    }

    /// Remove the socket for `unit`, if any.
    pub fn unregister(&mut self, epoll_fd: &OwnedFd, unit: &str) -> io::Result<()> {
        let tokens: Vec<u64> = self
            .sockets
            .iter()
            .filter(|(_, socket)| socket.unit == unit)
            .map(|(token, _)| *token)
            .collect();
        for token in tokens {
            if let Some(socket) = self.sockets.remove(&token) {
                let _ = epoll::delete(epoll_fd, &socket.fd);
                let _ = std::fs::remove_file(&socket.path);
            }
        }
        Ok(())
    }

    /// Read one datagram for the socket identified by `token`.
    pub fn handle_event(&mut self, token: u64) -> io::Result<Option<NotifyEvent>> {
        let Some(socket) = self.sockets.get(&token) else {
            return Ok(None);
        };
        let mut buf = vec![0u8; MAX_DATAGRAM_BYTES];
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        let mut control = [0usize; 16];
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = std::mem::size_of_val(&control) as _;
        let n = unsafe { libc::recvmsg(socket.fd.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => Ok(None),
                _ => Err(err),
            };
        }
        let mut sender = None;
        // Linux supplies credential records for SO_PASSCRED; dispose of any
        // installed SCM_RIGHTS descriptors even when a message was truncated.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
            while !cmsg.is_null() {
                let header = &*cmsg;
                if header.cmsg_level == libc::SOL_SOCKET {
                    let data = libc::CMSG_DATA(cmsg);
                    if header.cmsg_type == libc::SCM_CREDENTIALS
                        && header.cmsg_len as usize
                            == libc::CMSG_LEN(size_of::<libc::ucred>() as u32) as usize
                    {
                        sender = Some(data.cast::<libc::ucred>().read_unaligned().pid);
                    } else if header.cmsg_type == libc::SCM_RIGHTS {
                        let bytes = header.cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                        for i in 0..bytes / size_of::<i32>() {
                            libc::close(data.cast::<i32>().add(i).read_unaligned());
                        }
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }
        if msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 {
            return Ok(None);
        }
        Ok(sender.filter(|pid| *pid > 1).map(|sender| {
            (
                socket.unit.clone(),
                NotifyMessage {
                    sender,
                    pairs: parse_notify_datagram(&buf[..n as usize]),
                },
            )
        }))
    }

    /// Close all sockets and remove the directory.
    pub fn cleanup(&mut self) {
        for (_, socket) in std::mem::take(&mut self.sockets) {
            let _ = std::fs::remove_file(&socket.path);
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// Parse an sd_notify datagram into `(key, value)` pairs.
///
/// Each line is `KEY=VALUE`; blank lines and lines without `=` are ignored.
/// Invalid UTF-8 is replaced lossily.
pub fn parse_notify_datagram(data: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(data);
    let mut pairs = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                pairs.push((key.to_string(), value.to_string()));
            }
        }
    }
    pairs
}

/// File name for a unit's notify socket; long names are truncated and hashed
/// so the path always fits in `sockaddr_un::sun_path`.
fn socket_file_name(unit: &str) -> String {
    let sanitized = sanitize_unit_name(unit);
    if sanitized.len() + 5 <= MAX_SOCKET_FILE_LEN {
        return format!("{sanitized}.sock");
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    unit.as_bytes().hash(&mut hasher);
    let hash = hasher.finish();
    let keep = MAX_SOCKET_FILE_LEN - 5 - 1 - 16;
    format!("{}~{hash:016x}.sock", &sanitized[..keep])
}

fn bind_unix_dgram(path: &Path) -> io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= 108 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("NOTIFY_SOCKET path too long: {}", path.display()),
        ));
    }
    unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let enabled = 1i32;
        if libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PASSCRED,
            (&enabled as *const i32).cast(),
            size_of::<i32>() as _,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (i, b) in bytes.iter().enumerate() {
            addr.sun_path[i] = *b as libc::c_char;
        }
        let len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1)
            as libc::socklen_t;
        if libc::bind(
            fd.as_raw_fd(),
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sd_notify_datagram() {
        let pairs = parse_notify_datagram(b"READY=1\nSTATUS=Waiting for things\n");
        assert_eq!(
            pairs,
            vec![
                ("READY".to_string(), "1".to_string()),
                ("STATUS".to_string(), "Waiting for things".to_string())
            ]
        );
    }

    #[test]
    fn parses_multiple_and_ignores_bad_lines() {
        let pairs = parse_notify_datagram(
            b"READY=1\n\nSTATUS=a=b=c\nBROKEN LINE\nMAINPID=123\n\xff\xfe=weird\n",
        );
        assert_eq!(
            pairs,
            vec![
                ("READY".to_string(), "1".to_string()),
                ("STATUS".to_string(), "a=b=c".to_string()),
                ("MAINPID".to_string(), "123".to_string()),
                ("\u{fffd}\u{fffd}".to_string(), "weird".to_string())
            ]
        );
    }

    #[test]
    fn parses_empty_datagram() {
        assert!(parse_notify_datagram(b"").is_empty());
        assert!(parse_notify_datagram(b"\n\n").is_empty());
        assert!(parse_notify_datagram(b"=value\n").is_empty());
    }

    #[test]
    fn socket_file_names_are_bounded() {
        assert_eq!(socket_file_name("demo.service"), "demo.service.sock");
        assert_eq!(
            socket_file_name("getty@ttyS0.service"),
            "getty@ttyS0.service.sock"
        );
        let long = "a".repeat(200) + ".service";
        let name = socket_file_name(&long);
        assert!(name.len() <= MAX_SOCKET_FILE_LEN, "{}", name.len());
        assert!(name.ends_with(".sock"));
        // deterministic
        assert_eq!(name, socket_file_name(&long));
        assert_ne!(
            socket_file_name("a_b.service"),
            socket_file_name("a%5fb.service")
        );
        let long_a = format!("{}a.service", "x".repeat(100));
        let long_b = format!("{}b.service", "x".repeat(100));
        assert_ne!(socket_file_name(&long_a), socket_file_name(&long_b));
    }

    #[test]
    fn registry_binds_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "runix-notify-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut registry = NotifyRegistry {
            dir: dir.clone(),
            tokens: TokenAllocator::new(Registry::Notify),
            sockets: BTreeMap::new(),
        };

        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let path = registry.register(&epoll, "demo.service").unwrap();
        assert!(path.exists());
        assert_eq!(path, dir.join("demo.service.sock"));

        // Send a datagram to the socket and read it via handle_event.
        let client = std::os::unix::net::UnixDatagram::unbound().unwrap();
        client.send_to(b"READY=1\nSTATUS=hello\n", &path).unwrap();
        // SO_PASSCRED authenticates the kernel-supplied sender PID.
        let token = *registry.sockets.keys().next().unwrap();
        let (unit, message) = registry.handle_event(token).unwrap().unwrap();
        assert_eq!(message.sender, std::process::id() as i32);
        let pairs = message.pairs;
        assert_eq!(unit, "demo.service");
        assert_eq!(pairs[0], ("READY".to_string(), "1".to_string()));
        assert_eq!(pairs[1], ("STATUS".to_string(), "hello".to_string()));

        registry.unregister(&epoll, "demo.service").unwrap();
        assert!(!path.exists());
        registry.cleanup();
        assert!(!dir.exists());
    }
}
