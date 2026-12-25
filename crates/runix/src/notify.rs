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
use std::path::{Path, PathBuf};

use crate::cgroups::sanitize_unit_name;

/// Epoll tokens for notify sockets start here, well above log pipe tokens
/// (which start at 1000).
pub const FIRST_NOTIFY_TOKEN: u64 = 1_000_000;
const MAX_DATAGRAM_BYTES: usize = 64 * 1024;
/// Maximum bytes of a socket file name before hashing.
const MAX_SOCKET_FILE_LEN: usize = 64;

/// `(unit_name, parsed NOTIFY_SOCKET key/value pairs)`.
pub type NotifyEvent = (String, Vec<(String, String)>);

struct NotifySocket {
    unit: String,
    path: PathBuf,
    fd: OwnedFd,
}

/// Owns all per-unit NOTIFY_SOCKET datagram sockets.
pub struct NotifyRegistry {
    dir: PathBuf,
    next_token: u64,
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
            next_token: FIRST_NOTIFY_TOKEN,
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
        // Drop any stale socket for this unit first.
        self.unregister(epoll_fd, unit)?;

        std::fs::create_dir_all(&self.dir)?;
        let path = self.socket_path(unit);
        let _ = std::fs::remove_file(&path);
        let fd = bind_unix_dgram(&path)?;
        let token = self.next_token;
        self.next_token += 1;
        epoll::add(epoll_fd, &fd, EventData::new_u64(token), EventFlags::IN)?;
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
        let n = unsafe {
            libc::recv(
                socket.fd.as_raw_fd(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => Ok(None),
                _ => Err(err),
            };
        }
        let pairs = parse_notify_datagram(&buf[..n as usize]);
        Ok(Some((socket.unit.clone(), pairs)))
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
    sanitized.hash(&mut hasher);
    let hash = hasher.finish();
    let keep = MAX_SOCKET_FILE_LEN - 5 - 1 - 16;
    format!("{}-{hash:016x}.sock", &sanitized[..keep])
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
            next_token: FIRST_NOTIFY_TOKEN,
            sockets: BTreeMap::new(),
        };

        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let path = registry.register(&epoll, "demo.service").unwrap();
        assert!(path.exists());
        assert_eq!(path, dir.join("demo.service.sock"));

        // Send a datagram to the socket and read it via handle_event.
        let client = std::os::unix::net::UnixDatagram::unbound().unwrap();
        client.send_to(b"READY=1\nSTATUS=hello\n", &path).unwrap();
        let token = *registry.sockets.keys().next().unwrap();
        let (unit, pairs) = registry.handle_event(token).unwrap().unwrap();
        assert_eq!(unit, "demo.service");
        assert_eq!(pairs[0], ("READY".to_string(), "1".to_string()));
        assert_eq!(pairs[1], ("STATUS".to_string(), "hello".to_string()));

        registry.unregister(&epoll, "demo.service").unwrap();
        assert!(!path.exists());
        registry.cleanup();
        assert!(!dir.exists());
    }
}
