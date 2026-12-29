//! Directory traversal for supervisor-owned filesystem entries on Linux.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

pub fn validate(path: &Path) -> io::Result<()> {
    if path
        .as_os_str()
        .as_bytes()
        .split(|&b| b == b'/')
        .any(|part| part == b"." || part == b".." || part.contains(&0))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsafe path component",
        ));
    }
    Ok(())
}

pub fn fd_path(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn check_parent(dir: &File, allow_sticky: bool) -> io::Result<()> {
    let meta = dir.metadata()?;
    let trusted_owner = meta.uid() == 0 || meta.uid() == unsafe { libc::geteuid() };
    if !trusted_owner || (meta.mode() & 0o022 != 0 && !(allow_sticky && meta.mode() & 0o1000 != 0))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted directory",
        ));
    }
    Ok(())
}

/// Open a private or read-only-to-others parent. A sticky shared ancestor
/// (e.g. /tmp) is safe only when its child also passes the owner check.
pub fn parent(path: &Path, create_mode: u32) -> io::Result<File> {
    validate(path)?;
    let mut dir = open_dir(if path.is_absolute() {
        Path::new("/")
    } else {
        Path::new(".")
    })?;
    for component in path.components() {
        if let Component::Normal(name) = component {
            check_parent(&dir, true)?;
            dir = child(&dir, Path::new(name), create_mode)?;
        }
    }
    check_parent(&dir, false)?;
    Ok(dir)
}

/// `name` must be a single validated component. Never chmod an existing entry.
pub fn child(parent: &File, name: &Path, mode: u32) -> io::Result<File> {
    let path = fd_path(parent).join(name);
    let created = match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e),
    };
    let dir = open_dir(&path)?;
    if created {
        dir.set_permissions(Permissions::from_mode(mode))?;
    }
    Ok(dir)
}
