//! Minimal systemd-compatible `.socket` activation (`Accept=no`).
//!
//! Binds `ListenStream=` and `ListenDatagram=` sockets (Unix paths, abstract
//! `@...` Unix sockets, and TCP/UDP ports or host:port addresses), registers
//! them in epoll, and triggers the target `.service` unit with
//! `LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES` when traffic arrives.
//!
//! Socket activation itself is a standard fd-passing pattern (inetd/launchd/s6)
//! and requires zero systemd binaries or `libsystemd`.

use runix_core::units::{SocketSection, Unit};
use rustix::event::epoll::{self, EventData, EventFlags};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

use crate::log;

use crate::epoll_tokens::{Registry, TokenAllocator};
const DEFAULT_BACKLOG: i32 = 128;
const DEFAULT_DIR_MODE: u32 = 0o755;
/// Matches systemd.socket(5): when SocketMode= is omitted, Unix sockets default to 0666.
const DEFAULT_SOCKET_MODE: u32 = 0o666;

struct BoundPath {
    _parent: Option<File>,
    path: PathBuf,
}

impl BoundPath {
    fn unlink(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct BoundSocket {
    /// Listening fd, kept open for the lifetime of the socket unit so it can be
    /// passed to the activated service and re-armed when the service stops.
    fd: OwnedFd,
    /// Epoll token assigned to this fd.
    token: u64,
    /// Unlinked on cleanup for filesystem Unix sockets.
    unlink_path: Option<BoundPath>,
    /// Human-readable listen address for `status`.
    spec: String,
    /// True while registered in epoll waiting for the next activation event.
    armed: bool,
}

struct ActiveSocketUnit {
    unit_name: String,
    target_service: String,
    fd_names: String,
    sockets: Vec<BoundSocket>,
}

/// Owns all bound `.socket` listeners and their epoll registrations.
pub struct SocketRegistry {
    tokens: TokenAllocator,
    units: BTreeMap<String, ActiveSocketUnit>,
    /// Map epoll token -> socket unit name.
    by_token: BTreeMap<u64, String>,
}

impl Default for SocketRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SocketRegistry {
    pub fn new() -> Self {
        Self {
            tokens: TokenAllocator::new(Registry::Sockets),
            units: BTreeMap::new(),
            by_token: BTreeMap::new(),
        }
    }

    /// Bind every `ListenStream=` and `ListenDatagram=` address declared by
    /// `unit` and arm them in epoll.
    pub fn activate(&mut self, epoll_fd: &OwnedFd, unit: &Unit) -> io::Result<()> {
        let Some(spec) = &unit.socket else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has no [Socket] section", unit.name),
            ));
        };
        if self.units.contains_key(&unit.name) {
            return Ok(());
        }
        let target_service = spec.target_service(&unit.name);
        let dir_mode = spec.directory_mode.unwrap_or(DEFAULT_DIR_MODE);
        let backlog = spec.backlog.unwrap_or(DEFAULT_BACKLOG);
        let fd_name = spec
            .file_descriptor_name
            .clone()
            .unwrap_or_else(|| unit.name.clone());

        let mut bound: Vec<BoundSocket> = Vec::new();
        let mut names: Vec<String> = Vec::new();

        for addr in &spec.listen_stream {
            match self.tokens.allocate().and_then(|token| {
                bind_socket(addr, SocketKind::Stream, spec, dir_mode, backlog)
                    .map(|socket| (token, socket))
            }) {
                Ok((token, (fd, unlink_path))) => {
                    if let Err(err) =
                        epoll::add(epoll_fd, &fd, EventData::new_u64(token), EventFlags::IN)
                    {
                        if let Some(path) = unlink_path {
                            path.unlink();
                        }
                        cleanup_bound(bound);
                        return Err(io::Error::from(err));
                    }
                    bound.push(BoundSocket {
                        fd,
                        token,
                        unlink_path,
                        spec: addr.clone(),
                        armed: true,
                    });
                    names.push(fd_name.clone());
                }
                Err(err) => {
                    for s in &bound {
                        let _ = epoll::delete(epoll_fd, &s.fd);
                    }
                    cleanup_bound(bound);
                    return Err(io::Error::new(
                        err.kind(),
                        format!("{} ListenStream={addr}: {err}", unit.name),
                    ));
                }
            }
        }

        for addr in &spec.listen_datagram {
            match self.tokens.allocate().and_then(|token| {
                bind_socket(addr, SocketKind::Datagram, spec, dir_mode, backlog)
                    .map(|socket| (token, socket))
            }) {
                Ok((token, (fd, unlink_path))) => {
                    if let Err(err) =
                        epoll::add(epoll_fd, &fd, EventData::new_u64(token), EventFlags::IN)
                    {
                        for s in &bound {
                            let _ = epoll::delete(epoll_fd, &s.fd);
                        }
                        if let Some(path) = unlink_path {
                            path.unlink();
                        }
                        cleanup_bound(bound);
                        return Err(io::Error::from(err));
                    }
                    bound.push(BoundSocket {
                        fd,
                        token,
                        unlink_path,
                        spec: addr.clone(),
                        armed: true,
                    });
                    names.push(fd_name.clone());
                }
                Err(err) => {
                    for s in &bound {
                        let _ = epoll::delete(epoll_fd, &s.fd);
                    }
                    cleanup_bound(bound);
                    return Err(io::Error::new(
                        err.kind(),
                        format!("{} ListenDatagram={addr}: {err}", unit.name),
                    ));
                }
            }
        }

        if bound.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} defines no ListenStream= or ListenDatagram=", unit.name),
            ));
        }

        for s in &bound {
            self.by_token.insert(s.token, unit.name.clone());
            log::info(format_args!(
                "{}: listening on {} (triggers {target_service})",
                unit.name, s.spec
            ));
        }
        self.units.insert(
            unit.name.clone(),
            ActiveSocketUnit {
                unit_name: unit.name.clone(),
                target_service,
                fd_names: names.join(":"),
                sockets: bound,
            },
        );
        Ok(())
    }

    /// Close and unlink the sockets owned by `unit_name`.
    pub fn deactivate(&mut self, epoll_fd: &OwnedFd, unit_name: &str) {
        let Some(active) = self.units.remove(unit_name) else {
            return;
        };
        for s in &active.sockets {
            self.by_token.remove(&s.token);
            if s.armed {
                let _ = epoll::delete(epoll_fd, &s.fd);
            }
        }
        cleanup_bound(active.sockets);
    }

    /// Handle an epoll readable event on `token`. Disarms the socket unit's
    /// listeners so the event loop does not busy-spin while the service starts
    /// or runs, and returns `(socket_unit_name, target_service_name)`.
    pub fn on_event(&mut self, epoll_fd: &OwnedFd, token: u64) -> Option<(String, String)> {
        let unit_name = self.by_token.get(&token)?.clone();
        let active = self.units.get_mut(&unit_name)?;
        disarm_unit(epoll_fd, active);
        Some((active.unit_name.clone(), active.target_service.clone()))
    }

    /// Collect all listening fds (and `LISTEN_FDNAMES`) targeting
    /// `service_name`. Disarms those sockets so they don't re-trigger while
    /// the service owns them.
    pub fn fds_for_service(
        &mut self,
        epoll_fd: &OwnedFd,
        service_name: &str,
    ) -> (Vec<RawFd>, String) {
        let mut fds = Vec::new();
        let mut names = Vec::new();
        for active in self.units.values_mut() {
            if active.target_service == service_name {
                disarm_unit(epoll_fd, active);
                for s in &active.sockets {
                    fds.push(s.fd.as_raw_fd());
                }
                if !active.fd_names.is_empty() {
                    names.push(active.fd_names.clone());
                }
            }
        }
        (fds, names.join(":"))
    }

    /// Re-arm all sockets targeting `service_name` (called when the service
    /// stops/exits so the next connection activates it again).
    pub fn rearm_for_service(&mut self, epoll_fd: &OwnedFd, service_name: &str) {
        for active in self.units.values_mut() {
            if active.target_service != service_name {
                continue;
            }
            for s in &mut active.sockets {
                if !s.armed {
                    if let Err(err) =
                        epoll::add(epoll_fd, &s.fd, EventData::new_u64(s.token), EventFlags::IN)
                    {
                        log::warn(format_args!(
                            "{}: cannot re-arm socket {}: {err}",
                            active.unit_name, s.spec
                        ));
                    } else {
                        s.armed = true;
                    }
                }
            }
        }
    }

    /// True if `unit_name` currently has bound listening sockets.
    pub fn is_listening(&self, unit_name: &str) -> bool {
        self.units.contains_key(unit_name)
    }

    /// Close all sockets and unlink any Unix socket files.
    pub fn cleanup(&mut self, epoll_fd: &OwnedFd) {
        let names: Vec<String> = self.units.keys().cloned().collect();
        for name in names {
            self.deactivate(epoll_fd, &name);
        }
    }
}

fn disarm_unit(epoll_fd: &OwnedFd, active: &mut ActiveSocketUnit) {
    for s in &mut active.sockets {
        if s.armed {
            let _ = epoll::delete(epoll_fd, &s.fd);
            s.armed = false;
        }
    }
}

fn cleanup_bound(sockets: Vec<BoundSocket>) {
    for s in sockets {
        if let Some(path) = s.unlink_path {
            path.unlink();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketKind {
    Stream,
    Datagram,
}

fn bind_socket(
    spec: &str,
    kind: SocketKind,
    section: &SocketSection,
    dir_mode: u32,
    backlog: i32,
) -> io::Result<(OwnedFd, Option<BoundPath>)> {
    if spec.starts_with('/') {
        let path = Path::new(spec);
        crate::safe_dir::validate(path)?;
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "socket has no file name")
        })?;
        let parent_path = path.parent().unwrap_or(Path::new("."));
        let parent = if parent_path.as_os_str().is_empty() {
            None
        } else {
            Some(crate::safe_dir::parent(parent_path, dir_mode)?)
        };
        let anchored = match &parent {
            Some(dir) => crate::safe_dir::fd_path(dir).join(name),
            None => PathBuf::from(name),
        };
        let unlink_path = BoundPath {
            _parent: parent,
            path: anchored.clone(),
        };
        match std::fs::symlink_metadata(&anchored) {
            Ok(meta) if meta.file_type().is_socket() => {
                std::fs::remove_file(&anchored)?;
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "socket path already exists and is not a socket: {}",
                        path.display()
                    ),
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let fd = bind_unix(anchored.as_os_str().as_bytes(), false, kind, backlog)?;
        let finish = (|| -> io::Result<()> {
            if section.socket_user.is_some() || section.socket_group.is_some() {
                let identity = crate::users::resolve_identity(
                    section.socket_user.as_deref(),
                    section.socket_group.as_deref(),
                )
                .map_err(|err| io::Error::new(io::ErrorKind::NotFound, err))?;
                // chown before chmod so ownership changes do not clear mode bits.
                chown_path(&anchored, identity.uid, identity.gid)?;
            }
            set_mode(
                &anchored,
                section.socket_mode.unwrap_or(DEFAULT_SOCKET_MODE),
            )?;
            Ok(())
        })();
        if let Err(err) = finish {
            unlink_path.unlink();
            return Err(err);
        }
        return Ok((fd, Some(unlink_path)));
    }
    if let Some(abstract_name) = spec.strip_prefix('@') {
        let fd = bind_unix(abstract_name.as_bytes(), true, kind, backlog)?;
        return Ok((fd, None));
    }
    let addr = parse_ip_listen(spec)?;
    let fd = bind_ip(addr, kind, backlog)?;
    Ok((fd, None))
}

fn chown_path(path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in socket path"))?;
    let raw_uid = uid.unwrap_or(u32::MAX);
    let raw_gid = gid.unwrap_or(u32::MAX);
    if unsafe { libc::chown(cpath.as_ptr(), raw_uid, raw_gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

fn bind_unix(
    name: &[u8],
    is_abstract: bool,
    kind: SocketKind,
    backlog: i32,
) -> io::Result<OwnedFd> {
    let max_len = 107;
    if name.len() > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unix socket path too long",
        ));
    }
    let sock_type = match kind {
        SocketKind::Stream => libc::SOCK_STREAM,
        SocketKind::Datagram => libc::SOCK_DGRAM,
    };
    unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            sock_type | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let len = if is_abstract {
            addr.sun_path[0] = 0;
            for (i, b) in name.iter().enumerate() {
                addr.sun_path[i + 1] = *b as libc::c_char;
            }
            (std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len()) as libc::socklen_t
        } else {
            for (i, b) in name.iter().enumerate() {
                addr.sun_path[i] = *b as libc::c_char;
            }
            (std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1) as libc::socklen_t
        };
        if libc::bind(
            fd.as_raw_fd(),
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        if kind == SocketKind::Stream && libc::listen(fd.as_raw_fd(), backlog) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

fn parse_ip_listen(spec: &str) -> io::Result<SocketAddr> {
    if let Ok(port) = spec.parse::<u16>() {
        return Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            port,
        )));
    }
    spec.parse::<SocketAddr>().map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid listen address '{spec}': {err}"),
        )
    })
}

fn bind_ip(addr: SocketAddr, kind: SocketKind, backlog: i32) -> io::Result<OwnedFd> {
    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let sock_type = match kind {
        SocketKind::Stream => libc::SOCK_STREAM,
        SocketKind::Datagram => libc::SOCK_DGRAM,
    };
    unsafe {
        let fd = libc::socket(
            domain,
            sock_type | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let one: libc::c_int = 1;
        let _ = libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            &one as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        let rc = match addr {
            SocketAddr::V4(v4) => {
                let raw = libc::sockaddr_in {
                    sin_family: libc::AF_INET as libc::sa_family_t,
                    sin_port: v4.port().to_be(),
                    sin_addr: libc::in_addr {
                        s_addr: u32::from_ne_bytes(v4.ip().octets()),
                    },
                    sin_zero: [0; 8],
                };
                libc::bind(
                    fd.as_raw_fd(),
                    &raw as *const libc::sockaddr_in as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
            SocketAddr::V6(v6) => {
                let raw = libc::sockaddr_in6 {
                    sin6_family: libc::AF_INET6 as libc::sa_family_t,
                    sin6_port: v6.port().to_be(),
                    sin6_flowinfo: v6.flowinfo(),
                    sin6_addr: libc::in6_addr {
                        s6_addr: v6.ip().octets(),
                    },
                    sin6_scope_id: v6.scope_id(),
                };
                libc::bind(
                    fd.as_raw_fd(),
                    &raw as *const libc::sockaddr_in6 as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if kind == SocketKind::Stream && libc::listen(fd.as_raw_fd(), backlog) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runix_core::units::parse_unit;
    use std::os::unix::net::{UnixDatagram, UnixStream};

    #[test]
    fn binds_unix_stream_disarms_and_rearms() {
        let dir = std::env::temp_dir().join(format!(
            "runix-sock-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sock_path = dir.join("demo.sock");
        let unit = parse_unit(
            "demo.socket",
            &format!(
                "[Socket]\nListenStream={}\nSocketMode=0660\nDirectoryMode=0755\n",
                sock_path.display()
            ),
        )
        .unwrap();
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut reg = SocketRegistry::new();
        reg.activate(&epoll, &unit).unwrap();
        assert!(sock_path.exists());
        assert!(reg.is_listening("demo.socket"));

        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o660);

        let _client = UnixStream::connect(&sock_path).unwrap();
        let token = *reg.by_token.keys().next().unwrap();
        let (sock_unit, svc) = reg.on_event(&epoll, token).unwrap();
        assert_eq!(sock_unit, "demo.socket");
        assert_eq!(svc, "demo.service");

        let (fds, fd_names) = reg.fds_for_service(&epoll, "demo.service");
        assert_eq!(fds.len(), 1);
        assert_eq!(fd_names, "demo.socket");

        reg.rearm_for_service(&epoll, "demo.service");
        assert!(reg.units["demo.socket"].sockets[0].armed);

        reg.cleanup(&epoll);
        assert!(!sock_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn socket_bind_does_not_chmod_existing_parent_or_follow_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "runix-sock-safe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let parent = root.join("existing");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sock_path = parent.join("demo.sock");
        let unit = parse_unit(
            "demo.socket",
            &format!(
                "[Socket]\nListenStream={}\nDirectoryMode=0700\n",
                sock_path.display()
            ),
        )
        .unwrap();
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut reg = SocketRegistry::new();
        reg.activate(&epoll, &unit).unwrap();
        assert_eq!(
            std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o755
        );
        reg.cleanup(&epoll);

        let real = root.join("real");
        let link = root.join("link");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let escaped = link.join("escape.sock");
        let bad_unit = parse_unit(
            "bad.socket",
            &format!("[Socket]\nListenStream={}\n", escaped.display()),
        )
        .unwrap();
        assert!(reg.activate(&epoll, &bad_unit).is_err());
        assert!(!real.join("escape.sock").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn binds_unix_datagram_and_tcp_ephemeral() {
        let dir = std::env::temp_dir().join(format!(
            "runix-dgram-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dgram_path = dir.join("d.sock");
        let unit = parse_unit(
            "d.socket",
            &format!(
                "[Socket]\nListenDatagram={}\nListenStream=127.0.0.1:0\n",
                dgram_path.display()
            ),
        )
        .unwrap();
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut reg = SocketRegistry::new();
        reg.activate(&epoll, &unit).unwrap();
        let client = UnixDatagram::unbound().unwrap();
        client.send_to(b"hi", &dgram_path).unwrap();
        let (fds, _) = reg.fds_for_service(&epoll, "d.service");
        assert_eq!(fds.len(), 2);
        reg.cleanup(&epoll);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unix_socket_defaults_to_0666_when_mode_omitted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "runix-sock-mode-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sock_path = dir.join("default.sock");
        let unit = parse_unit(
            "default.socket",
            &format!("[Socket]\nListenStream={}\n", sock_path.display()),
        )
        .unwrap();
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).unwrap();
        let mut reg = SocketRegistry::new();
        reg.activate(&epoll, &unit).unwrap();
        assert_eq!(
            std::fs::symlink_metadata(&sock_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o666
        );
        reg.cleanup(&epoll);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_ip_listen_handles_port_and_addr() {
        assert_eq!(
            parse_ip_listen("8080").unwrap(),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 8080))
        );
        assert_eq!(
            parse_ip_listen("127.0.0.1:9000").unwrap(),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9000))
        );
        assert!(parse_ip_listen("not-an-addr").is_err());
    }
}
