//! Child spawning, sandbox construction, unit directories, and path conditions.

use super::{DirRoots, Runtime};
use crate::children::SpawnRequest;
use crate::log;
use crate::users::Identity;
use runix_core::RunMode;
use runix_core::units::{ExecCommand, Unit};
use std::collections::BTreeMap;
use std::io;
use std::os::fd::RawFd;
use std::path::Path;

/// Build a sandboxing plan for `unit`, automatically whitelisting its
/// managed `RuntimeDirectory=`/`StateDirectory=`/`CacheDirectory=`/`LogsDirectory=`.
pub(super) fn sandbox_for_unit(
    unit: &Unit,
    roots: &DirRoots,
    mode: RunMode,
) -> io::Result<Option<crate::children::SandboxSpec>> {
    let mut extra_rw_dirs = Vec::new();
    for (root, names) in [
        (&roots.runtime, &unit.service.runtime_directory),
        (&roots.state, &unit.service.state_directory),
        (&roots.cache, &unit.service.cache_directory),
        (&roots.logs, &unit.service.logs_directory),
    ] {
        for name in names {
            extra_rw_dirs.push(root.join(name));
        }
    }
    crate::children::SandboxSpec::from_service(&unit.service, &extra_rw_dirs, mode)
}

/// Spawn a child with captured stdout/stderr and register its log pipes.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_captured(
    name: &str,
    label: &str,
    cmd: &ExecCommand,
    unit: &Unit,
    procs_path: Option<&Path>,
    env: &BTreeMap<String, String>,
    identity: &Identity,
    sandbox: Option<&crate::children::SandboxSpec>,
    rt: &mut Runtime,
) -> io::Result<u32> {
    spawn_captured_with_fds(
        name,
        label,
        cmd,
        unit,
        procs_path,
        env,
        identity,
        &[],
        None,
        sandbox,
        rt,
    )
}

/// Spawn a child with captured stdout/stderr and optional socket-activation fds.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_captured_with_fds(
    name: &str,
    label: &str,
    cmd: &ExecCommand,
    unit: &Unit,
    procs_path: Option<&Path>,
    env: &BTreeMap<String, String>,
    identity: &Identity,
    listen_fds: &[RawFd],
    listen_fd_names: Option<&str>,
    sandbox: Option<&crate::children::SandboxSpec>,
    rt: &mut Runtime,
) -> io::Result<u32> {
    let req = SpawnRequest {
        argv: &cmd.argv,
        label,
        cgroup_procs: procs_path,
        standard_input: unit.service.standard_input,
        standard_output: unit.service.standard_output,
        standard_error: unit.service.standard_error,
        tty_path: unit.service.tty_path.as_deref().map(Path::new),
        env: Some(env),
        working_directory: unit.service.working_directory.as_deref().map(Path::new),
        identity: Some(identity),
        umask: unit.service.umask,
        listen_fds,
        listen_fd_names,
        sandbox,
    };
    let spawned = rt.children.spawn(&req)?;
    if let Some(stdout) = spawned.stdout
        && let Err(err) = rt.logs.register(&rt.epoll, name, stdout)
    {
        log::warn(format_args!(
            "{name}: cannot register stdout log pipe: {err}"
        ));
    }
    if let Some(stderr) = spawned.stderr
        && let Err(err) = rt.logs.register(&rt.epoll, name, stderr)
    {
        log::warn(format_args!(
            "{name}: cannot register stderr log pipe: {err}"
        ));
    }
    Ok(spawned.pid)
}

/// Evaluate `[Unit] ConditionPathExists=` entries using systemd semantics:
/// all non-triggering conditions must pass (AND), and if any `|` triggering
/// conditions exist, at least one of them must pass (OR). Returns a short
/// reason if the unit should be skipped, or `None` when it should start.
pub(super) fn failed_path_condition(unit: &Unit) -> Option<String> {
    if let Some(reason) = eval_path_conditions(
        "ConditionPathExists",
        &unit.unit.condition_path_exists,
        |p| p.exists(),
    ) {
        return Some(reason);
    }
    eval_path_conditions(
        "ConditionPathIsDirectory",
        &unit.unit.condition_path_is_directory,
        |p| p.is_dir(),
    )
}

fn eval_path_conditions(
    key: &str,
    conditions: &[runix_core::units::PathCondition],
    check: impl Fn(&Path) -> bool,
) -> Option<String> {
    let mut saw_trigger = false;
    let mut trigger_passed = false;
    let mut first_trigger_fail: Option<String> = None;

    for cond in conditions {
        let matched = check(Path::new(&cond.path));
        let passed = if cond.negated { !matched } else { matched };
        let desc = format!(
            "condition failed: {key}={}{}{}",
            if cond.trigger { "|" } else { "" },
            if cond.negated { "!" } else { "" },
            cond.path
        );
        if cond.trigger {
            saw_trigger = true;
            if passed {
                trigger_passed = true;
            } else if first_trigger_fail.is_none() {
                first_trigger_fail = Some(desc);
            }
        } else if !passed {
            return Some(desc);
        }
    }
    if saw_trigger && !trigger_passed {
        return first_trigger_fail;
    }
    None
}

/// Create `RuntimeDirectory=`, `StateDirectory=`, `CacheDirectory=`, and
/// `LogsDirectory=` entries under `roots`, chown before chmod, and export
/// their paths in `env` as systemd does.
pub(super) fn prepare_unit_directories(
    unit: &Unit,
    roots: &DirRoots,
    identity: &Identity,
    env: &mut BTreeMap<String, String>,
) -> io::Result<()> {
    let groups: &[(&[String], &Path, Option<u32>, &str)] = &[
        (
            &unit.service.runtime_directory,
            &roots.runtime,
            unit.service.runtime_directory_mode,
            "RUNTIME_DIRECTORY",
        ),
        (
            &unit.service.state_directory,
            &roots.state,
            unit.service.state_directory_mode,
            "STATE_DIRECTORY",
        ),
        (
            &unit.service.cache_directory,
            &roots.cache,
            unit.service.cache_directory_mode,
            "CACHE_DIRECTORY",
        ),
        (
            &unit.service.logs_directory,
            &roots.logs,
            unit.service.logs_directory_mode,
            "LOGS_DIRECTORY",
        ),
    ];
    for &(names, root, mode, env_key) in groups {
        if names.is_empty() {
            continue;
        }
        let target_mode = mode.unwrap_or(0o755);
        let mut created = Vec::with_capacity(names.len());
        for rel in names {
            if !is_safe_relative_dir(rel) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unsafe {env_key} entry '{rel}'"),
                ));
            }
            let path = root.join(rel);
            let parent_path = path.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("directory has no parent: {}", path.display()),
                )
            })?;
            let file_name = path.file_name().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("directory has no name: {}", path.display()),
                )
            })?;
            let parent = crate::safe_dir::parent(parent_path, 0o755)?;
            let dir = crate::safe_dir::child(&parent, Path::new(file_name), 0o700)?;
            if (identity.uid.is_some() || identity.gid.is_some())
                && unsafe {
                    libc::fchown(
                        std::os::fd::AsRawFd::as_raw_fd(&dir),
                        identity.uid.unwrap_or(u32::MAX),
                        identity.gid.unwrap_or(u32::MAX),
                    )
                } != 0
            {
                return Err(io::Error::last_os_error());
            }
            use std::os::unix::fs::PermissionsExt;
            dir.set_permissions(std::fs::Permissions::from_mode(target_mode))?;
            created.push(path.display().to_string());
        }
        env.insert(env_key.to_string(), created.join(":"));
    }
    Ok(())
}

fn is_safe_relative_dir(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('/') && crate::safe_dir::validate(Path::new(name)).is_ok()
}
