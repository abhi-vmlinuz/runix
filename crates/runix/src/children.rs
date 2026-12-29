//! Spawning and reaping of child processes.
//!
//! Every direct child (and, thanks to being PID 1 or a subreaper, every
//! orphaned descendant) is reaped here via `waitpid(-1, ..., WNOHANG)`.
//! Spawning applies the blocked-signal-mask reset and optional cgroup
//! placement in the child between `fork` and `exec`.

use runix_core::units::{
    ProtectHome, ProtectSystem, ServiceSection, StandardInput, StandardOutput,
};
use runix_core::{ChildExit, RunMode};
use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::io;
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::cgroups;
use crate::signals;
use crate::users::Identity;

/// Default `PATH` given to services when the unit does not override it.
pub const DEFAULT_SERVICE_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Everything needed to spawn one child.
pub struct SpawnRequest<'a> {
    /// Program and arguments (argv[0] is the program unless the unit uses
    /// the `@` prefix, which is already resolved by the parser).
    pub argv: &'a [String],
    /// Human readable label used in logs and for supervisor matching.
    pub label: &'a str,
    /// If set, the child writes its own pid to this `cgroup.procs` before
    /// exec (no race with early forks).
    pub cgroup_procs: Option<&'a Path>,
    /// Where standard input comes from (`StandardInput=`).
    pub standard_input: StandardInput,
    /// Where standard output goes (`StandardOutput=`).
    pub standard_output: StandardOutput,
    /// Where standard error goes (`StandardError=`).
    pub standard_error: StandardOutput,
    /// Terminal device used by tty streams (`TTYPath=`, default `/dev/console`).
    pub tty_path: Option<&'a Path>,
    /// Extra environment variables to apply on top of the inherited env.
    pub env: Option<&'a BTreeMap<String, String>>,
    /// Working directory (`WorkingDirectory=`).
    pub working_directory: Option<&'a Path>,
    /// Resolved `User=`/`Group=` credentials applied between fork and exec.
    pub identity: Option<&'a Identity>,
    /// File-creation mask (`UMask=`, default `0o022`).
    pub umask: Option<u32>,
    /// Pre-bound listening sockets passed as fds `3..3+N` (`LISTEN_FDS`/`LISTEN_PID`).
    pub listen_fds: &'a [RawFd],
    /// Colon-separated value for `LISTEN_FDNAMES` (when `listen_fds` is non-empty).
    pub listen_fd_names: Option<&'a str>,
    /// Optional sandboxing directives applied between fork and exec (`I-009`).
    pub sandbox: Option<&'a SandboxSpec>,
}

/// Pre-validated, allocation-free sandboxing plan prepared in the parent
/// before `fork` (I-009, D-069).
#[derive(Debug, Clone)]
pub struct SandboxSpec {
    /// Fail closed on `EPERM`/`EACCES` when `true` (PID 1 mode).
    pub strict_pid1: bool,
    pub no_new_privileges: bool,
    pub private_tmp: bool,
    pub protect_system: ProtectSystem,
    pub protect_home: ProtectHome,
    pub private_devices: bool,
    /// `(path, optional)` entries bind-mounted writable after `ProtectSystem=`.
    pub read_write_paths: Vec<(CString, bool)>,
    /// Capability numbers to drop via `PR_CAPBSET_DROP` before `setuid`.
    pub drop_caps: Vec<u32>,
}

impl SandboxSpec {
    /// Build a `SandboxSpec` from `service` if any sandboxing directive is set.
    /// Returns `None` when the unit requests no sandboxing.
    pub fn from_service(
        service: &ServiceSection,
        extra_rw_dirs: &[std::path::PathBuf],
        mode: RunMode,
    ) -> io::Result<Option<Self>> {
        let active = service.no_new_privileges
            || service.private_tmp
            || service.protect_system != ProtectSystem::Off
            || service.protect_home != ProtectHome::Off
            || service.private_devices
            || service.capability_bounding_set.is_some();
        if !active {
            return Ok(None);
        }
        let mut read_write_paths =
            Vec::with_capacity(service.read_write_paths.len() + extra_rw_dirs.len());
        for entry in &service.read_write_paths {
            let c = CString::new(entry.path.as_bytes()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ReadWritePaths entry contains a NUL byte",
                )
            })?;
            read_write_paths.push((c, entry.optional));
        }
        for dir in extra_rw_dirs {
            let c = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unit directory path contains a NUL byte",
                )
            })?;
            read_write_paths.push((c, true));
        }
        let drop_caps = match service.capability_bounding_set {
            Some(allowed) => {
                let last_cap = read_cap_last_cap().min(63);
                (0..=last_cap)
                    .filter(|bit| (allowed & (1u64 << bit)) == 0)
                    .collect()
            }
            None => Vec::new(),
        };
        Ok(Some(Self {
            strict_pid1: mode == RunMode::Pid1,
            no_new_privileges: service.no_new_privileges,
            private_tmp: service.private_tmp,
            protect_system: service.protect_system,
            protect_home: service.protect_home,
            private_devices: service.private_devices,
            read_write_paths,
            drop_caps,
        }))
    }
}

fn read_cap_last_cap() -> u32 {
    std::fs::read_to_string("/proc/sys/kernel/cap_last_cap")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(40)
}

/// Apply sandboxing in the freshly forked child (async-signal-safe, no allocations).
///
/// # Safety
/// Must only be called in `pre_exec` before `exec`.
unsafe fn apply_sandbox_in_child(spec: &SandboxSpec) -> io::Result<()> {
    let tolerate_eperm = !spec.strict_pid1 && unsafe { libc::geteuid() } != 0;
    let needs_mount_ns = spec.private_tmp
        || spec.protect_system != ProtectSystem::Off
        || spec.protect_home != ProtectHome::Off
        || spec.private_devices;
    if needs_mount_ns {
        let rc = unsafe { libc::unshare(libc::CLONE_NEWNS) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            let code = err.raw_os_error();
            if tolerate_eperm && matches!(code, Some(libc::EPERM) | Some(libc::EACCES)) {
                // Skip mount-namespace steps only for unprivileged subreaper callers.
            } else {
                return Err(err);
            }
        } else {
            // Isolate mount propagation before any bind or remount so host
            // mounts are never mutated.
            let root = c"/";
            if unsafe {
                libc::mount(
                    std::ptr::null(),
                    root.as_ptr(),
                    std::ptr::null(),
                    libc::MS_REC | libc::MS_PRIVATE,
                    std::ptr::null(),
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            match spec.protect_system {
                ProtectSystem::Off => {}
                ProtectSystem::Yes => {
                    bind_remount_ro(c"/usr")?;
                    bind_remount_ro(c"/boot")?;
                    bind_remount_ro(c"/efi")?;
                }
                ProtectSystem::Full => {
                    bind_remount_ro(c"/usr")?;
                    bind_remount_ro(c"/boot")?;
                    bind_remount_ro(c"/efi")?;
                    bind_remount_ro(c"/etc")?;
                }
                ProtectSystem::Strict => {
                    // Remount root in place with MS_BIND so child submounts
                    // (/proc, /sys, /dev, /run) stay visible and writable and
                    // the host superblock is never touched.
                    let rc = unsafe {
                        libc::mount(
                            std::ptr::null(),
                            root.as_ptr(),
                            std::ptr::null(),
                            libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY,
                            std::ptr::null(),
                        )
                    };
                    if rc != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            if spec.protect_system != ProtectSystem::Off {
                for (path, optional) in &spec.read_write_paths {
                    bind_remount_rw(path.as_c_str(), *optional)?;
                }
            }
            if spec.private_tmp {
                mount_private_tmpfs(c"/tmp", false)?;
                mount_private_tmpfs(c"/var/tmp", true)?;
            }
            protect_home_in_child(spec.protect_home)?;
            if spec.private_devices {
                private_devices_in_child()?;
            }
        }
    }

    for &cap in &spec.drop_caps {
        let rc = unsafe { libc::prctl(libc::PR_CAPBSET_DROP, cap as libc::c_ulong, 0, 0, 0) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINVAL) => continue,
                Some(libc::EPERM) if tolerate_eperm => break,
                _ => return Err(err),
            }
        }
    }

    if spec.no_new_privileges && unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn protect_home_in_child(mode: ProtectHome) -> io::Result<()> {
    const HOME_DIRS: &[&std::ffi::CStr] = &[c"/home", c"/root", c"/run/user"];
    match mode {
        ProtectHome::Off => Ok(()),
        ProtectHome::ReadOnly => {
            for path in HOME_DIRS {
                bind_remount_ro(path)?;
            }
            Ok(())
        }
        ProtectHome::Yes => {
            for path in HOME_DIRS {
                mount_empty_tmpfs(
                    path,
                    c"mode=0000",
                    libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
                    true,
                    true,
                )?;
            }
            Ok(())
        }
        ProtectHome::Tmpfs => {
            for path in HOME_DIRS {
                mount_empty_tmpfs(
                    path,
                    c"mode=0755",
                    libc::MS_NOSUID | libc::MS_NODEV,
                    false,
                    true,
                )?;
            }
            Ok(())
        }
    }
}

fn mount_empty_tmpfs(
    path: &std::ffi::CStr,
    opts: &std::ffi::CStr,
    flags: libc::c_ulong,
    read_only: bool,
    optional: bool,
) -> io::Result<()> {
    let rc = unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            path.as_ptr(),
            c"tmpfs".as_ptr(),
            flags,
            opts.as_ptr().cast(),
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if optional && err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err);
    }
    if read_only
        && unsafe {
            libc::mount(
                std::ptr::null(),
                path.as_ptr(),
                std::ptr::null(),
                libc::MS_REMOUNT | flags | libc::MS_RDONLY,
                std::ptr::null(),
            )
        } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Replace `/dev` with a minimal private `tmpfs` containing only standard
/// pseudo-devices (`null`, `zero`, `full`, `random`, `urandom`, `tty`),
/// `/dev/fd` and stdio symlinks, and `/dev/shm` + `/dev/pts` when present.
///
/// Opens `O_PATH` handles before mounting over `/dev`, then bind-mounts from
/// `/proc/self/fd/<fd>` so no staging directory or `CAP_MKNOD` is needed.
fn private_devices_in_child() -> io::Result<()> {
    const NODES: &[(&std::ffi::CStr, &std::ffi::CStr)] = &[
        (c"/dev/null", c"/dev/null"),
        (c"/dev/zero", c"/dev/zero"),
        (c"/dev/full", c"/dev/full"),
        (c"/dev/random", c"/dev/random"),
        (c"/dev/urandom", c"/dev/urandom"),
        (c"/dev/tty", c"/dev/tty"),
    ];
    let mut fds: [libc::c_int; NODES.len()] = [-1; NODES.len()];
    for (i, (src, _)) in NODES.iter().enumerate() {
        let fd = unsafe { libc::open(src.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd >= 0 {
            fds[i] = fd;
        }
    }
    let result = (|| -> io::Result<()> {
        if unsafe {
            libc::mount(
                c"tmpfs".as_ptr(),
                c"/dev".as_ptr(),
                c"tmpfs".as_ptr(),
                libc::MS_NOSUID | libc::MS_NOEXEC,
                c"mode=0755,size=64k".as_ptr().cast(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut proc_buf = [0u8; 32];
        for (i, (_, dst)) in NODES.iter().enumerate() {
            if fds[i] < 0 {
                continue;
            }
            let target = unsafe { libc::open(dst.as_ptr(), libc::O_CREAT | libc::O_WRONLY, 0o666) };
            if target >= 0 {
                unsafe { libc::close(target) };
            }
            let src_len = fmt_proc_fd(&mut proc_buf, fds[i]);
            if src_len == 0 {
                continue;
            }
            if unsafe {
                libc::mount(
                    proc_buf.as_ptr().cast(),
                    dst.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND,
                    std::ptr::null(),
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        unsafe {
            let _ = libc::symlink(c"/proc/self/fd".as_ptr(), c"/dev/fd".as_ptr());
            let _ = libc::symlink(c"/proc/self/fd/0".as_ptr(), c"/dev/stdin".as_ptr());
            let _ = libc::symlink(c"/proc/self/fd/1".as_ptr(), c"/dev/stdout".as_ptr());
            let _ = libc::symlink(c"/proc/self/fd/2".as_ptr(), c"/dev/stderr".as_ptr());
            let _ = libc::mkdir(c"/dev/shm".as_ptr(), 0o1777);
            let _ = libc::mount(
                c"tmpfs".as_ptr(),
                c"/dev/shm".as_ptr(),
                c"tmpfs".as_ptr(),
                libc::MS_NOSUID | libc::MS_NODEV,
                c"mode=1777".as_ptr().cast(),
            );
            let _ = libc::mkdir(c"/dev/pts".as_ptr(), 0o755);
            let _ = libc::mount(
                c"devpts".as_ptr(),
                c"/dev/pts".as_ptr(),
                c"devpts".as_ptr(),
                libc::MS_NOSUID | libc::MS_NOEXEC,
                c"mode=0620,ptmxmode=0666".as_ptr().cast(),
            );
            let _ = libc::symlink(c"pts/ptmx".as_ptr(), c"/dev/ptmx".as_ptr());
        }
        Ok(())
    })();
    for fd in fds {
        if fd >= 0 {
            unsafe { libc::close(fd) };
        }
    }
    result
}

/// Format `/proc/self/fd/<fd>\0` into a stack buffer with zero heap allocation.
fn fmt_proc_fd(buf: &mut [u8; 32], fd: libc::c_int) -> usize {
    const PREFIX: &[u8] = b"/proc/self/fd/";
    if fd < 0 {
        return 0;
    }
    buf[..PREFIX.len()].copy_from_slice(PREFIX);
    let mut digits = [0u8; 10];
    let mut n = fd as u32;
    let mut d = 0usize;
    if n == 0 {
        digits[0] = b'0';
        d = 1;
    } else {
        while n > 0 {
            digits[d] = b'0' + (n % 10) as u8;
            n /= 10;
            d += 1;
        }
    }
    let mut pos = PREFIX.len();
    for i in (0..d).rev() {
        buf[pos] = digits[i];
        pos += 1;
    }
    buf[pos] = 0;
    pos + 1
}

fn bind_remount_ro(path: &std::ffi::CStr) -> io::Result<()> {
    let rc = unsafe {
        libc::mount(
            path.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err);
    }
    if unsafe {
        libc::mount(
            std::ptr::null(),
            path.as_ptr(),
            std::ptr::null(),
            libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn bind_remount_rw(path: &std::ffi::CStr, optional: bool) -> io::Result<()> {
    let rc = unsafe {
        libc::mount(
            path.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if optional && err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err);
    }
    if unsafe {
        libc::mount(
            std::ptr::null(),
            path.as_ptr(),
            std::ptr::null(),
            libc::MS_REMOUNT | libc::MS_BIND,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn mount_private_tmpfs(path: &std::ffi::CStr, optional: bool) -> io::Result<()> {
    let rc = unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            path.as_ptr(),
            c"tmpfs".as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV,
            c"mode=1777".as_ptr().cast(),
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if optional && err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

/// Result of a successful spawn.
pub struct SpawnedChild {
    pub pid: u32,
    pub stdout: Option<OwnedFd>,
    pub stderr: Option<OwnedFd>,
}

/// Result of reaping one child process.
pub struct ReapedChild {
    pub pid: u32,
    pub label: String,
    pub exit: Option<ChildExit>,
}

impl ReapedChild {
    pub fn describe(&self) -> String {
        match self.exit {
            Some(exit) => format!("child {} ({}) {}", self.pid, self.label, exit.describe()),
            None => format!("child {} ({}) stopped/continued", self.pid, self.label),
        }
    }
}

/// Tracks currently running children by pid with a human readable label.
pub struct ChildTable {
    names: HashMap<u32, String>,
}

impl Default for ChildTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ChildTable {
    pub fn new() -> Self {
        Self {
            names: HashMap::new(),
        }
    }

    /// Update (or record) the label for a live PID, e.g. when a `Type=notify`
    /// daemon reports a new `MAINPID=` or a `Type=forking` daemon writes its
    /// `PIDFile=`.
    pub fn relabel(&mut self, pid: u32, label: &str) {
        self.names.insert(pid, label.to_string());
    }

    /// Spawn a child according to `req`.
    pub fn spawn(&mut self, req: &SpawnRequest<'_>) -> io::Result<SpawnedChild> {
        let program = req
            .argv
            .first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
        let mut cmd = Command::new(program);
        cmd.args(&req.argv[1..]);

        // Start from a clean environment (like systemd): only a default PATH
        // plus the unit's configured Environment=/EnvironmentFile= entries.
        cmd.env_clear();
        cmd.env("PATH", DEFAULT_SERVICE_PATH);
        if let Some(env) = req.env {
            cmd.envs(env.iter());
        }
        if !req.listen_fds.is_empty() {
            // LISTEN_PID is patched in-place in pre_exec with the child's real
            // PID (zero allocation, async-signal-safe). Ten zero bytes hold any
            // u32 decimal PID.
            cmd.env("LISTEN_PID", "0000000000");
            cmd.env("LISTEN_FDS", req.listen_fds.len().to_string());
            if let Some(names) = req.listen_fd_names
                && !names.is_empty()
            {
                cmd.env("LISTEN_FDNAMES", names);
            }
        }
        if let Some(dir) = req.working_directory {
            cmd.current_dir(dir);
        }
        cmd.stdin(match req.standard_input {
            StandardInput::Null | StandardInput::Tty => Stdio::null(),
            StandardInput::Inherit => Stdio::inherit(),
        });
        cmd.stdout(match req.standard_output {
            StandardOutput::Capture => Stdio::piped(),
            StandardOutput::Null | StandardOutput::Tty => Stdio::null(),
            StandardOutput::Inherit => Stdio::inherit(),
        });
        cmd.stderr(match req.standard_error {
            StandardOutput::Capture => Stdio::piped(),
            StandardOutput::Null | StandardOutput::Tty => Stdio::null(),
            StandardOutput::Inherit => Stdio::inherit(),
        });

        let want_tty_stdin = req.standard_input == StandardInput::Tty;
        let want_tty_stdout = req.standard_output == StandardOutput::Tty;
        let want_tty_stderr = req.standard_error == StandardOutput::Tty;
        let tty_path = if want_tty_stdin || want_tty_stdout || want_tty_stderr {
            let path = req.tty_path.unwrap_or_else(|| Path::new("/dev/console"));
            Some(CString::new(path.as_os_str().as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "TTYPath contains a NUL byte")
            })?)
        } else {
            None
        };

        let cgroup_cstring = match req.cgroup_procs {
            Some(path) => Some(cgroups::cstring_path(path)?),
            None => None,
        };
        let identity = req.identity.cloned();
        let set_groups = match &identity {
            Some(identity) => crate::users::needs_setgroups(identity)?,
            None => false,
        };
        let sandbox = req.sandbox.cloned();
        let umask = req.umask.unwrap_or(0o022);
        let mut listen_fds: Vec<RawFd> = req.listen_fds.to_vec();

        // When socket activation fds are passed, build argv/envp in the parent
        // so pre_exec can patch LISTEN_PID=<child pid> in-place (zero
        // allocation, async-signal-safe) and execve directly while letting
        // std::process::Command manage fork, stdio pipes and errno reporting.
        let mut sock_exec = if !listen_fds.is_empty() {
            let prog_c = CString::new(program.as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "program contains a NUL byte")
            })?;
            let mut argv_c: Vec<CString> = Vec::with_capacity(req.argv.len());
            for arg in req.argv {
                argv_c.push(CString::new(arg.as_bytes()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "argv contains a NUL byte")
                })?);
            }
            let mut env_map: BTreeMap<String, String> = BTreeMap::new();
            env_map.insert("PATH".to_string(), DEFAULT_SERVICE_PATH.to_string());
            if let Some(env) = req.env {
                for (k, v) in env {
                    env_map.insert(k.clone(), v.clone());
                }
            }
            env_map.insert("LISTEN_FDS".to_string(), listen_fds.len().to_string());
            if let Some(names) = req.listen_fd_names
                && !names.is_empty()
            {
                env_map.insert("LISTEN_FDNAMES".to_string(), names.to_string());
            }
            // Placeholder patched with the real child PID in pre_exec.
            env_map.insert("LISTEN_PID".to_string(), "0000000000".to_string());
            let mut env_c: Vec<CString> = Vec::with_capacity(env_map.len());
            let mut listen_pid_idx = None;
            for (k, v) in env_map {
                if k == "LISTEN_PID" {
                    listen_pid_idx = Some(env_c.len());
                }
                env_c.push(CString::new(format!("{k}={v}")).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "env contains a NUL byte")
                })?);
            }
            // Convert CStrings to mutable byte Vecs with trailing NUL so
            // pre_exec can overwrite the digits after "LISTEN_PID=" cleanly.
            let env_bytes: Vec<Vec<u8>> =
                env_c.into_iter().map(|c| c.into_bytes_with_nul()).collect();
            // Build every pointer array before fork; pre_exec must not allocate.
            // Store pointer addresses as usize so the closure remains Send;
            // on Linux they have the same representation as pointers.
            let mut argv_ptrs: Vec<usize> =
                argv_c.iter().map(|arg| arg.as_ptr() as usize).collect();
            argv_ptrs.push(0);
            let mut env_ptrs: Vec<usize> = env_bytes
                .iter()
                .map(|entry| entry.as_ptr() as usize)
                .collect();
            env_ptrs.push(0);
            Some((
                prog_c,
                argv_c,
                argv_ptrs,
                env_bytes,
                env_ptrs,
                listen_pid_idx,
            ))
        } else {
            None
        };

        // SAFETY: pre_exec runs between fork and exec. The closure only calls
        // async-signal-safe operations: sigemptyset/pthread_sigmask, raw
        // open/write/close for cgroup.procs, setsid/open/ioctl/dup2/close for
        // tty streams, fcntl/dup2 + in-place LISTEN_PID patch + execve for
        // socket activation, and setgroups/setgid/setuid.
        unsafe {
            cmd.pre_exec(move || {
                signals::reset_mask_in_child();
                // PID 1 starts with a permissive umask (0000); give services
                // the conventional 0022 (or unit UMask=) so mkdir/tmpfiles do
                // not create world-writable directories (elogind refuses /run/user 0777).
                libc::umask(umask);
                if let Some(ref cgroup_path) = cgroup_cstring {
                    cgroups::write_self_pid_to(cgroup_path)?;
                }
                if !listen_fds.is_empty() {
                    install_listen_fds(&mut listen_fds)?;
                }
                if let Some(ref tty_path) = tty_path {
                    // A fresh session lets the child acquire the tty as its
                    // controlling terminal (like systemd's StandardInput=tty).
                    let _ = libc::setsid();
                    let fd = libc::open(tty_path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
                    if fd < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    // Best effort: make the tty this session's controlling
                    // terminal so job control and /dev/tty work for agetty
                    // and the login shell.
                    let _ = libc::ioctl(fd, libc::TIOCSCTTY, 0);
                    let targets = [
                        (want_tty_stdin, libc::STDIN_FILENO),
                        (want_tty_stdout, libc::STDOUT_FILENO),
                        (want_tty_stderr, libc::STDERR_FILENO),
                    ];
                    for (wanted, target) in targets {
                        if wanted && libc::dup2(fd, target) < 0 {
                            let err = io::Error::last_os_error();
                            libc::close(fd);
                            return Err(err);
                        }
                    }
                    if fd > libc::STDERR_FILENO {
                        libc::close(fd);
                    }
                }
                // Put each service in its own process group so the no-cgroup
                // fallback can also reach descendants. For tty units setsid()
                // already made this process a group leader.
                let _ = libc::setpgid(0, 0);
                if let Some(ref sandbox) = sandbox {
                    apply_sandbox_in_child(sandbox)?;
                }
                if let Some(ref identity) = identity {
                    crate::users::apply_in_child(identity, set_groups)?;
                }
                if let Some((
                    ref prog_c,
                    ref _argv_keep,
                    ref argv_ptrs,
                    ref mut env_bytes,
                    ref env_ptrs,
                    listen_pid_idx,
                )) = sock_exec
                {
                    let mut pid_buf = [0u8; 10];
                    let pid_len = format_u32_ascii(libc::getpid() as u32, &mut pid_buf);
                    if let Some(index) = listen_pid_idx {
                        let entry = &mut env_bytes[index];
                        let offset = b"LISTEN_PID=".len();
                        for (j, &b) in pid_buf.iter().enumerate().take(pid_len) {
                            entry[offset + j] = b;
                        }
                        entry[offset + pid_len] = 0;
                    }
                    libc::execve(
                        prog_c.as_ptr(),
                        argv_ptrs.as_ptr().cast(),
                        env_ptrs.as_ptr().cast(),
                    );
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdout = child.stdout.take().map(OwnedFd::from);
        let stderr = child.stderr.take().map(OwnedFd::from);
        self.names.insert(pid, req.label.to_string());
        Ok(SpawnedChild {
            pid,
            stdout,
            stderr,
        })
    }

    /// Reap every child that has exited, without logging.
    ///
    /// `waitpid(-1, ..., WNOHANG)` also reaps adopted orphans (PID 1 or
    /// subreaper) that were never spawned directly by us.
    pub fn reap_all(&mut self) -> Vec<ReapedChild> {
        let mut reaped = Vec::new();
        loop {
            unsafe {
                let mut status: libc::c_int = 0;
                let pid = libc::waitpid(-1, &mut status, libc::WNOHANG);
                if pid > 0 {
                    let pid = pid as u32;
                    let label = self
                        .names
                        .remove(&pid)
                        .unwrap_or_else(|| "adopted".to_string());
                    reaped.push(ReapedChild {
                        pid,
                        label,
                        exit: ChildExit::from_wait_status(status),
                    });
                } else if pid == 0 {
                    break;
                } else {
                    let err = io::Error::last_os_error();
                    match err.raw_os_error() {
                        Some(libc::EINTR) => continue,
                        Some(libc::ECHILD) => break,
                        _ => break,
                    }
                }
            }
        }
        reaped
    }

    /// Ask all tracked children to stop, wait up to `grace`, then SIGKILL and
    /// reap the rest. Returns everything that was reaped while waiting.
    pub fn terminate_all(&mut self, grace: Duration) -> Vec<ReapedChild> {
        let mut reaped = Vec::new();
        if self.names.is_empty() {
            reaped.extend(self.reap_all());
            return reaped;
        }
        for pid in self.names.keys() {
            unsafe {
                libc::kill(*pid as libc::pid_t, libc::SIGTERM);
                libc::kill(-(*pid as libc::pid_t), libc::SIGTERM);
            }
        }
        let deadline = Instant::now()
            .checked_add(grace)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
        while !self.names.is_empty() && Instant::now() < deadline {
            reaped.extend(self.reap_all());
            if self.names.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !self.names.is_empty() {
            for pid in self.names.keys() {
                unsafe {
                    libc::kill(*pid as libc::pid_t, libc::SIGKILL);
                    libc::kill(-(*pid as libc::pid_t), libc::SIGKILL);
                }
            }
            let kill_deadline = Instant::now() + Duration::from_secs(1);
            while !self.names.is_empty() && Instant::now() < kill_deadline {
                reaped.extend(self.reap_all());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        reaped
    }
}

const SD_LISTEN_FDS_START: RawFd = 3;

/// Place listening socket descriptors on `3..3+N` with `FD_CLOEXEC` cleared.
///
/// Any source descriptor that collides with the target range is first duplicated
/// above `3+N` so the second pass never clobbers another socket.
///
/// # Safety
/// Must only be called in a post-`fork` child before `exec`.
unsafe fn install_listen_fds(fds: &mut [RawFd]) -> io::Result<()> {
    let end = SD_LISTEN_FDS_START + fds.len() as RawFd;
    unsafe {
        for fd in fds.iter_mut() {
            if *fd >= SD_LISTEN_FDS_START && *fd < end {
                let moved = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, end);
                if moved < 0 {
                    return Err(io::Error::last_os_error());
                }
                *fd = moved;
            }
        }
        for (i, &src) in fds.iter().enumerate() {
            let target = SD_LISTEN_FDS_START + i as RawFd;
            if src != target && libc::dup2(src, target) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Format `val` as decimal ASCII bytes into `out`, returning the length.
fn format_u32_ascii(mut val: u32, out: &mut [u8; 10]) -> usize {
    if val == 0 {
        out[0] = b'0';
        return 1;
    }
    let mut rev = [0u8; 10];
    let mut len = 0usize;
    while val > 0 {
        rev[len] = b'0' + (val % 10) as u8;
        val /= 10;
        len += 1;
    }
    for i in 0..len {
        out[i] = rev[len - 1 - i];
    }
    len
}
