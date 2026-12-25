//! Early PID 1 filesystem mounts and their teardown.
//!
//! Stage 1 of the runit-style boot lifecycle: make `/proc`, `/sys`, `/dev`,
//! `/run` and the unified cgroup v2 hierarchy available before the
//! supervision loop starts. Stage 3 unmounts them in reverse order.

use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};
use std::fs;

use crate::log;

struct MountSpec {
    target: &'static str,
    source: &'static str,
    fstype: &'static str,
    flags: MountFlags,
    data: Option<&'static std::ffi::CStr>,
}

/// Mounts required by PID 1, in dependency order.
///
/// `/dev` is mounted with devtmpfs so the kernel's device nodes appear;
/// `/run` is a small tmpfs (noexec/nosuid/nodev are *not* set here so
/// early userspace tooling and future control socket work normally).
const EARLY_MOUNTS: &[MountSpec] = &[
    MountSpec {
        target: "/proc",
        source: "proc",
        fstype: "proc",
        flags: MountFlags::empty(),
        data: None,
    },
    MountSpec {
        target: "/sys",
        source: "sysfs",
        fstype: "sysfs",
        flags: MountFlags::empty(),
        data: None,
    },
    MountSpec {
        target: "/dev",
        source: "devtmpfs",
        fstype: "devtmpfs",
        flags: MountFlags::empty(),
        data: Some(c"mode=0755"),
    },
    MountSpec {
        target: "/dev/pts",
        source: "devpts",
        fstype: "devpts",
        flags: MountFlags::empty(),
        data: Some(c"mode=0620,ptmxmode=0666"),
    },
    MountSpec {
        target: "/dev/shm",
        source: "tmpfs",
        fstype: "tmpfs",
        flags: MountFlags::empty(),
        data: Some(c"mode=1777"),
    },
    MountSpec {
        target: "/run",
        source: "tmpfs",
        fstype: "tmpfs",
        flags: MountFlags::empty(),
        data: Some(c"mode=0755"),
    },
    MountSpec {
        target: "/sys/fs/cgroup",
        source: "cgroup2",
        fstype: "cgroup2",
        flags: MountFlags::empty(),
        data: None,
    },
];

/// Mount every early filesystem. Returns an error on the first real failure.
pub fn mount_early() -> Result<(), String> {
    for spec in EARLY_MOUNTS {
        if let Err(e) = fs::create_dir_all(spec.target) {
            return Err(format!("cannot create mountpoint {}: {e}", spec.target));
        }
        match mount(spec.source, spec.target, spec.fstype, spec.flags, spec.data) {
            Ok(()) => log::info(format_args!("mounted {} ({})", spec.target, spec.fstype)),
            Err(Errno::BUSY) => {
                log::info(format_args!("{} already mounted", spec.target));
            }
            Err(e) => {
                return Err(format!(
                    "mount {} ({}) failed: {e}",
                    spec.target, spec.fstype
                ));
            }
        }
    }

    // glibc/musl openpty() uses /dev/ptmx; provide the standard symlink when
    // devtmpfs did not create the device node.
    let ptmx = std::path::Path::new("/dev/ptmx");
    if !ptmx.exists() {
        match std::os::unix::fs::symlink("/dev/pts/ptmx", ptmx) {
            Ok(()) => log::info(format_args!("created /dev/ptmx -> /dev/pts/ptmx")),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => log::warn(format_args!("cannot create /dev/ptmx: {e}")),
        }
    }

    Ok(())
}

/// Unmount early filesystems in reverse order. Errors are logged, not fatal:
/// we are on our way down and must still reach `reboot()`.
pub fn unmount_early() {
    for spec in EARLY_MOUNTS.iter().rev() {
        match unmount(spec.target, UnmountFlags::DETACH) {
            Ok(()) => log::info(format_args!("unmounted {}", spec.target)),
            Err(Errno::INVAL) | Err(Errno::NOENT) => {}
            Err(e) => log::warn(format_args!("unmount {} failed: {e}", spec.target)),
        }
    }
}
