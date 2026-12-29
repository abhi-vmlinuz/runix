//! Cgroup v2 management for supervised services.
//!
//! Every service gets its own cgroup directory:
//! * PID 1 mode: `/sys/fs/cgroup/runix/<unit>` (cgroup2 mounted by
//!   [`crate::mounts`]).
//! * Subreaper mode: `<cgroup2-mount>/<current-cgroup>/runix-<pid>/<unit>`,
//!   i.e. the delegated cgroup of the calling process with a per-instance
//!   sub-directory, so unprivileged host tests use real cgroup v2 too and
//!   parallel `runix` instances do not collide. If that is not writable the
//!   caller falls back to running without cgroups.
//!
//! Placement happens between `fork` and `exec`: the child writes its own pid
//! to `cgroup.procs` before exec, so there is no race where a fast service
//! forks a grandchild before being moved into its cgroup.
//!
//! Teardown uses `cgroup.kill` (Linux 5.14+), which atomically SIGKILLs every
//! process in the cgroup and eliminates PID-file races.

use crate::log;
use runix_core::RunMode;
use runix_core::paths;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Cgroup manager bound to one base directory.
#[derive(Debug, Clone)]
pub struct CgroupManager {
    base: PathBuf,
}

impl CgroupManager {
    /// Detect and create the cgroup base directory for the current mode.
    pub fn detect(mode: RunMode) -> io::Result<Self> {
        match mode {
            RunMode::Pid1 => {
                use std::os::unix::fs::DirBuilderExt;
                let base = PathBuf::from(paths::CGROUP_ROOT);
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o755)
                    .create(&base)?;
                let manager = Self { base };
                // Containers (Docker/Kubernetes) need controllers available in
                // the hierarchy. Ignore individual failures with a warning so a
                // restricted kernel never stops init.
                match enable_controllers_in(Path::new("/sys/fs/cgroup")) {
                    Ok(list) if !list.is_empty() => log::info(format_args!(
                        "enabled root cgroup controllers: {}",
                        list.join(" ")
                    )),
                    Ok(_) => {}
                    Err(err) => {
                        log::warn(format_args!("cannot enable root cgroup controllers: {err}"))
                    }
                }
                match enable_controllers_in(&manager.base) {
                    Ok(list) if !list.is_empty() => log::info(format_args!(
                        "enabled runix cgroup controllers: {}",
                        list.join(" ")
                    )),
                    Ok(_) => {}
                    Err(err) => log::warn(format_args!(
                        "cannot enable runix cgroup controllers: {err}"
                    )),
                }
                Ok(manager)
            }
            RunMode::Subreaper => {
                let mount = find_cgroup2_mount().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "cgroup2 mount not found")
                })?;
                let current = current_cgroup_path().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "no cgroup v2 entry in /proc/self/cgroup",
                    )
                })?;
                let mut base = mount;
                for part in current.split('/').filter(|p| !p.is_empty()) {
                    base.push(part);
                }
                base.push(format!("runix-{}", std::process::id()));
                {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o755)
                        .create(&base)?;
                }
                Ok(Self { base })
            }
        }
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Directory for one unit.
    pub fn unit_dir(&self, unit: &str) -> PathBuf {
        self.base.join(sanitize_unit_name(unit))
    }

    /// Create the per-unit cgroup directory and return its path.
    pub fn prepare_unit(&self, unit: &str) -> io::Result<PathBuf> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = self.unit_dir(unit);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(&dir)?;
        Ok(dir)
    }

    /// Path of the unit's `cgroup.procs` file.
    #[cfg(test)]
    pub fn procs_file(&self, unit: &str) -> PathBuf {
        self.unit_dir(unit).join("cgroup.procs")
    }

    /// Path of the unit's `cgroup.kill` file.
    pub fn kill_file(&self, unit: &str) -> PathBuf {
        self.unit_dir(unit).join("cgroup.kill")
    }

    /// Whether the unit cgroup currently has any processes, read from
    /// `cgroup.events` (`populated 0|1`). Returns `None` when unavailable.
    pub fn is_populated(&self, unit: &str) -> Option<bool> {
        let content = fs::read_to_string(self.unit_dir(unit).join("cgroup.events")).ok()?;
        parse_populated(&content)
    }

    /// Pids currently inside the unit cgroup and all nested child cgroups.
    /// Unreadable cgroups are reported as errors instead of looking empty.
    pub fn pids_checked(&self, unit: &str) -> io::Result<Vec<i32>> {
        let root = self.unit_dir(unit);
        let mut stack = vec![root];
        let mut pids = std::collections::BTreeSet::new();
        while let Some(dir) = stack.pop() {
            match fs::read_to_string(dir.join("cgroup.procs")) {
                Ok(content) => {
                    for line in content.lines() {
                        if let Ok(pid) = line.trim().parse::<i32>() {
                            pids.insert(pid);
                        }
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => match fs::metadata(&dir) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    _ => return Err(err),
                },
                Err(err) => return Err(err),
            }
            match fs::read_dir(&dir) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry?;
                        if entry.file_type()?.is_dir() {
                            stack.push(entry.path());
                        }
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(pids.into_iter().collect())
    }

    /// Pids currently inside the unit cgroup (empty if the cgroup is gone).
    pub fn pids(&self, unit: &str) -> Vec<i32> {
        self.pids_checked(unit).unwrap_or_default()
    }

    /// Whether the unit cgroup (including descendants) has processes.
    pub fn has_processes(&self, unit: &str) -> io::Result<bool> {
        match fs::read_to_string(self.unit_dir(unit).join("cgroup.events")) {
            Ok(content) => match parse_populated(&content) {
                Some(populated) => Ok(populated),
                None => Ok(!self.pids_checked(unit)?.is_empty()),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// SIGKILL every process in the unit cgroup by writing `1` to
    /// `cgroup.kill`.
    pub fn kill_unit(&self, unit: &str) -> io::Result<()> {
        fs::write(self.kill_file(unit), "1")
    }

    /// Remove the unit cgroup directory.
    pub fn remove_unit(&self, unit: &str) -> io::Result<()> {
        remove_cgroup_dir(&self.unit_dir(unit))
    }

    /// Remove the base directory if it is empty (cleanup at shutdown).
    pub fn remove_base(&self) -> io::Result<()> {
        remove_cgroup_dir(&self.base)
    }
}

/// Enable every controller listed in `dir/cgroup.controllers` by writing
/// `+name` entries to `dir/cgroup.subtree_control`. Used at PID 1 startup so
/// child cgroups (including container runtime cgroups) can use CPU, memory,
/// pids and io controllers.
pub fn enable_controllers_in(dir: &Path) -> io::Result<Vec<String>> {
    let content = fs::read_to_string(dir.join("cgroup.controllers"))?;
    let list: Vec<String> = content.split_whitespace().map(str::to_string).collect();
    if list.is_empty() {
        return Ok(list);
    }
    let request: String = list
        .iter()
        .map(|name| format!("+{name}"))
        .collect::<Vec<_>>()
        .join(" ");
    fs::write(dir.join("cgroup.subtree_control"), &request)?;
    Ok(list)
}

/// Parse the `populated` field from a cgroup v2 `cgroup.events` file.
pub fn parse_populated(content: &str) -> Option<bool> {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("populated ") {
            return rest.trim().parse::<u32>().ok().map(|value| value > 0);
        }
    }
    None
}

/// Remove an empty cgroup directory without sleeping in the event loop.
/// Callers may retry on EBUSY during a later timer tick or shutdown pass.
fn remove_cgroup_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(e),
        Err(e) => Err(e),
    }
}

/// Keep unit names readable in cgroup paths while forbidding characters that
/// are not safe inside a single path component.
pub fn sanitize_unit_name(name: &str) -> String {
    use std::fmt::Write;
    if name.is_empty() {
        return "%".to_owned();
    }
    let mut component = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'_' | b'-' | b'@' | b':')
            || (byte == b'.' && !matches!(name, "." | ".."))
        {
            component.push(char::from(byte));
        } else {
            write!(component, "%{byte:02x}").unwrap();
        }
    }
    component
}

/// Find the cgroup2 mount point in the contents of `/proc/self/mounts`.
pub fn find_cgroup2_mount_from(mounts: &str) -> Option<PathBuf> {
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let Some(_source) = fields.next() else {
            continue;
        };
        let Some(target) = fields.next() else {
            continue;
        };
        let Some(fstype) = fields.next() else {
            continue;
        };
        if fstype == "cgroup2" {
            return Some(PathBuf::from(target));
        }
    }
    None
}

/// Find the cgroup2 mount point from `/proc/self/mounts`.
pub fn find_cgroup2_mount() -> Option<PathBuf> {
    fs::read_to_string("/proc/self/mounts")
        .ok()
        .and_then(|s| find_cgroup2_mount_from(&s))
}

/// Extract the cgroup v2 path (`0::/path`) from `/proc/self/cgroup` contents.
pub fn current_cgroup_from(text: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        let hierarchy = parts.next()?;
        let controllers = parts.next()?;
        let path = parts.next()?;
        if hierarchy == "0" && controllers.is_empty() {
            return Some(path.to_string());
        }
    }
    None
}

/// Read the current cgroup v2 path from `/proc/self/cgroup`.
pub fn current_cgroup_path() -> Option<String> {
    fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|s| current_cgroup_from(&s))
}

/// Write the current (child) pid into a `cgroup.procs` file.
///
/// # Safety
/// Caller must ensure `path` is a valid NUL-terminated path. Intended for
/// `Command::pre_exec` between `fork` and `exec`, where only async-signal-safe
/// calls are allowed: `open`, `write` and `close` qualify, and the pid is
/// formatted into a stack buffer without allocation.
pub unsafe fn write_self_pid_to(path: &CString) -> io::Result<()> {
    let fd = loop {
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if fd >= 0 {
            break fd;
        }
        let errno = unsafe { *libc::__errno_location() };
        if errno == libc::EINTR {
            continue;
        }
        return Err(io::Error::from_raw_os_error(errno));
    };

    let pid = std::process::id();
    let mut digits = [0u8; 20];
    let mut ndigits = 0usize;
    let mut value = pid;
    if value == 0 {
        digits[0] = b'0';
        ndigits = 1;
    }
    while value > 0 {
        digits[ndigits] = b'0' + (value % 10) as u8;
        value /= 10;
        ndigits += 1;
    }
    let mut buf = [0u8; 20];
    let mut len = 0usize;
    for i in (0..ndigits).rev() {
        buf[len] = digits[i];
        len += 1;
    }

    let mut written = 0usize;
    while written < len {
        let n = unsafe {
            libc::write(
                fd,
                buf[written..].as_ptr() as *const libc::c_void,
                len - written,
            )
        };
        if n < 0 {
            let errno = unsafe { *libc::__errno_location() };
            if errno == libc::EINTR {
                continue;
            }
            unsafe {
                libc::close(fd);
            }
            return Err(io::Error::from_raw_os_error(errno));
        }
        if n == 0 {
            unsafe {
                libc::close(fd);
            }
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short write to cgroup.procs",
            ));
        }
        written += n as usize;
    }
    unsafe {
        libc::close(fd);
    }
    Ok(())
}

/// Convert a path to a `CString` suitable for [`write_self_pid_to`].
pub fn cstring_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains an interior NUL byte",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    #[test]
    fn sanitize_unit_names() {
        assert_eq!(sanitize_unit_name("sshd.service"), "sshd.service");
        assert_eq!(
            sanitize_unit_name("getty@ttyS0.service"),
            "getty@ttyS0.service"
        );
        assert_eq!(
            sanitize_unit_name("a/b c\td.service"),
            "a%2fb%20c%09d.service"
        );
        assert_eq!(sanitize_unit_name(""), "%");
        assert_eq!(sanitize_unit_name("."), "%2e");
        assert_eq!(sanitize_unit_name(".."), "%2e%2e");
        assert_eq!(sanitize_unit_name(r"a\x2fb"), "a%5cx2fb");
        assert_eq!(sanitize_unit_name("a%2fb"), "a%252fb");
        assert_eq!(sanitize_unit_name("é"), "%c3%a9");
        assert_eq!(
            sanitize_unit_name("unit:with:colons.service"),
            "unit:with:colons.service"
        );
    }

    #[test]
    fn parses_cgroup2_mount() {
        let mounts = "\
sysfs /sys sysfs rw,nosuid 0 0
cgroup2 /sys/fs/cgroup cgroup2 rw,nosuid,nodev,noexec 0 0
tmpfs /run tmpfs rw 0 0
";
        assert_eq!(
            find_cgroup2_mount_from(mounts),
            Some(PathBuf::from("/sys/fs/cgroup"))
        );
        assert_eq!(find_cgroup2_mount_from("proc /proc proc rw 0 0"), None);
        assert_eq!(
            find_cgroup2_mount_from("cgroup2 /custom/cg cgroup2 rw 0 0"),
            Some(PathBuf::from("/custom/cg"))
        );
    }

    #[test]
    fn parses_self_cgroup() {
        let content =
            "12:cpu,cpuacct:/user.slice\n0::/user.slice/user-1000.slice/session-1.scope\n";
        assert_eq!(
            current_cgroup_from(content).as_deref(),
            Some("/user.slice/user-1000.slice/session-1.scope")
        );
        assert_eq!(current_cgroup_from("0::/\n").as_deref(), Some("/"));
        assert_eq!(current_cgroup_from(""), None);
    }

    #[test]
    fn pids_checked_includes_nested_cgroups_and_reports_unreadable() {
        let root = std::env::temp_dir().join(format!(
            "runix-cgroup-pids-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let unit = root.join("work");
        let nested = unit.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(unit.join("cgroup.procs"), "10\n11\n").unwrap();
        fs::write(nested.join("cgroup.procs"), "12\n").unwrap();
        fs::write(unit.join("cgroup.events"), "populated 1\n").unwrap();
        let manager = CgroupManager { base: root.clone() };
        assert_eq!(manager.pids_checked("work").unwrap(), vec![10, 11, 12]);
        assert_eq!(manager.pids("work"), vec![10, 11, 12]);
        assert!(manager.has_processes("work").unwrap());
        assert_eq!(manager.pids_checked("missing").unwrap(), Vec::<i32>::new());
        assert!(!manager.has_processes("missing").unwrap());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unit_dir_and_files() {
        let manager = CgroupManager {
            base: PathBuf::from("/sys/fs/cgroup/runix"),
        };
        assert_eq!(
            manager.unit_dir("sshd.service"),
            PathBuf::from("/sys/fs/cgroup/runix/sshd.service")
        );
        assert_eq!(
            manager.procs_file("sshd.service"),
            PathBuf::from("/sys/fs/cgroup/runix/sshd.service/cgroup.procs")
        );
        assert_eq!(
            manager.kill_file("sshd.service"),
            PathBuf::from("/sys/fs/cgroup/runix/sshd.service/cgroup.kill")
        );
    }

    #[test]
    fn write_self_pid_to_regular_file() {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "runix-cgroup-procs-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        fs::write(&path, "").unwrap();
        let cpath = cstring_path(&path).unwrap();
        unsafe { write_self_pid_to(&cpath) }.unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, std::process::id().to_string());
        let _ = fs::remove_file(&path);

        let missing = cstring_path(Path::new("/nonexistent/runix-test/cgroup.procs")).unwrap();
        assert!(unsafe { write_self_pid_to(&missing) }.is_err());
    }

    #[test]
    fn enable_controllers_writes_subtree_control() {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("runix-cgroup-ctrl-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cgroup.controllers"), "cpu io memory pids\n").unwrap();
        let list = enable_controllers_in(&dir).unwrap();
        assert_eq!(list, vec!["cpu", "io", "memory", "pids"]);
        assert_eq!(
            fs::read_to_string(dir.join("cgroup.subtree_control")).unwrap(),
            "+cpu +io +memory +pids"
        );
        // Empty controllers list writes nothing.
        fs::write(dir.join("cgroup.controllers"), "\n").unwrap();
        let list = enable_controllers_in(&dir).unwrap();
        assert!(list.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_cgroup_events_populated() {
        assert_eq!(parse_populated("populated 1\nfrozen 0\n"), Some(true));
        assert_eq!(parse_populated("populated 0\nfrozen 0\n"), Some(false));
        assert_eq!(parse_populated("frozen 0\n"), None);
        assert_eq!(parse_populated("populated nope\n"), None);
    }

    #[test]
    fn detect_on_host_subreaper_when_delegated() {
        // On a system with a delegated user cgroup this must succeed; if the
        // environment forbids it, detect must return an error rather than
        // panic.
        match CgroupManager::detect(RunMode::Subreaper) {
            Ok(manager) => {
                let file_name = manager
                    .base()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                assert!(
                    file_name.starts_with("runix-"),
                    "expected per-instance runix-<pid> cgroup base, got {file_name}"
                );
                let _ = manager.remove_base();
            }
            Err(err) => {
                eprintln!("cgroup2 not available for subreaper: {err}");
            }
        }
    }
}
