//! Spawning and reaping of child processes.
//!
//! Every direct child (and, thanks to being PID 1 or a subreaper, every
//! orphaned descendant) is reaped here via `waitpid(-1, ..., WNOHANG)`.
//! Spawning applies the blocked-signal-mask reset and optional cgroup
//! placement in the child between `fork` and `exec`.

use runix_core::ChildExit;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::fd::OwnedFd;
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
    /// Capture stdout/stderr into pipes instead of inheriting the console.
    pub capture_output: bool,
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

/// Result of a non-blocking wait on a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitOutcome {
    Running,
    Exited(Option<ChildExit>),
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
        if req.capture_output {
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }

        let cgroup_cstring = match req.cgroup_procs {
            Some(path) => Some(cgroups::cstring_path(path)?),
            None => None,
        };
        let identity = req.identity.cloned();

        // SAFETY: pre_exec runs between fork and exec. The closure only calls
        // async-signal-safe operations: sigemptyset/pthread_sigmask, raw
        // open/write/close for cgroup.procs, and setgroups/setgid/setuid.
        unsafe {
            cmd.pre_exec(move || {
                signals::reset_mask_in_child();
                if let Some(ref cgroup_path) = cgroup_cstring {
                    cgroups::write_self_pid_to(cgroup_path)?;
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

    /// Block until `pid` exits (used for short-lived `ExecStartPre=`/`ExecStop=`
    /// commands). Returns the decoded exit status.
    pub fn wait(&mut self, pid: u32) -> io::Result<Option<ChildExit>> {
        loop {
            let mut status: libc::c_int = 0;
            let res = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, 0) };
            if res == pid as libc::pid_t {
                self.names.remove(&pid);
                return Ok(ChildExit::from_wait_status(status));
            }
            if res < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
        }
    }

    /// Non-blocking wait for one specific child (used by hook log capture).
    pub fn try_wait(&mut self, pid: u32) -> io::Result<WaitOutcome> {
        loop {
            let mut status: libc::c_int = 0;
            let res = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
            if res == pid as libc::pid_t {
                self.names.remove(&pid);
                return Ok(WaitOutcome::Exited(ChildExit::from_wait_status(status)));
            }
            if res == 0 {
                return Ok(WaitOutcome::Running);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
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
