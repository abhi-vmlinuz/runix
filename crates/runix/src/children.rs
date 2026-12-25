//! Spawning and reaping of child processes.
//!
//! Every direct child (and, thanks to being PID 1 or a subreaper, every
//! orphaned descendant) is reaped here via `waitpid(-1, ..., WNOHANG)`.
//! Spawning applies the blocked-signal-mask reset and optional cgroup
//! placement in the child between `fork` and `exec`.

use runix_core::ChildExit;
use runix_core::units::{StandardInput, StandardOutput};
use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::io;
use std::os::fd::OwnedFd;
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

        // SAFETY: pre_exec runs between fork and exec. The closure only calls
        // async-signal-safe operations: sigemptyset/pthread_sigmask, raw
        // open/write/close for cgroup.procs, setsid/open/ioctl/dup2/close for
        // tty streams, and setgroups/setgid/setuid.
        unsafe {
            cmd.pre_exec(move || {
                signals::reset_mask_in_child();
                // PID 1 starts with a permissive umask (0000); give services
                // the conventional 0022 so mkdir/tmpfiles do not create
                // world-writable directories (elogind refuses /run/user 0777).
                libc::umask(0o022);
                if let Some(ref cgroup_path) = cgroup_cstring {
                    cgroups::write_self_pid_to(cgroup_path)?;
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
                if let Some(ref identity) = identity {
                    crate::users::apply_in_child(identity)?;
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
            }
        }
        let deadline = Instant::now() + grace;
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
