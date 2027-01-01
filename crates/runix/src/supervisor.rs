//! Service supervision on top of `runix-core`'s unit parser and dependency
//! graph.
//!
//! Responsibilities:
//! * load units from `--unit-dir` (or from the enabled directory) and build a
//!   supervisor in graph order,
//! * dependency-aware activation: a unit starts only after its `After=`
//!   predecessors have finished activating (or failed, unless `Requires=`),
//! * place each service in its own cgroup (`/sys/fs/cgroup/runix/<unit>` in
//!   PID 1 mode, delegated cgroup in subreaper mode),
//! * spawn `ExecStartPre=`/`ExecStart=`/`ExecStop=` without blocking the event
//!   loop; hook stdout/stderr is captured through the unit log prefix,
//! * enforce `TimeoutStartSec=` and `TimeoutStopSec=`,
//! * capture stdout/stderr into non-blocking pipes drained by the event loop,
//! * track exit status, apply `Restart=` policy with exponential backoff and a
//!   sliding-window start limit,
//! * stop services in reverse order: `ExecStop=`, SIGTERM to all cgroup pids,
//!   grace period, then `cgroup.kill`,
//! * serve runtime control commands (`status`, `start`, `stop`, `restart`,
//!   `enable`, `disable`) coming from `runixctl`.

use runix_core::ChildExit;
use runix_core::ServiceState;
use runix_core::cli::Config;
use runix_core::paths;
use runix_core::protocol::{Request, Response};
use runix_core::state::{
    DEFAULT_TIMEOUT_START, STABLE_UPTIME, START_LIMIT_BURST, START_LIMIT_INTERVAL, StartLimiter,
    restart_delay,
};
use runix_core::units::{
    ExecCommand, GraphError, RequirementKind, ServiceType, Unit, UnitGraph, UnitLoader,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cgroups::CgroupManager;
use crate::children::{ChildTable, SpawnRequest};
use crate::log;
use crate::logs::LogRegistry;
use crate::notify::NotifyRegistry;
use crate::sockets::SocketRegistry;
use crate::users::{self, Identity};
use runix_core::RunMode;
use std::os::fd::RawFd;

/// Base directories for `RuntimeDirectory=`, `StateDirectory=`,
/// `CacheDirectory=`, and `LogsDirectory=`.
#[derive(Debug, Clone)]
pub struct DirRoots {
    pub runtime: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
}

impl DirRoots {
    pub fn for_mode(mode: RunMode) -> Self {
        match mode {
            RunMode::Pid1 => Self {
                runtime: PathBuf::from("/run"),
                state: PathBuf::from("/var/lib"),
                cache: PathBuf::from("/var/cache"),
                logs: PathBuf::from("/var/log"),
            },
            RunMode::Subreaper => {
                let base = std::env::temp_dir().join(format!("runix-dirs-{}", std::process::id()));
                Self {
                    runtime: base.join("run"),
                    state: base.join("lib"),
                    cache: base.join("cache"),
                    logs: base.join("log"),
                }
            }
        }
    }
}

/// Runtime resources owned by the event loop.
pub struct Runtime {
    pub children: ChildTable,
    pub logs: LogRegistry,
    pub epoll: OwnedFd,
    pub notify: NotifyRegistry,
    pub sockets: SocketRegistry,
    pub stop_grace: Duration,
}

const PIDFILE_RETRY_INTERVAL: Duration = Duration::from_millis(10);
const PIDFILE_MAX_ATTEMPTS: u32 = 20;

struct PidFileWait {
    path: String,
    attempts_left: u32,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopPhase {
    /// Waiting for the current `ExecStop=` hook to exit.
    ExecStop { deadline: Instant },
    /// SIGTERM was sent; waiting until `deadline` before killing.
    Terminate { deadline: Instant },
    /// `cgroup.kill`/SIGKILL was sent; waiting until `deadline` for reaping.
    Kill { deadline: Instant },
    /// Waiting for the current `ExecStopPost=` hook to exit.
    ExecStopPost { deadline: Instant },
}

struct StagedUnitReload {
    primary: Unit,
    deps: Vec<Unit>,
}

/// Runtime state of one supervised unit.
pub struct Service {
    pub unit: Unit,
    pub state: ServiceState,
    pub pid: Option<u32>,
    /// Process group of the main service process (used when cgroups are unavailable).
    process_group: Option<u32>,
    pub cgroup_dir: Option<PathBuf>,
    /// Exit status of the last tracked main process, reported by status.
    last_exit: Option<ChildExit>,
    /// When `last_exit` was observed (for "failed ... ago" in status).
    last_exit_at: Option<Instant>,
    /// Remaining `ExecStart=` lines of a `Type=oneshot` unit.
    pending_exec: VecDeque<ExecCommand>,
    // Startup progress
    pre_index: usize,
    pre_pid: Option<u32>,
    start_deadline: Option<Instant>,
    env: BTreeMap<String, String>,
    identity: Identity,
    // Stop progress
    stop_exec_index: usize,
    stop_exec_pid: Option<u32>,
    stop_post_index: usize,
    stop_post_pid: Option<u32>,
    stop_phase: Option<StopPhase>,
    restart_after_stop: bool,
    pending_reload: Option<StagedUnitReload>,
    pidfile_wait: Option<PidFileWait>,
    // Reload progress (ExecReload=)
    reload_index: usize,
    reload_pid: Option<u32>,
    // Policy
    start_limiter: StartLimiter,
    consecutive_restarts: u32,
    restart_deadline: Option<Instant>,
    started_at: Option<Instant>,
    /// When the current (or most recent) activation attempt began.
    activation_started_at: Option<Instant>,
    /// How long the most recent completed activation took.
    activation_duration: Option<Duration>,
    stop_requested: bool,
    started_once: bool,
    /// True after a `ConditionPathExists=` check skipped starting this unit
    /// (prevents `Wants=` auto-queuing from retrying in an infinite loop).
    condition_skipped: bool,
    /// Human-readable reason for the unit's current or most recent state
    /// transition (served by `runixctl why`).
    last_reason: Option<String>,
    // Timer unit scheduling state (I-003).
    timer_next_trigger: Option<Instant>,
    timer_boot_fired: bool,
    timer_startup_fired: bool,
    timer_last_trigger: Option<Instant>,
}

impl Service {
    fn new(unit: Unit) -> Self {
        let burst = unit.unit.start_limit_burst.unwrap_or(START_LIMIT_BURST);
        let interval = unit
            .unit
            .start_limit_interval
            .unwrap_or(START_LIMIT_INTERVAL);
        Self {
            unit,
            state: ServiceState::Stopped,
            pid: None,
            process_group: None,
            cgroup_dir: None,
            last_exit: None,
            last_exit_at: None,
            pending_exec: VecDeque::new(),
            pre_index: 0,
            pre_pid: None,
            start_deadline: None,
            env: BTreeMap::new(),
            identity: Identity::default(),
            stop_exec_index: 0,
            stop_exec_pid: None,
            stop_post_index: 0,
            stop_post_pid: None,
            stop_phase: None,
            restart_after_stop: false,
            pending_reload: None,
            pidfile_wait: None,
            reload_index: 0,
            reload_pid: None,
            start_limiter: StartLimiter::new(burst, interval),
            consecutive_restarts: 0,
            restart_deadline: None,
            started_at: None,
            activation_started_at: None,
            activation_duration: None,
            stop_requested: false,
            started_once: false,
            condition_skipped: false,
            last_reason: None,
            timer_next_trigger: None,
            timer_boot_fired: false,
            timer_startup_fired: false,
            timer_last_trigger: None,
        }
    }

    fn start_timeout(&self) -> Option<Duration> {
        match self.unit.service.timeout_start {
            // In systemd, TimeoutStartSec=0 or infinity disables the timeout.
            Some(d) if d.is_zero() => None,
            Some(d) => Some(d),
            None => Some(DEFAULT_TIMEOUT_START),
        }
    }

    fn stop_timeout(&self, default_grace: Duration) -> Duration {
        match self.unit.service.timeout_stop {
            // In systemd, TimeoutStopSec=0 or infinity disables the timeout;
            // fall back to default_grace so shutdown can never stall forever.
            Some(d) if d.is_zero() => default_grace,
            Some(d) => d,
            None => default_grace,
        }
    }
}

/// System power action requested through the control socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestedAction {
    PowerOff,
    Reboot,
}

/// The supervisor owns one `Service` per loaded unit.
pub struct Supervisor {
    services: BTreeMap<String, Service>,
    order: Vec<String>,
    /// For each unit, the units that must activate before it (`After=`/`Before=`
    /// edges from the DAG).
    predecessors: BTreeMap<String, Vec<String>>,
    /// Units queued to start, awaiting dependencies.
    pending_starts: BTreeSet<String>,
    /// Power action requested via `runixctl`, consumed by the event loop.
    requested_action: Option<RequestedAction>,
    /// When this supervisor instance started (for summary uptime).
    started_at: Instant,
    cgroups: Option<CgroupManager>,
    loader: UnitLoader,
    enabled_dir: PathBuf,
    dir_roots: DirRoots,
    mode: RunMode,
    dbus_service_dirs: Vec<PathBuf>,
    shutting_down: bool,
}

impl Supervisor {
    /// Build the supervisor from parsed units and compute the start order.
    ///
    /// Returns an error string if the ordering graph has a cycle.
    #[cfg(test)]
    pub fn new(
        units: Vec<Unit>,
        cgroups: Option<CgroupManager>,
        loader: UnitLoader,
        enabled_dir: PathBuf,
    ) -> Result<Self, String> {
        Self::new_with_mode(units, cgroups, loader, enabled_dir, RunMode::Subreaper)
    }

    /// Build the supervisor configured for `mode` (PID 1 or subreaper).
    pub fn new_with_mode(
        mut units: Vec<Unit>,
        cgroups: Option<CgroupManager>,
        loader: UnitLoader,
        enabled_dir: PathBuf,
        mode: RunMode,
    ) -> Result<Self, String> {
        for unit in &units {
            log_unit_warnings(&unit.name, &unit.warnings);
        }
        apply_implicit_dbus_ordering(&mut units);
        let graph = UnitGraph::from_units(units.clone());
        let order = match graph.start_order() {
            Ok(order) => order,
            Err(GraphError::Cycle { path }) => {
                return Err(format!("dependency cycle: {}", path.join(" -> ")));
            }
        };
        let mut predecessors: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (before, after) in graph.ordering_edges() {
            predecessors
                .entry(after.clone())
                .or_default()
                .push(before.clone());
        }
        for (unit, dep, kind) in graph.missing_requirements() {
            let verb = match kind {
                RequirementKind::Requires => "requires",
                RequirementKind::Wants => "wants",
            };
            log::warn(format_args!("{unit} {verb} missing unit {dep}"));
        }
        let services = units
            .into_iter()
            .map(|unit| (unit.name.clone(), Service::new(unit)))
            .collect();
        Ok(Self {
            services,
            order,
            predecessors,
            pending_starts: BTreeSet::new(),
            requested_action: None,
            started_at: Instant::now(),
            cgroups,
            loader,
            enabled_dir,
            dir_roots: DirRoots::for_mode(mode),
            mode,
            dbus_service_dirs: vec![PathBuf::from("/usr/share/dbus-1/system-services")],
            shutting_down: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self, name: &str) -> bool {
        self.services.contains_key(name)
    }

    /// Override the root paths used for `RuntimeDirectory=` / `StateDirectory=` /
    /// `CacheDirectory=` / `LogsDirectory=` (primarily for tests).
    #[allow(dead_code)]
    pub fn set_dir_roots(&mut self, roots: DirRoots) {
        self.dir_roots = roots;
    }

    /// Load a unit from the unit directories into the running supervisor if it
    /// is not already loaded, recomputing the ordering graph. Required and
    /// wanted dependencies that exist on disk are loaded too.
    fn ensure_unit_loaded(&mut self, name: &str) -> Result<(), String> {
        let mut visiting = BTreeSet::new();
        self.ensure_unit_loaded_inner(name, &mut visiting)
    }

    fn ensure_unit_loaded_inner(
        &mut self,
        name: &str,
        visiting: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        if !runix_core::units::valid_unit_name(name) {
            return Err(format!("invalid unit name: {name}"));
        }
        if self.services.contains_key(name) || !visiting.insert(name.to_string()) {
            return Ok(());
        }
        let unit = self.loader.load(name).map_err(|err| err.to_string())?;
        let deps: Vec<String> = unit
            .unit
            .requires
            .iter()
            .chain(unit.unit.wants.iter())
            .cloned()
            .collect();
        self.add_loaded_unit(unit)?;
        for dep in deps {
            if !self.services.contains_key(&dep) && self.loader.find_unit_file(&dep).is_some() {
                self.ensure_unit_loaded_inner(&dep, visiting)?;
            }
        }
        Ok(())
    }

    /// Read `name` and any not-yet-loaded or inactive `Requires=`/`Wants=`
    /// dependencies from disk and verify the resulting graph is cycle-free
    /// without mutating `self`.
    fn stage_unit_reload(&self, name: &str) -> Result<StagedUnitReload, String> {
        if !runix_core::units::valid_unit_name(name) {
            return Err(format!("invalid unit name: {name}"));
        }
        let primary = self.loader.load(name).map_err(|err| err.to_string())?;
        if primary.name.ends_with(".service") && primary.service.exec_start.is_empty() {
            return Err(format!("{}: no ExecStart= defined", primary.name));
        }
        let mut deps: Vec<Unit> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(primary.name.clone());
        let mut queue: VecDeque<String> = primary
            .unit
            .requires
            .iter()
            .chain(primary.unit.wants.iter())
            .cloned()
            .collect();
        while let Some(dep) = queue.pop_front() {
            if !runix_core::units::valid_unit_name(&dep) {
                return Err(format!("invalid unit name: {dep}"));
            }
            if !seen.insert(dep.clone()) {
                continue;
            }
            let is_inactive = match self.services.get(&dep) {
                None => true,
                Some(existing) => {
                    matches!(existing.state, ServiceState::Stopped | ServiceState::Failed)
                        && existing.pid.is_none()
                        && existing.pre_pid.is_none()
                        && existing.stop_phase.is_none()
                        && existing.stop_exec_pid.is_none()
                        && existing.stop_post_pid.is_none()
                }
            };
            if !is_inactive {
                continue;
            }
            if self.loader.find_unit_file(&dep).is_none() {
                continue;
            }
            let dep_unit = self.loader.load(&dep).map_err(|err| err.to_string())?;
            for next in dep_unit
                .unit
                .requires
                .iter()
                .chain(dep_unit.unit.wants.iter())
            {
                if !seen.contains(next) {
                    queue.push_back(next.clone());
                }
            }
            deps.push(dep_unit);
        }

        // Validate the combined graph before returning so a cycle or broken
        // edit leaves the running supervisor untouched.
        let reloaded_names: BTreeSet<&str> = std::iter::once(primary.name.as_str())
            .chain(deps.iter().map(|d| d.name.as_str()))
            .collect();
        let mut units: Vec<Unit> = self
            .services
            .values()
            .filter(|s| !reloaded_names.contains(s.unit.name.as_str()))
            .map(|s| s.unit.clone())
            .collect();
        units.push(primary.clone());
        for dep in &deps {
            if !units.iter().any(|u| u.name == dep.name) {
                units.push(dep.clone());
            }
        }
        build_graph_state(units)?;
        Ok(StagedUnitReload { primary, deps })
    }

    /// Apply a previously staged reload against the current `services` map,
    /// swapping only `service.unit` on existing entries so runtime state
    /// (PID, cgroup, logs, exit status, start limiter) is preserved.
    fn apply_unit_reload(&mut self, staged: StagedUnitReload) -> Result<(), String> {
        let primary_name = staged.primary.name.clone();
        let dep_names: Vec<String> = staged.deps.iter().map(|d| d.name.clone()).collect();
        let reloaded_names: BTreeSet<&str> = std::iter::once(primary_name.as_str())
            .chain(staged.deps.iter().map(|d| d.name.as_str()))
            .collect();
        let mut units: Vec<Unit> = self
            .services
            .values()
            .filter(|s| !reloaded_names.contains(s.unit.name.as_str()))
            .map(|s| s.unit.clone())
            .collect();
        units.push(staged.primary.clone());
        for dep in &staged.deps {
            if !units.iter().any(|u| u.name == dep.name) {
                units.push(dep.clone());
            }
        }
        let (graph, order, predecessors) = build_graph_state(units)?;
        for (unit_name, dep, kind) in graph.missing_requirements() {
            let verb = match kind {
                RequirementKind::Requires => "requires",
                RequirementKind::Wants => "wants",
            };
            log::warn(format_args!("{unit_name} {verb} missing unit {dep}"));
        }
        log_unit_warnings(&staged.primary.name, &staged.primary.warnings);
        for dep in &staged.deps {
            log_unit_warnings(&dep.name, &dep.warnings);
        }
        let loaded_primary = graph
            .units()
            .get(&primary_name)
            .cloned()
            .ok_or_else(|| format!("unit not found: {primary_name}"))?;
        if let Some(service) = self.services.get_mut(&primary_name) {
            service.unit = loaded_primary;
        } else {
            self.services
                .insert(primary_name, Service::new(loaded_primary));
        }
        for dep_name in dep_names {
            if let Some(loaded_dep) = graph.units().get(&dep_name).cloned() {
                if let Some(service) = self.services.get_mut(&dep_name) {
                    service.unit = loaded_dep;
                } else {
                    self.services.insert(dep_name, Service::new(loaded_dep));
                }
            }
        }
        self.order = order;
        self.predecessors = predecessors;
        Ok(())
    }

    /// Add one parsed unit to the supervisor, rebuild ordering/dependencies
    /// and register it in the services map.
    fn add_loaded_unit(&mut self, unit: Unit) -> Result<(), String> {
        let name = unit.name.clone();
        if !runix_core::units::valid_unit_name(&name) {
            return Err(format!("invalid unit name: {name}"));
        }
        log_unit_warnings(&unit.name, &unit.warnings);
        let mut units: Vec<Unit> = self.services.values().map(|s| s.unit.clone()).collect();
        units.push(unit);
        let (graph, order, predecessors) = build_graph_state(units)?;
        for (unit_name, dep, kind) in graph.missing_requirements() {
            let verb = match kind {
                RequirementKind::Requires => "requires",
                RequirementKind::Wants => "wants",
            };
            log::warn(format_args!("{unit_name} {verb} missing unit {dep}"));
        }
        let loaded = graph
            .units()
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("unit not found: {name}"))?;
        self.services.insert(name, Service::new(loaded));
        self.order = order;
        self.predecessors = predecessors;
        Ok(())
    }

    /// Overview table plus a state-count summary for `runixctl status`.
    ///
    /// Keeps unit names at column 0 with plain state strings so piped callers
    /// and shell tests can grep cleanly; `runixctl` adds glyphs, colors, and
    /// moves the summary to the top on interactive TTYs.
    fn status_overview_lines(&self, now: Instant, inspect_files: bool) -> Vec<String> {
        struct Row {
            unit: String,
            state: ServiceState,
            state_text: String,
            pid: String,
            uptime: String,
            mem: String,
            description: String,
            user: Option<String>,
        }
        let mut system_rows: Vec<Row> = Vec::new();
        let mut user_rows: Vec<Row> = Vec::new();
        for name in &self.order {
            let Some(service) = self.services.get(name) else {
                continue;
            };
            let is_active_state = matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting | ServiceState::Stopping
            );
            let pid = if is_active_state {
                service
                    .pid
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            let uptime = if is_active_state {
                service
                    .started_at
                    .map(|started| format_duration_human(now.saturating_duration_since(started)))
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            let mem = if inspect_files && is_active_state && service.cgroup_dir.is_some() {
                read_cgroup_metrics(service)
                    .0
                    .map(format_bytes)
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            let description = if service.state == ServiceState::Failed {
                let exit = service
                    .last_exit
                    .map(format_compact_exit)
                    .unwrap_or_else(|| "failed".to_string());
                match service.last_exit_at {
                    Some(at) => format!(
                        "{exit} ({} ago)",
                        format_duration_human(now.saturating_duration_since(at))
                    ),
                    None => exit,
                }
            } else {
                service.unit.unit.description.clone().unwrap_or_default()
            };
            let user = non_root_user(service.unit.service.user.as_deref()).map(str::to_string);
            let row = Row {
                unit: service.unit.name.clone(),
                state: service.state,
                state_text: service.state.to_string(),
                pid,
                uptime,
                mem,
                description,
                user,
            };
            if row.user.is_some() {
                user_rows.push(row);
            } else {
                system_rows.push(row);
            }
        }
        let all_rows = system_rows.iter().chain(user_rows.iter());
        let unit_w = all_rows
            .clone()
            .map(|r| r.unit.len())
            .chain(std::iter::once("UNIT".len()))
            .max()
            .unwrap_or(4);
        let state_w = all_rows
            .clone()
            .map(|r| r.state_text.len())
            .chain(std::iter::once("STATE".len()))
            .max()
            .unwrap_or(5);
        let pid_w = all_rows
            .clone()
            .map(|r| r.pid.len())
            .chain(std::iter::once("PID".len()))
            .max()
            .unwrap_or(3);
        let up_w = all_rows
            .clone()
            .map(|r| r.uptime.len())
            .chain(std::iter::once("UPTIME".len()))
            .max()
            .unwrap_or(6);
        let mem_w = all_rows
            .map(|r| r.mem.len())
            .chain(std::iter::once("MEM".len()))
            .max()
            .unwrap_or(3);

        let format_row = |r: &Row| {
            format!(
                "{:<unit_w$}  {:<state_w$}  {:>pid_w$}  {:>up_w$}  {:>mem_w$}  {}",
                r.unit, r.state_text, r.pid, r.uptime, r.mem, r.description
            )
        };

        let mut lines = Vec::new();
        lines.push(format!(
            "{:<unit_w$}  {:<state_w$}  {:>pid_w$}  {:>up_w$}  {:>mem_w$}  DESCRIPTION",
            "UNIT", "STATE", "PID", "UPTIME", "MEM"
        ));
        if !user_rows.is_empty() {
            if !system_rows.is_empty() {
                lines.push("SYSTEM".to_string());
                for r in &system_rows {
                    lines.push(format_row(r));
                }
                lines.push(String::new());
            }
            let distinct_users: BTreeSet<&str> =
                user_rows.iter().filter_map(|r| r.user.as_deref()).collect();
            let user_heading = match distinct_users.into_iter().next() {
                Some(user)
                    if user_rows
                        .iter()
                        .filter_map(|r| r.user.as_deref())
                        .all(|u| u == user) =>
                {
                    format!("USER ({user})")
                }
                _ => "USER".to_string(),
            };
            lines.push(user_heading);
            for r in &user_rows {
                lines.push(format_row(r));
            }
        } else {
            for r in &system_rows {
                lines.push(format_row(r));
            }
        }

        let count = |target: ServiceState| {
            system_rows
                .iter()
                .chain(user_rows.iter())
                .filter(|r| r.state == target)
                .count()
        };
        let running = count(ServiceState::Running);
        let starting = count(ServiceState::Starting);
        let stopping = count(ServiceState::Stopping);
        let stopped = count(ServiceState::Stopped);
        let failed = count(ServiceState::Failed);
        let total = system_rows.len() + user_rows.len();
        let mut parts: Vec<String> = Vec::new();
        for (n, label) in [
            (running, "running"),
            (starting, "starting"),
            (stopping, "stopping"),
            (stopped, "stopped"),
            (failed, "failed"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {label}"));
            }
        }
        let noun = if total == 1 { "unit" } else { "units" };
        let uptime_text = format_duration_human(now.saturating_duration_since(self.started_at));
        let mem_suffix = inspect_files
            .then(read_self_rss_bytes)
            .flatten()
            .map(|b| format!(" · mem {}", format_bytes(b)))
            .unwrap_or_default();
        if parts.is_empty() {
            lines.push(format!(
                "Summary: {total} {noun} · up {uptime_text}{mem_suffix}"
            ));
        } else {
            lines.push(format!(
                "Summary: {total} {noun} ({}) · up {uptime_text}{mem_suffix}",
                parts.join(", ")
            ));
        }
        for name in &self.order {
            if let Some(service) = self.services.get(name)
                && service.state == ServiceState::Failed
            {
                let cause = service
                    .last_exit
                    .map(|exit| exit.describe())
                    .unwrap_or_else(|| "no exit status (see boot log)".to_string());
                lines.push(format!("Failed: {name}: {cause}"));
            }
        }
        lines
    }

    /// Activation durations sorted slowest-first (`runixctl blame`).
    ///
    /// Returns plain columns so piped callers stay grep-friendly; `runixctl`
    /// adds bold headers, a rule border, and duration colors on interactive TTYs.
    fn blame_lines(&self) -> Vec<String> {
        let mut entries: Vec<(Duration, &str)> = self
            .services
            .iter()
            .filter_map(|(name, svc)| svc.activation_duration.map(|d| (d, name.as_str())))
            .collect();
        if entries.is_empty() {
            return vec!["no activation timings recorded yet".to_string()];
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        let formatted: Vec<(String, &str)> = entries
            .into_iter()
            .map(|(d, name)| (format_blame_duration(d), name))
            .collect();
        let time_w = formatted
            .iter()
            .map(|(t, _)| t.len())
            .chain(std::iter::once("TIME".len()))
            .max()
            .unwrap_or(4);
        let mut lines = Vec::with_capacity(formatted.len() + 1);
        lines.push(format!("{:>time_w$}  UNIT", "TIME"));
        for (time, name) in formatted {
            lines.push(format!("{time:>time_w$}  {name}"));
        }
        lines
    }

    /// Structured status lines for one unit (`RUNIX-STATUS/1`, I-096 / D-070).
    fn unit_status_lines(
        &self,
        service: &Service,
        logs: &LogRegistry,
        now: Instant,
        inspect_files: bool,
    ) -> Vec<String> {
        let unit = &service.unit;
        let description = unit.unit.description.as_deref().unwrap_or("-");
        let unit_line = if inspect_files {
            let unit_path = self
                .loader
                .find_unit_file(&unit.name)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "-".to_string());
            let enabled = if self.enabled_dir.join(&unit.name).exists() {
                "enabled"
            } else {
                "disabled"
            };
            format!("Unit: {unit_path} ({enabled})")
        } else {
            format!("Unit: {} (loaded)", unit.name)
        };

        let mut process = Vec::new();
        if let Some(sock) = &unit.socket {
            process.push(format!(
                "Type: socket · Triggers: {}",
                sock.target_service(&unit.name)
            ));
            for addr in &sock.listen_stream {
                process.push(format!("ListenStream: {addr}"));
            }
            for addr in &sock.listen_datagram {
                process.push(format!("ListenDatagram: {addr}"));
            }
            if let Some(mode) = sock.socket_mode {
                process.push(format!("SocketMode: {mode:04o}"));
            }
        } else if let Some(timer) = &unit.timer {
            process.push(format!(
                "Type: timer · Triggers: {}",
                timer.target_unit(&unit.name)
            ));
            if let Some(d) = timer.on_boot_sec {
                process.push(format!("OnBootSec: {}", format_interval(d)));
            }
            if let Some(d) = timer.on_startup_sec {
                process.push(format!("OnStartupSec: {}", format_interval(d)));
            }
            if let Some(d) = timer.on_unit_active_sec {
                process.push(format!("OnUnitActiveSec: {}", format_interval(d)));
            }
            if let Some(next) = service.timer_next_trigger {
                let wait = next.saturating_duration_since(now);
                process.push(format!("Next: in {}", format_interval(wait)));
            }
        } else {
            let exec = unit
                .service
                .exec_start
                .first()
                .map(|cmd| cmd.argv.join(" "))
                .unwrap_or_else(|| "-".to_string());
            process.push(format!(
                "Type: {} · User: {}:{}",
                unit.service.service_type,
                unit.service.user.as_deref().unwrap_or("root"),
                unit.service.group.as_deref().unwrap_or("root")
            ));
            process.push(format!("Exec: {exec}"));
        }
        if let Some(dir) = &unit.service.working_directory {
            process.push(format!("WorkingDirectory: {dir}"));
        }
        process.push(format!(
            "Standard streams: stdin={} stdout={} stderr={}",
            unit.service.standard_input, unit.service.standard_output, unit.service.standard_error
        ));
        if let Some(tty) = &unit.service.tty_path {
            process.push(format!("TTYPath: {tty}"));
        }
        process.push(format!(
            "Restart: {} ({}), consecutive restarts: {}",
            unit.service.restart,
            format_interval(unit.service.restart_sec),
            service.consecutive_restarts
        ));
        process.push(format!(
            "Last exit: {}",
            service
                .last_exit
                .map(|exit| exit.describe())
                .unwrap_or_else(|| "-".to_string())
        ));
        if let Some(cg) = &service.cgroup_dir {
            process.push(format!("Cgroup: {}", cg.display()));
        }
        let (memory, processes) = if inspect_files {
            read_cgroup_metrics(service)
        } else {
            (None, None)
        };
        let memory_text = memory.map(format_bytes).unwrap_or_else(|| "-".to_string());
        let process_text = processes
            .map(|count| format!("{count} active"))
            .unwrap_or_else(|| "-".to_string());
        process.push(format!("Memory: {memory_text} · Processes: {process_text}"));

        let deps = vec![
            (
                "Requires".to_string(),
                format_unit_list(&unit.unit.requires),
            ),
            ("Wants".to_string(), format_unit_list(&unit.unit.wants)),
            ("After".to_string(), format_unit_list(&unit.unit.after)),
            ("Before".to_string(), format_unit_list(&unit.unit.before)),
        ];

        let all_recent = logs.recent_lines(&unit.name);
        let start = all_recent.len().saturating_sub(10);
        let recent = all_recent[start..].to_vec();

        runix_core::protocol::UnitStatusReport {
            header: format!(
                "{} {} — {}",
                state_glyph(service.state),
                unit.name,
                description
            ),
            state: service.state.to_string(),
            state_summary: format_state_summary(service, now),
            unit_line,
            process,
            deps,
            recent,
        }
        .encode()
    }

    /// Take a pending power action requested via the control socket.
    pub fn take_requested_action(&mut self) -> Option<RequestedAction> {
        self.requested_action.take()
    }

    /// Earliest pending deadline (restart, start timeout, stop timeout).
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut best: Option<Instant> = None;
        for service in self.services.values() {
            let stop_deadline = match &service.stop_phase {
                Some(StopPhase::ExecStop { deadline })
                | Some(StopPhase::Terminate { deadline })
                | Some(StopPhase::Kill { deadline })
                | Some(StopPhase::ExecStopPost { deadline }) => Some(*deadline),
                None => None,
            };
            for candidate in [
                service.restart_deadline,
                service.start_deadline,
                stop_deadline,
                service.pidfile_wait.as_ref().map(|wait| wait.deadline),
                service.timer_next_trigger,
            ]
            .into_iter()
            .flatten()
            {
                best = Some(match best {
                    Some(current) => current.min(candidate),
                    None => candidate,
                });
            }
        }
        best
    }

    /// Queue every loaded unit to start and start whatever is ready.
    pub fn start_initial(&mut self, rt: &mut Runtime, now: Instant) {
        self.pending_starts = self.order.iter().cloned().collect();
        for name in &self.order {
            if let Some(service) = self.services.get_mut(name)
                && service.last_reason.is_none()
            {
                service.last_reason = Some("started at boot".to_string());
            }
        }
        self.advance_starts(rt, now);
    }

    /// Start queued units whose ordering/requirement dependencies allow it.
    pub fn advance_starts(&mut self, rt: &mut Runtime, now: Instant) {
        if self.shutting_down {
            return;
        }
        loop {
            let mut progressed = false;
            let order = self.order.clone();
            for name in order {
                if !self.pending_starts.contains(&name) {
                    continue;
                }
                let Some(service) = self.services.get(&name) else {
                    self.pending_starts.remove(&name);
                    continue;
                };

                // Missing hard requirement: fail immediately.
                let missing: Vec<String> = service
                    .unit
                    .unit
                    .requires
                    .iter()
                    .filter(|dep| !self.services.contains_key(*dep))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    let msg = format!("blocked: missing required unit(s) {}", missing.join(", "));
                    log::error(format_args!(
                        "not starting {name}: missing required unit(s) {}",
                        missing.join(", ")
                    ));
                    self.pending_starts.remove(&name);
                    if let Some(service) = self.services.get_mut(&name) {
                        service.last_reason = Some(msg);
                        set_state(service, ServiceState::Failed);
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor while failing missing requirements"
                        ));
                    }
                    progressed = true;
                    continue;
                }

                // A loaded required unit that failed prevents this unit.
                let failed_requirement = service.unit.unit.requires.iter().find(|dep| {
                    self.services
                        .get(*dep)
                        .is_some_and(|s| s.state == ServiceState::Failed)
                });
                if let Some(dep) = failed_requirement {
                    let dep_name = dep.clone();
                    let dep_detail = self
                        .services
                        .get(&dep_name)
                        .and_then(|s| s.last_reason.as_deref())
                        .unwrap_or("failed")
                        .to_string();
                    log::error(format_args!(
                        "cannot start {name}: required unit {dep_name} failed"
                    ));
                    self.pending_starts.remove(&name);
                    if let Some(service) = self.services.get_mut(&name) {
                        service.last_reason = Some(format!(
                            "blocked by failed required unit {dep_name} ({dep_detail})"
                        ));
                        set_state(service, ServiceState::Failed);
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor while failing blocked requirement"
                        ));
                    }
                    progressed = true;
                    continue;
                }

                // Wait for required units, wanted units that are activating,
                // and ordering predecessors that are still activating.
                let mut waiting = false;
                let mut auto_queued_want = false;
                for dep in &service.unit.unit.requires {
                    if self.activation_blocks(dep) {
                        waiting = true;
                        break;
                    }
                }
                if !waiting {
                    let wants = service.unit.unit.wants.clone();
                    for dep in wants {
                        if let Some(dep_svc) = self.services.get(&dep)
                            && dep_svc.state == ServiceState::Stopped
                            && !dep_svc.started_once
                            && !dep_svc.condition_skipped
                            && !dep_svc.stop_requested
                            && dep_svc.restart_deadline.is_none()
                            && !self.pending_starts.contains(&dep)
                        {
                            log::debug(format_args!("{name}: auto-queuing Wants= {dep}"));
                            self.pending_starts.insert(dep);
                            auto_queued_want = true;
                            continue;
                        }
                        if self.activation_blocks(&dep) {
                            waiting = true;
                            break;
                        }
                    }
                }
                if auto_queued_want {
                    progressed = true;
                    continue;
                }
                if !waiting && let Some(preds) = self.predecessors.get(&name) {
                    for pred in preds {
                        if self.activation_blocks(pred) {
                            waiting = true;
                            break;
                        }
                    }
                }
                if waiting {
                    continue;
                }

                self.pending_starts.remove(&name);
                self.start_service(&name, rt, now);
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
    }

    /// True if `dep` has not finished its activation yet.
    fn activation_blocks(&self, dep: &str) -> bool {
        if self.pending_starts.contains(dep) {
            return true;
        }
        match self.services.get(dep) {
            None => false,
            Some(service) => match service.state {
                ServiceState::Starting => true,
                ServiceState::Running => {
                    // A running oneshot is still activating until its last
                    // ExecStart line exits.
                    service.unit.service.service_type == ServiceType::Oneshot
                        && service.pid.is_some()
                }
                _ => false,
            },
        }
    }

    /// Requeue services whose restart deadline has passed.
    pub fn process_restarts(&mut self, rt: &mut Runtime, now: Instant) {
        if self.shutting_down {
            return;
        }
        let due: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| service.restart_deadline.is_some_and(|d| d <= now))
            .map(|(name, _)| name.clone())
            .collect();
        let mut any = false;
        for name in due {
            if let Some(service) = self.services.get_mut(&name) {
                service.restart_deadline = None;
            }
            self.pending_starts.insert(name);
            any = true;
        }
        if any {
            self.advance_starts(rt, now);
        }
    }

    /// Initiate a stop for every service in parallel reverse-dependency waves
    /// and wait until all stops complete. Used during shutdown so independent
    /// services tear down concurrently instead of summing each service's grace
    /// period sequentially.
    pub fn stop_all_blocking(&mut self, rt: &mut Runtime, grace: Duration) {
        self.shutting_down = true;
        self.pending_starts.clear();
        for service in self.services.values_mut() {
            service.restart_deadline = None;
            service.restart_after_stop = false;
        }
        let total_start = Instant::now();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (unit, preds) in &self.predecessors {
            for pred in preds {
                dependents
                    .entry(pred.clone())
                    .or_default()
                    .push(unit.clone());
            }
        }
        let mut remaining: BTreeSet<String> = self.order.iter().cloned().collect();
        for name in self.services.keys() {
            remaining.insert(name.clone());
        }
        let mut started: BTreeMap<String, (Instant, Instant)> = BTreeMap::new();

        while !remaining.is_empty() {
            let now = Instant::now();
            let mut ready: Vec<String> = remaining
                .iter()
                .filter(|name| {
                    !started.contains_key(*name)
                        && dependents
                            .get(*name)
                            .is_none_or(|deps| deps.iter().all(|d| !remaining.contains(d)))
                })
                .cloned()
                .collect();

            // Safety fallback: if no unit is currently stopping and none are
            // ready (should not happen without a cycle), pick the last unit in
            // start order so shutdown always makes progress.
            if ready.is_empty() && started.is_empty() {
                if let Some(name) = self.order.iter().rev().find(|n| remaining.contains(*n)) {
                    ready.push(name.clone());
                } else if let Some(name) = remaining.iter().next() {
                    ready.push(name.clone());
                }
            }

            let mut progressed = false;
            for name in ready {
                let Some(service) = self.services.get(&name) else {
                    remaining.remove(&name);
                    progressed = true;
                    continue;
                };
                let timeout = service.stop_timeout(grace).min(Duration::from_secs(20));
                let exec_budget = if service.unit.service.exec_stop.is_empty() {
                    Duration::ZERO
                } else {
                    timeout
                };
                let hard_deadline = now
                    .checked_add(exec_budget)
                    .and_then(|t| t.checked_add(timeout))
                    .and_then(|t| t.checked_add(Duration::from_secs(3)))
                    .unwrap_or_else(|| now + Duration::from_secs(60));
                started.insert(name.clone(), (now, hard_deadline));
                self.begin_stop(&name, rt, grace, now);
                if self
                    .services
                    .get(&name)
                    .is_some_and(is_service_stopped_for_shutdown)
                {
                    started.remove(&name);
                    remaining.remove(&name);
                    progressed = true;
                }
            }

            let now = Instant::now();
            reap_and_dispatch(Some(self), rt, now);
            self.advance_stops(rt, now, grace);
            let _ = rt.logs.drain_all(&rt.epoll);

            let finished: Vec<(String, Instant, bool)> = started
                .iter()
                .filter_map(|(name, (stop_start, hard_deadline))| {
                    let is_stopped = self
                        .services
                        .get(name)
                        .is_none_or(is_service_stopped_for_shutdown);
                    if is_stopped {
                        Some((name.clone(), *stop_start, false))
                    } else if now >= *hard_deadline {
                        Some((name.clone(), *stop_start, true))
                    } else {
                        None
                    }
                })
                .collect();

            for (name, stop_start, timed_out) in finished {
                if timed_out {
                    log::warn(format_args!(
                        "{name}: shutdown hard deadline reached; forcing stop"
                    ));
                    self.finalize_stop(&name, rt, now, false);
                }
                let elapsed = stop_start.elapsed();
                if elapsed >= Duration::from_millis(200) {
                    log::info(format_args!("{name}: stopped in {}ms", elapsed.as_millis()));
                }
                started.remove(&name);
                remaining.remove(&name);
                progressed = true;
            }

            if !remaining.is_empty() && !progressed {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = rt.logs.drain_all(&rt.epoll);
        log::info(format_args!(
            "stopped all services in {}ms",
            total_start.elapsed().as_millis()
        ));
    }

    /// Collect `root` and all loaded transitive `Requires=` / `Wants=`
    /// dependencies that are not already active (skipping already-completed
    /// `Type=oneshot` units).
    fn collect_start_closure(&self, root: &str) -> Vec<String> {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        let mut to_start = Vec::new();
        queue.push_back(root.to_string());
        visited.insert(root.to_string());

        while let Some(name) = queue.pop_front() {
            let Some(service) = self.services.get(&name) else {
                continue;
            };
            let is_active = service.pid.is_some()
                || service.pre_pid.is_some()
                || matches!(
                    service.state,
                    ServiceState::Running | ServiceState::Starting
                );
            let completed_oneshot = service.unit.service.service_type == ServiceType::Oneshot
                && service.started_once
                && service.state == ServiceState::Stopped;
            if name == root || (!is_active && !completed_oneshot && !service.condition_skipped) {
                to_start.push(name.clone());
            }
            for dep in service
                .unit
                .unit
                .requires
                .iter()
                .chain(service.unit.unit.wants.iter())
            {
                if self.services.contains_key(dep) && visited.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
        to_start
    }

    /// Handle an incoming event on a `.socket` listener: load and start its
    /// target service (passing listening fds via `LISTEN_FDS`/`LISTEN_PID`).
    pub fn on_socket_event(&mut self, token: u64, rt: &mut Runtime, now: Instant) {
        if self.shutting_down {
            return;
        }
        let Some((socket_unit, target_service)) = rt.sockets.on_event(&rt.epoll, token) else {
            return;
        };
        log::info(format_args!(
            "{socket_unit}: incoming traffic; activating {target_service}"
        ));
        if let Err(err) = self.ensure_unit_loaded(&target_service) {
            log::error(format_args!(
                "{socket_unit}: cannot load target {target_service}: {err}"
            ));
            rt.sockets.deactivate(&rt.epoll, &socket_unit);
            if let Some(socket) = self.services.get_mut(&socket_unit) {
                set_state(socket, ServiceState::Failed);
            }
            return;
        }
        if let Some(service) = self.services.get(&target_service)
            && (service.pid.is_some()
                || service.pre_pid.is_some()
                || matches!(
                    service.state,
                    ServiceState::Running | ServiceState::Starting
                ))
        {
            return;
        }
        let closure = self.collect_start_closure(&target_service);
        for dep in closure {
            if let Some(svc) = self.services.get_mut(&dep) {
                svc.stop_requested = false;
                svc.restart_deadline = None;
                svc.last_reason = Some("socket-activated".to_string());
            }
            self.pending_starts.insert(dep);
        }
        self.advance_starts(rt, now);
    }

    /// True when `pid` is the main process or a member of this unit's cgroup.
    fn pid_belongs_to_unit(&self, name: &str, pid: u32, cgroups: &Option<CgroupManager>) -> bool {
        if pid <= 1 {
            return false;
        }
        let main_pid = self.services.get(name).and_then(|service| service.pid);
        if main_pid == Some(pid) {
            return true;
        }
        match cgroups {
            Some(cg) => cg
                .pids_checked(name)
                .map(|pids| pids.contains(&(pid as i32)))
                .unwrap_or(false),
            None => match main_pid {
                Some(main) => process_is_descendant(pid, main),
                None => process_is_descendant(pid, std::process::id()),
            },
        }
    }

    /// Handle a notification datagram for `name`.
    pub fn on_notify(
        &mut self,
        name: &str,
        message: &crate::notify::NotifyMessage,
        rt: &mut Runtime,
        now: Instant,
    ) {
        let cgroups = self.cgroups.clone();
        let sender = message.sender;
        if sender <= 1 || !self.pid_belongs_to_unit(name, sender as u32, &cgroups) {
            log::warn(format_args!(
                "{name}: rejecting notification from pid {sender} (not a process of this unit)"
            ));
            return;
        }
        let Some(service) = self.services.get_mut(name) else {
            return;
        };
        for (key, value) in &message.pairs {
            match key.as_str() {
                "READY" => {
                    if value == "1" {
                        if service.unit.service.service_type == ServiceType::Notify {
                            if service.state == ServiceState::Starting {
                                set_state(service, ServiceState::Running);
                                service.start_deadline = None;
                                record_activation_done(service, now);
                                log::info(format_args!("{name}: readiness received (READY=1)"));
                            } else {
                                log::info(format_args!(
                                    "{name}: READY=1 received in state {} (ignored)",
                                    service.state
                                ));
                            }
                        } else {
                            log::warn(format_args!(
                                "{name}: READY=1 received but Type={} does not use NOTIFY_SOCKET",
                                service.unit.service.service_type
                            ));
                        }
                    }
                }
                "STATUS" => log::info(format_args!("{name}: status: {value}")),
                "RELOADING" => log::info(format_args!("{name}: RELOADING={value}")),
                "STOPPING" => log::info(format_args!("{name}: STOPPING={value}")),
                "WATCHDOG" => {
                    // Watchdog scheduling is not implemented yet; ignore pings.
                }
                "MAINPID" => {
                    let Ok(new_pid) = value.parse::<u32>() else {
                        log::warn(format_args!("{name}: invalid MAINPID={value}; ignoring"));
                        continue;
                    };
                    if new_pid == 0 {
                        log::warn(format_args!("{name}: invalid MAINPID=0; ignoring"));
                        continue;
                    }
                    if service.pid == Some(new_pid) {
                        continue;
                    }
                    let alive = pid_alive(new_pid);
                    let in_cgroup = match &cgroups {
                        Some(cg) => cg
                            .pids_checked(name)
                            .map(|pids| pids.contains(&(new_pid as i32)))
                            .unwrap_or(false),
                        None => {
                            new_pid == sender as u32
                                || service
                                    .pid
                                    .is_some_and(|main| process_is_descendant(new_pid, main))
                        }
                    };
                    if alive && in_cgroup {
                        service.pid = Some(new_pid);
                        rt.children.relabel(new_pid, name);
                        log::info(format_args!(
                            "{name}: updated main pid to {new_pid} (MAINPID)"
                        ));
                    } else {
                        log::warn(format_args!(
                            "{name}: rejecting MAINPID={new_pid} (alive={alive}, in_cgroup={in_cgroup})"
                        ));
                    }
                }
                "BARRIER" => {
                    log::debug(format_args!("{name}: notify BARRIER={value}"));
                }
                other => {
                    log::info(format_args!("{name}: notify {other}={value}"));
                }
            }
        }
    }

    fn why_reason_for(&self, service: &Service) -> String {
        let dur_suffix = || {
            service
                .activation_duration
                .map(|d| format!(" ({})", format_duration_human(d)))
                .unwrap_or_default()
        };
        if service.state == ServiceState::Running {
            let origin = service.last_reason.as_deref().unwrap_or("active");
            return if let Some(dur) = service.activation_duration {
                format!("{origin} (active, {})", format_duration_human(dur))
            } else if origin == "active" {
                "active".to_string()
            } else {
                format!("{origin} (active)")
            };
        }
        if let Some(reason) = &service.last_reason {
            if reason == "oneshot completed cleanly" {
                return format!("{reason}{}", dur_suffix());
            }
            if matches!(
                reason.as_str(),
                "started at boot"
                    | "started by control request"
                    | "restarted by control request"
                    | "socket-activated"
            ) && service.state == ServiceState::Stopped
            {
                if service.unit.service.service_type == ServiceType::Oneshot {
                    return format!("oneshot completed cleanly{}", dur_suffix());
                }
                if let Some(exit) = service.last_exit {
                    return format!("{reason}; {}{}", exit.describe(), dur_suffix());
                }
            }
            return reason.clone();
        }
        if matches!(service.state, ServiceState::Stopped | ServiceState::Failed) {
            for dep in &service.unit.unit.requires {
                match self.services.get(dep) {
                    None => return format!("blocked: missing required unit {dep}"),
                    Some(ds) if ds.state == ServiceState::Failed => {
                        let detail = ds.last_reason.as_deref().unwrap_or("failed");
                        return format!("blocked by failed required unit {dep} ({detail})");
                    }
                    _ => {}
                }
            }
        }
        if let Some(exit) = service.last_exit {
            return exit.describe();
        }
        match service.state {
            ServiceState::Running => "active".to_string(),
            ServiceState::Starting => "starting".to_string(),
            ServiceState::Stopping => "stopping".to_string(),
            ServiceState::Stopped => "not started".to_string(),
            ServiceState::Failed => "failed (no reason recorded)".to_string(),
        }
    }

    fn why_lines(&self, target: Option<&str>) -> Result<Vec<String>, String> {
        if let Some(raw) = target {
            let name = request_unit_name(raw)?;
            let Some(service) = self.services.get(&name) else {
                return Err(format!("unit not loaded: {name}"));
            };
            let reason = self.why_reason_for(service).replace(['\t', '\n'], " ");
            return Ok(vec![format!(
                "{}\t{}\t{}",
                service.unit.name, service.state, reason
            )]);
        }
        let mut lines = Vec::with_capacity(self.order.len());
        for name in &self.order {
            if let Some(service) = self.services.get(name) {
                let reason = self.why_reason_for(service).replace(['\t', '\n'], " ");
                lines.push(format!("{name}\t{}\t{reason}", service.state));
            }
        }
        Ok(lines)
    }

    /// Handle a control request from an unprivileged caller: read-only queries
    /// answered from in-memory state only, with no unit loading or filesystem
    /// access.
    pub fn handle_read_only(
        &self,
        request: &Request,
        logs: &LogRegistry,
        now: Instant,
    ) -> Response {
        match request {
            Request::Status => Response::Ok(self.status_overview_lines(now, false)),
            Request::Blame => Response::Ok(self.blame_lines()),
            Request::Watch => Response::Ok(Vec::new()),
            Request::Why(unit) => match self.why_lines(unit.as_deref()) {
                Ok(lines) => Response::Ok(lines),
                Err(err) => Response::Err(err),
            },
            Request::StatusUnit(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                match self.services.get(&name) {
                    Some(service) => {
                        Response::Ok(self.unit_status_lines(service, logs, now, false))
                    }
                    None => Response::Err(format!("unit not loaded: {name}")),
                }
            }
            _ => Response::Err("permission denied: root required".into()),
        }
    }

    /// Handle one runtime control request from an authorized (admin) caller.
    pub fn handle_request(
        &mut self,
        request: &Request,
        rt: &mut Runtime,
        now: Instant,
    ) -> Response {
        let grace = rt.stop_grace;
        match request {
            Request::Status => Response::Ok(self.status_overview_lines(now, true)),
            Request::Blame => Response::Ok(self.blame_lines()),
            Request::Watch => Response::Ok(Vec::new()),
            Request::Why(unit) => match self.why_lines(unit.as_deref()) {
                Ok(lines) => Response::Ok(lines),
                Err(err) => Response::Err(err),
            },
            Request::StatusUnit(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if let Err(err) = self.ensure_unit_loaded(&name) {
                    return Response::Err(err);
                }
                let Some(service) = self.services.get(&name) else {
                    return Response::Err(format!("unit not found: {name}"));
                };
                Response::Ok(self.unit_status_lines(service, &rt.logs, now, true))
            }
            Request::Start(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if self.shutting_down {
                    return Response::Err("shutting down".to_string());
                }
                if let Some(service) = self.services.get(&name) {
                    if service.state == ServiceState::Stopping {
                        let staged = match self.stage_unit_reload(&name) {
                            Ok(staged) => staged,
                            Err(err) => return Response::Err(err),
                        };
                        if let Some(service) = self.services.get_mut(&name) {
                            service.pending_reload = Some(staged);
                            service.restart_after_stop = true;
                            service.last_reason =
                                Some("start requested while stopping".to_string());
                        }
                        return Response::Ok(vec![format!("{name}: start queued after stop")]);
                    }
                    if service.pid.is_some() || service.state == ServiceState::Running {
                        return Response::Ok(vec![format!(
                            "{name}: already active (state={})",
                            service.state
                        )]);
                    }
                }
                let staged = match self.stage_unit_reload(&name) {
                    Ok(staged) => staged,
                    Err(err) => return Response::Err(err),
                };
                if let Err(err) = self.apply_unit_reload(staged) {
                    return Response::Err(err);
                }
                let Some(service) = self.services.get(&name) else {
                    return Response::Err(format!("unit not found: {name}"));
                };
                let missing: Vec<String> = service
                    .unit
                    .unit
                    .requires
                    .iter()
                    .filter(|dep| !self.services.contains_key(*dep))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    return Response::Err(format!(
                        "cannot start {name}: missing required unit(s) {}",
                        missing.join(", ")
                    ));
                }
                if let Some(service) = self.services.get_mut(&name)
                    && !service.start_limiter.can_start(now)
                {
                    let count = service.start_limiter.recent_count(now);
                    let interval = service.start_limiter.interval();
                    let msg = format!(
                        "start limit reached ({count} starts in {})",
                        format_interval(interval)
                    );
                    log::error(format_args!(
                        "start limit reached for {name}: {count} starts within {}; giving up",
                        format_interval(interval)
                    ));
                    service.last_reason = Some(msg.clone());
                    set_state(service, ServiceState::Failed);
                    service.restart_deadline = None;
                    return Response::Err(format!("{name}: {msg}"));
                }
                let closure = self.collect_start_closure(&name);
                for dep in closure {
                    if let Some(service) = self.services.get_mut(&dep) {
                        service.stop_requested = false;
                        service.restart_deadline = None;
                        if service.state == ServiceState::Failed
                            && service.pid.is_none()
                            && service.pre_pid.is_none()
                            && service.stop_phase.is_none()
                        {
                            set_state(service, ServiceState::Stopped);
                        }
                        service.last_reason = Some("started by control request".to_string());
                    }
                    self.pending_starts.insert(dep);
                }
                self.advance_starts(rt, now);
                Response::Ok(vec![format!("{name}: start requested")])
            }
            Request::Stop(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if let Err(err) = self.ensure_unit_loaded(&name) {
                    return Response::Err(err);
                }
                if let Some(service) = self.services.get_mut(&name) {
                    service.restart_after_stop = false;
                    service.pending_reload = None;
                    service.last_reason = Some("stopped by control request".to_string());
                }
                self.begin_stop(&name, rt, grace, now);
                let state = self
                    .services
                    .get(&name)
                    .map(|s| s.state)
                    .unwrap_or(ServiceState::Stopped);
                if state == ServiceState::Stopped {
                    Response::Ok(vec![format!("{name}: stopped")])
                } else {
                    Response::Ok(vec![format!("{name}: stop requested")])
                }
            }
            Request::Restart(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if self.shutting_down {
                    return Response::Err("shutting down".to_string());
                }
                if self.services.contains_key(&name) {
                    let staged = match self.stage_unit_reload(&name) {
                        Ok(staged) => staged,
                        Err(err) => return Response::Err(err),
                    };
                    if let Some(service) = self.services.get_mut(&name) {
                        service.pending_reload = Some(staged);
                        service.restart_after_stop = true;
                        service.last_reason = Some("restarted by control request".to_string());
                    }
                } else {
                    if let Err(err) = self.ensure_unit_loaded(&name) {
                        return Response::Err(err);
                    }
                    if let Some(service) = self.services.get_mut(&name) {
                        service.restart_after_stop = true;
                    }
                }
                self.begin_stop(&name, rt, grace, now);
                Response::Ok(vec![format!("{name}: restart requested")])
            }
            Request::Reload(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if let Err(err) = self.ensure_unit_loaded(&name) {
                    return Response::Err(err);
                }
                let Some(service) = self.services.get(&name) else {
                    return Response::Err(format!("unit not found: {name}"));
                };
                if service.state != ServiceState::Running {
                    return Response::Err(format!(
                        "cannot reload {name}: not running (state={})",
                        service.state
                    ));
                }
                if service.unit.service.exec_reload.is_empty() {
                    return Response::Err(format!("{name}: no ExecReload= defined"));
                }
                if service.reload_pid.is_some() {
                    return Response::Err(format!("{name}: reload already in progress"));
                }
                let unit_clone = service.unit.clone();
                let mut cmd = unit_clone.service.exec_reload[0].clone();
                if let Some(pid) = service.pid {
                    cmd.with_main_pid(pid);
                }
                let procs_path = service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs"));
                let env = service.env.clone();
                let identity = service.identity.clone();
                let label = format!("{name} (ExecReload)");
                match spawn_captured(
                    &name,
                    &label,
                    &cmd,
                    &unit_clone,
                    procs_path.as_deref(),
                    &env,
                    &identity,
                    None,
                    rt,
                ) {
                    Ok(pid) => {
                        if let Some(service) = self.services.get_mut(&name) {
                            service.reload_index = 0;
                            service.reload_pid = Some(pid);
                        } else {
                            log::warn(format_args!(
                                "{name}: missing from supervisor after spawning ExecReload (pid {pid})"
                            ));
                        }
                        log::info(format_args!("{name}: started ExecReload (pid {pid})"));
                        Response::Ok(vec![format!("{name}: reload requested")])
                    }
                    Err(err) => Response::Err(format!("{name}: ExecReload failed to spawn: {err}")),
                }
            }
            Request::Enable(unit) => {
                let primary = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                if is_bare_template_name(&primary) {
                    return Response::Err(format!(
                        "cannot enable template unit {primary} without an instance name"
                    ));
                }
                if self.loader.find_unit_file(&primary).is_none() {
                    return Response::Err(format!("unit not found: {primary}"));
                }
                if let Err(err) = std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o755)
                    .create(&self.enabled_dir)
                {
                    return Response::Err(format!(
                        "cannot create enabled dir {}: {err}",
                        self.enabled_dir.display()
                    ));
                }
                let mut queue = VecDeque::from([primary.clone()]);
                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                while let Some(name) = queue.pop_front() {
                    if !seen.insert(name.clone()) {
                        continue;
                    }
                    if is_bare_template_name(&name) {
                        log::warn(format_args!(
                            "{primary}: skipping bare template in Also=: {name}"
                        ));
                        out.push(format!("warning: Also= bare template skipped: {name}"));
                        continue;
                    }
                    if let Some(dbus_file) = dbus_activated_by(&name, &self.dbus_service_dirs) {
                        if name == primary {
                            log::warn(format_args!(
                                "{name}: also D-Bus activated via {dbus_file}; enabling may cause a duplicate-daemon race"
                            ));
                            out.push(format!(
                                "warning: {name} is D-Bus activated via {dbus_file}; enabling may cause a duplicate-daemon race"
                            ));
                        } else {
                            log::info(format_args!(
                                "{primary}: skipping Also= {name} (D-Bus activated via {dbus_file})"
                            ));
                            out.push(format!(
                                "skipped Also= {name} (D-Bus activated via {dbus_file})"
                            ));
                            continue;
                        }
                    }
                    let Some(path) = self.loader.find_unit_file(&name) else {
                        if name == primary {
                            return Response::Err(format!("unit not found: {name}"));
                        }
                        log::warn(format_args!("{primary}: Also= unit not found: {name}"));
                        out.push(format!("warning: Also= unit not found: {name}"));
                        continue;
                    };
                    if let Err(err) = self.ensure_unit_loaded(&name) {
                        if name == primary {
                            return Response::Err(err);
                        }
                        log::warn(format_args!("{primary}: cannot load Also= {name}: {err}"));
                        out.push(format!("warning: cannot load Also= {name}: {err}"));
                        continue;
                    }
                    let link = self.enabled_dir.join(&name);
                    let _ = std::fs::remove_file(&link);
                    let target = std::fs::canonicalize(&path).unwrap_or(path);
                    match symlink(&target, &link) {
                        Ok(()) => {
                            out.push(format!("enabled {name} -> {}", target.display()));
                            if let Some(svc) = self.services.get(&name) {
                                for also in &svc.unit.install.also {
                                    let dep = runix_core::units::normalize_unit_name(also);
                                    if !seen.contains(&dep) {
                                        queue.push_back(dep);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            if name == primary {
                                return Response::Err(format!("cannot enable {name}: {err}"));
                            }
                            log::warn(format_args!("{primary}: cannot enable Also= {name}: {err}"));
                            out.push(format!("warning: cannot enable Also= {name}: {err}"));
                        }
                    }
                }
                Response::Ok(out)
            }
            Request::Disable(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                let link = self.enabled_dir.join(&name);
                match std::fs::remove_file(&link) {
                    Ok(()) => Response::Ok(vec![format!("disabled {name}")]),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        Response::Ok(vec![format!("{name}: already disabled")])
                    }
                    Err(err) => Response::Err(format!("cannot disable {name}: {err}")),
                }
            }
            Request::Cat(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                match self.loader.read_unit_text(&name) {
                    Ok((path, text)) => {
                        let mut lines = vec![format!("# {}", path.display())];
                        lines.extend(text.lines().map(str::to_string));
                        Response::Ok(lines)
                    }
                    Err(err) => Response::Err(format!("cannot read {name}: {err}")),
                }
            }
            Request::PowerOff => {
                self.requested_action = Some(RequestedAction::PowerOff);
                Response::Ok(vec!["poweroff requested".to_string()])
            }
            Request::Reboot => {
                self.requested_action = Some(RequestedAction::Reboot);
                Response::Ok(vec!["reboot requested".to_string()])
            }
            Request::Override(unit) => {
                let name = match request_unit_name(unit) {
                    Ok(name) => name,
                    Err(err) => return Response::Err(err),
                };
                let Some(override_dir) = self.loader.dirs().first().cloned() else {
                    return Response::Err("no unit directories configured".to_string());
                };
                let dest = override_dir.join(&name);
                let source = match self.loader.find_unit_file(&name) {
                    Some(path) => path,
                    None => return Response::Err(format!("unit not found: {name}")),
                };
                if source == dest {
                    return Response::Err(format!(
                        "{name} is already overridden at {}",
                        dest.display()
                    ));
                }
                if let Err(err) = std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o755)
                    .create(&override_dir)
                {
                    return Response::Err(format!(
                        "cannot create {}: {err}",
                        override_dir.display()
                    ));
                }
                match std::fs::copy(&source, &dest) {
                    Ok(_) => Response::Ok(vec![format!(
                        "overridden {name}: {} -> {}",
                        source.display(),
                        dest.display()
                    )]),
                    Err(err) => Response::Err(format!("cannot override {name}: {err}")),
                }
            }
        }
    }

    /// Called for every reaped child; dispatches hook exits, main process
    /// exits and stop phases.
    pub fn on_child_exit(
        &mut self,
        pid: u32,
        exit: Option<ChildExit>,
        now: Instant,
        rt: &mut Runtime,
    ) {
        // Classify the pid.
        enum Role {
            Main,
            PreHook,
            StopHook,
            StopPostHook,
            ReloadHook,
        }
        let mut matched: Option<(String, Role)> = None;
        for (name, service) in &self.services {
            if service.pre_pid == Some(pid) {
                matched = Some((name.clone(), Role::PreHook));
                break;
            }
            if service.stop_exec_pid == Some(pid) {
                matched = Some((name.clone(), Role::StopHook));
                break;
            }
            if service.stop_post_pid == Some(pid) {
                matched = Some((name.clone(), Role::StopPostHook));
                break;
            }
            if service.reload_pid == Some(pid) {
                matched = Some((name.clone(), Role::ReloadHook));
                break;
            }
            if service.pid == Some(pid) {
                matched = Some((name.clone(), Role::Main));
                break;
            }
        }
        let Some((name, role)) = matched else {
            return;
        };
        let successful = matches!(exit, Some(ChildExit::Exited(0)));

        match role {
            Role::PreHook => {
                let (unit, index) = {
                    let Some(service) = self.services.get_mut(&name) else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor on PreHook exit"
                        ));
                        return;
                    };
                    service.pre_pid = None;
                    (service.unit.clone(), service.pre_index)
                };
                let ignore_failure = unit
                    .service
                    .exec_start_pre
                    .get(index)
                    .is_some_and(|c| c.flags.ignore_failure);
                if !successful && !ignore_failure {
                    log::error(format_args!("{name}: ExecStartPre failed"));
                    self.fail_start(&name, rt, now, exit);
                    return;
                }
                if successful {
                    log::info(format_args!("{name}: ExecStartPre exited with code 0"));
                } else {
                    log::warn(format_args!(
                        "{name}: ExecStartPre failed (ignored due to '-' prefix)"
                    ));
                }
                let next_index = index + 1;
                let Some(service) = self.services.get_mut(&name) else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor advancing PreHook"
                    ));
                    return;
                };
                service.pre_index = next_index;
                if next_index < unit.service.exec_start_pre.len() {
                    let cmd = &unit.service.exec_start_pre[next_index];
                    let (procs, env, identity) = {
                        let Some(service) = self.services.get(&name) else {
                            log::warn(format_args!(
                                "{name}: missing from supervisor before next PreHook"
                            ));
                            return;
                        };
                        (
                            service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
                            service.env.clone(),
                            service.identity.clone(),
                        )
                    };
                    let label = format!("{name} (ExecStartPre)");
                    let sandbox = match sandbox_for_unit(&unit, &self.dir_roots, self.mode) {
                        Ok(s) => s,
                        Err(err) => {
                            log::error(format_args!("{name}: invalid sandbox config: {err}"));
                            let _ = rt.notify.unregister(&rt.epoll, &name);
                            self.fail_start(&name, rt, now, None);
                            return;
                        }
                    };
                    match spawn_captured(
                        &name,
                        &label,
                        cmd,
                        &unit,
                        procs.as_deref(),
                        &env,
                        &identity,
                        sandbox.as_ref(),
                        rt,
                    ) {
                        Ok(pid) => {
                            if let Some(service) = self.services.get_mut(&name) {
                                service.pre_pid = Some(pid);
                            } else {
                                log::warn(format_args!(
                                    "{name}: missing from supervisor after spawning ExecStartPre (pid {pid})"
                                ));
                            }
                            log::info(format_args!("{name}: started ExecStartPre (pid {pid})"));
                        }
                        Err(err) => {
                            log::error(format_args!("{name}: ExecStartPre failed to spawn: {err}"));
                            self.fail_start(&name, rt, now, None);
                        }
                    }
                } else {
                    self.spawn_main_service(&name, rt, now);
                }
            }
            Role::StopHook => {
                let (unit, index) = {
                    let Some(service) = self.services.get_mut(&name) else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor on StopHook exit"
                        ));
                        return;
                    };
                    service.stop_exec_pid = None;
                    (service.unit.clone(), service.stop_exec_index)
                };
                match exit {
                    Some(status) => log::info(format_args!(
                        "{name}: ExecStop exited {}",
                        status.describe()
                    )),
                    None => log::warn(format_args!("{name}: ExecStop ended without exit status")),
                }
                let next_index = index + 1;
                let Some(service) = self.services.get_mut(&name) else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor advancing StopHook"
                    ));
                    return;
                };
                service.stop_exec_index = next_index;
                if next_index < unit.service.exec_stop.len() {
                    let cmd = &unit.service.exec_stop[next_index];
                    let (procs, env, identity) = {
                        let Some(service) = self.services.get(&name) else {
                            log::warn(format_args!(
                                "{name}: missing from supervisor before next StopHook"
                            ));
                            return;
                        };
                        (
                            service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
                            service.unit.service.environment.clone(),
                            service.identity.clone(),
                        )
                    };
                    let mut cmd = cmd.clone();
                    if let Some(pid) = self.services.get(&name).and_then(|s| s.pid) {
                        cmd.with_main_pid(pid);
                    }
                    let label = format!("{name} (ExecStop)");
                    match spawn_captured(
                        &name,
                        &label,
                        &cmd,
                        &unit,
                        procs.as_deref(),
                        &env,
                        &identity,
                        None,
                        rt,
                    ) {
                        Ok(pid) => {
                            if let Some(service) = self.services.get_mut(&name) {
                                service.stop_exec_pid = Some(pid);
                            } else {
                                log::warn(format_args!(
                                    "{name}: missing from supervisor after spawning ExecStop (pid {pid})"
                                ));
                            }
                            log::info(format_args!("{name}: started ExecStop (pid {pid})"));
                            return;
                        }
                        Err(err) => {
                            log::warn(format_args!("{name}: ExecStop failed to spawn: {err}"));
                        }
                    }
                }
                // No more ExecStop hooks: send SIGTERM to the remaining processes.
                self.enter_terminate_phase(&name, rt, rt.stop_grace, now);
            }
            Role::StopPostHook => {
                {
                    let Some(service) = self.services.get_mut(&name) else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor on StopPostHook exit"
                        ));
                        return;
                    };
                    service.stop_post_pid = None;
                    service.stop_post_index += 1;
                }
                match exit {
                    Some(status) => log::info(format_args!(
                        "{name}: ExecStopPost exited {}",
                        status.describe()
                    )),
                    None => log::warn(format_args!(
                        "{name}: ExecStopPost ended without exit status"
                    )),
                }
                if self.spawn_next_stop_post(&name, rt, now) {
                    return;
                }
                self.finish_stop(&name, rt, now);
            }
            Role::ReloadHook => {
                let (unit, index) = {
                    let Some(service) = self.services.get_mut(&name) else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor on ReloadHook exit"
                        ));
                        return;
                    };
                    service.reload_pid = None;
                    (service.unit.clone(), service.reload_index)
                };
                match exit {
                    Some(status) => {
                        log::info(format_args!("{name}: ExecReload {}", status.describe()))
                    }
                    None => log::warn(format_args!("{name}: ExecReload ended without exit status")),
                }
                if !successful {
                    let ignore_failure = unit
                        .service
                        .exec_reload
                        .get(index)
                        .is_some_and(|c| c.flags.ignore_failure);
                    if !ignore_failure {
                        log::error(format_args!("{name}: ExecReload failed"));
                        return;
                    }
                }
                let next_index = index + 1;
                if next_index < unit.service.exec_reload.len() {
                    let mut cmd = unit.service.exec_reload[next_index].clone();
                    let (procs_path, env, identity, main_pid) = {
                        let Some(service) = self.services.get(&name) else {
                            log::warn(format_args!(
                                "{name}: missing from supervisor before next ReloadHook"
                            ));
                            return;
                        };
                        (
                            service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
                            service.env.clone(),
                            service.identity.clone(),
                            service.pid,
                        )
                    };
                    if let Some(pid) = main_pid {
                        cmd.with_main_pid(pid);
                    }
                    let label = format!("{name} (ExecReload)");
                    match spawn_captured(
                        &name,
                        &label,
                        &cmd,
                        &unit,
                        procs_path.as_deref(),
                        &env,
                        &identity,
                        None,
                        rt,
                    ) {
                        Ok(pid) => {
                            if let Some(service) = self.services.get_mut(&name) {
                                service.reload_index = next_index;
                                service.reload_pid = Some(pid);
                            } else {
                                log::warn(format_args!(
                                    "{name}: missing from supervisor after spawning ExecReload (pid {pid})"
                                ));
                            }
                            log::info(format_args!("{name}: started ExecReload (pid {pid})"));
                        }
                        Err(err) => {
                            log::error(format_args!("{name}: ExecReload failed to spawn: {err}"));
                        }
                    }
                }
            }
            Role::Main => {
                let cgroups = self.cgroups.clone();
                let (stop_requested, service_type) = {
                    let Some(service) = self.services.get_mut(&name) else {
                        log::warn(format_args!("{name}: missing from supervisor on Main exit"));
                        return;
                    };
                    service.pid = None;
                    service.pidfile_wait = None;
                    service.last_exit = exit;
                    service.last_exit_at = Some(now);
                    (service.stop_requested, service.unit.service.service_type)
                };

                if stop_requested {
                    // Stop machinery owns the rest of the lifecycle.
                    self.advance_stop(&name, rt, now, rt.stop_grace);
                    return;
                }

                // Type=forking: the parent exited 0, look up the daemon pid.
                if service_type == ServiceType::Forking && successful {
                    let pid_file = self
                        .services
                        .get(&name)
                        .and_then(|s| s.unit.service.pid_file.clone());
                    let cgroup_empty = match &cgroups {
                        Some(cg) => match cg.has_processes(&name) {
                            Ok(populated) => !populated,
                            Err(_) => false,
                        },
                        None => false,
                    };
                    if let Some(pid_file) = pid_file {
                        self.check_forking_pidfile(&name, &pid_file, PIDFILE_MAX_ATTEMPTS, rt, now);
                        return;
                    } else if cgroup_empty {
                        log::info(format_args!(
                            "{name}: forking parent exited 0 and cgroup is empty; stopped"
                        ));
                        if let Some(service) = self.services.get_mut(&name) {
                            handle_service_exit(service, now, true);
                        } else {
                            log::warn(format_args!(
                                "{name}: missing from supervisor on empty forking cgroup"
                            ));
                        }
                        let _ = rt.notify.unregister(&rt.epoll, &name);
                        rt.sockets.rearm_for_service(&rt.epoll, &name);
                        if let Some(cg) = &cgroups {
                            let _ = cg.remove_unit(&name);
                        }
                        if let Some(service) = self.services.get_mut(&name) {
                            service.cgroup_dir = None;
                            service.process_group = None;
                        }
                        return;
                    } else {
                        log::info(format_args!(
                            "{name}: forking parent exited 0; service stays running (cgroup managed, no PIDFile)"
                        ));
                    }
                    if let Some(service) = self.services.get_mut(&name) {
                        service.started_at = Some(now);
                        record_activation_done(service, now);
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor marking forking active"
                        ));
                    }
                    return;
                }

                // Type=oneshot: run the next ExecStart line, if any.
                if service_type == ServiceType::Oneshot {
                    if successful {
                        let next = {
                            let Some(service) = self.services.get_mut(&name) else {
                                log::warn(format_args!(
                                    "{name}: missing from supervisor advancing oneshot"
                                ));
                                return;
                            };
                            service.pending_exec.pop_front().map(|next_cmd| {
                                (
                                    next_cmd,
                                    service.unit.clone(),
                                    service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
                                    service.env.clone(),
                                    service.identity.clone(),
                                )
                            })
                        };
                        if let Some((next_cmd, unit, procs_path, env, identity)) = next {
                            let sandbox = match sandbox_for_unit(&unit, &self.dir_roots, self.mode)
                            {
                                Ok(s) => s,
                                Err(err) => {
                                    log::error(format_args!(
                                        "{name}: invalid sandbox config: {err}"
                                    ));
                                    self.fail_start(&name, rt, now, None);
                                    return;
                                }
                            };
                            match spawn_captured(
                                &name,
                                &name,
                                &next_cmd,
                                &unit,
                                procs_path.as_deref(),
                                &env,
                                &identity,
                                sandbox.as_ref(),
                                rt,
                            ) {
                                Ok(pid) => {
                                    if let Some(service) = self.services.get_mut(&name) {
                                        service.pid = Some(pid);
                                        service.process_group = Some(pid);
                                        let cgroup_label = service
                                            .cgroup_dir
                                            .as_ref()
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_else(|| "none".to_string());
                                        log::info(format_args!(
                                            "started {name} (pid {pid}, cgroup={cgroup_label})"
                                        ));
                                    } else {
                                        log::warn(format_args!(
                                            "{name}: missing from supervisor after spawning oneshot (pid {pid})"
                                        ));
                                    }
                                }
                                Err(err) => {
                                    log::error(format_args!(
                                        "{name}: failed to spawn next ExecStart: {err}"
                                    ));
                                    if let Some(service) = self.services.get_mut(&name) {
                                        service.pending_exec.clear();
                                        handle_service_exit(service, now, false);
                                    } else {
                                        log::warn(format_args!(
                                            "{name}: missing from supervisor on oneshot spawn failure"
                                        ));
                                    }
                                }
                            }
                            return;
                        }
                    } else if let Some(service) = self.services.get_mut(&name) {
                        service.pending_exec.clear();
                    }
                }

                if !successful && !stop_requested {
                    // Drain pending output first so the retained lines include
                    // whatever the process wrote just before exiting.
                    let _ = rt.logs.drain_all(&rt.epoll);
                    let detail = exit
                        .map(|e| e.describe())
                        .unwrap_or_else(|| "without exit status".to_string());
                    log::error(format_args!("{name}: main process {detail}"));
                    for line in rt.logs.recent_lines(&name) {
                        log::error(format_args!("{name}: last output: {line}"));
                    }
                }
                if let Some(service) = self.services.get_mut(&name) {
                    if successful
                        && !service.stop_requested
                        && service.unit.service.service_type == ServiceType::Oneshot
                    {
                        record_activation_done(service, now);
                    }
                    handle_service_exit(service, now, successful);
                } else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor handling main exit"
                    ));
                }
                let _ = rt.notify.unregister(&rt.epoll, &name);
                rt.sockets.rearm_for_service(&rt.epoll, &name);

                // Clean up the cgroup after the main process exited.
                if let Some(cg) = &cgroups {
                    match cg.has_processes(&name) {
                        Ok(true) => {
                            let pids = cg.pids_checked(&name).unwrap_or_default();
                            match cg.kill_unit(&name) {
                                Ok(()) => log::info(format_args!(
                                    "sent cgroup.kill to {name} ({} leftover process(es))",
                                    pids.len()
                                )),
                                Err(err) => {
                                    log::warn(format_args!("{name}: cgroup.kill failed: {err}"));
                                }
                            }
                        }
                        Ok(false) => {}
                        Err(err) => {
                            log::warn(format_args!("{name}: cgroup status failed: {err}"));
                        }
                    }
                    match cg.remove_unit(&name) {
                        Ok(()) => {
                            if let Some(service) = self.services.get_mut(&name) {
                                service.cgroup_dir = None;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            if let Some(service) = self.services.get_mut(&name) {
                                service.cgroup_dir = None;
                            }
                        }
                        Err(err) => {
                            log::warn(format_args!("{name}: cannot remove cgroup: {err}"));
                        }
                    }
                } else {
                    let pgid = self.services.get(&name).and_then(|s| s.process_group);
                    if let Some(pgid) = pgid
                        && pgid_alive(pgid)
                    {
                        let _ = unsafe { libc::kill(-(pgid as i32), libc::SIGKILL) };
                        log::warn(format_args!(
                            "{name}: killed remaining process group {pgid}"
                        ));
                    }
                    if let Some(service) = self.services.get_mut(&name) {
                        service.process_group = None;
                    }
                }
                if let Some(service) = self.services.get_mut(&name)
                    && !service.unit.service.exec_stop_post.is_empty()
                    && service.state != ServiceState::Running
                    && service.stop_phase.is_none()
                    && service.stop_post_pid.is_none()
                {
                    service.stop_post_index = 0;
                    let _ = self.spawn_next_stop_post(&name, rt, now);
                }
            }
        }
    }

    fn check_forking_pidfile(
        &mut self,
        name: &str,
        pid_file: &str,
        remaining: u32,
        rt: &mut Runtime,
        now: Instant,
    ) {
        let cgroups = self.cgroups.clone();
        match read_pid_file_once(pid_file) {
            Ok(daemon_pid) => {
                if let Some(service) = self.services.get_mut(name) {
                    service.pidfile_wait = None;
                }
                let alive = pid_alive(daemon_pid);
                let belongs = self.pid_belongs_to_unit(name, daemon_pid, &cgroups);
                if alive && belongs {
                    let Some(service) = self.services.get_mut(name) else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor adopting PIDFile pid {daemon_pid}"
                        ));
                        return;
                    };
                    service.pid = Some(daemon_pid);
                    service.started_at = Some(now);
                    record_activation_done(service, now);
                    rt.children.relabel(daemon_pid, name);
                    log::info(format_args!(
                        "{name}: forking parent exited 0; main pid from PIDFile {pid_file}: {daemon_pid}"
                    ));
                    return;
                }
                log::warn(format_args!(
                    "{name}: PIDFile {pid_file} references unavailable pid {daemon_pid} (alive={alive}, in_unit={belongs})"
                ));
                self.fail_forking_pidfile(name, pid_file, rt, now);
            }
            Err(err) => {
                if remaining > 1 {
                    if let Some(service) = self.services.get_mut(name) {
                        service.pidfile_wait = Some(PidFileWait {
                            path: pid_file.to_string(),
                            attempts_left: remaining - 1,
                            deadline: now + PIDFILE_RETRY_INTERVAL,
                        });
                    }
                } else {
                    if let Some(service) = self.services.get_mut(name) {
                        service.pidfile_wait = None;
                    }
                    log::warn(format_args!(
                        "{name}: forking parent exited 0; cannot read PIDFile {pid_file}: {err}; tracking via cgroup only"
                    ));
                    self.fail_forking_pidfile(name, pid_file, rt, now);
                }
            }
        }
    }

    fn fail_forking_pidfile(&mut self, name: &str, pid_file: &str, rt: &mut Runtime, now: Instant) {
        let cgroups = self.cgroups.clone();
        let cgroup_empty = match &cgroups {
            Some(cg) => match cg.has_processes(name) {
                Ok(populated) => !populated,
                Err(_) => false,
            },
            None => false,
        };
        if cgroup_empty {
            log::error(format_args!(
                "{name}: forking parent exited 0 but PIDFile {pid_file} missing/dead and cgroup is empty"
            ));
            if let Some(service) = self.services.get_mut(name) {
                handle_service_exit(service, now, false);
            } else {
                log::warn(format_args!(
                    "{name}: missing from supervisor on PIDFile failure"
                ));
            }
            let _ = rt.notify.unregister(&rt.epoll, name);
            rt.sockets.rearm_for_service(&rt.epoll, name);
            if let Some(cg) = &cgroups {
                match cg.remove_unit(name) {
                    Ok(()) => {
                        if let Some(service) = self.services.get_mut(name) {
                            service.cgroup_dir = None;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        if let Some(service) = self.services.get_mut(name) {
                            service.cgroup_dir = None;
                        }
                    }
                    Err(err) => {
                        log::warn(format_args!("{name}: cannot remove cgroup: {err}"));
                    }
                }
            }
        } else {
            log::info(format_args!(
                "{name}: forking parent exited 0; service stays running (cgroup managed, PIDFile unavailable)"
            ));
        }
    }

    fn start_service(&mut self, name: &str, rt: &mut Runtime, now: Instant) {
        if self.shutting_down {
            return;
        }
        let cgroups = self.cgroups.clone();
        let dir_roots = self.dir_roots.clone();
        let Some(service) = self.services.get_mut(name) else {
            return;
        };
        if service.pid.is_some() || service.pre_pid.is_some() {
            return;
        }

        // Socket units bind listening descriptors directly instead of spawning
        // a process.
        if service.unit.is_socket() {
            if rt.sockets.is_listening(name) {
                return;
            }
            let unit = service.unit.clone();
            service.start_limiter.record(now);
            service.stop_requested = false;
            service.last_exit = None;
            service.last_exit_at = None;
            service.start_deadline = None;
            service.activation_started_at = Some(now);
            set_state(service, ServiceState::Starting);
            match rt.sockets.activate(&rt.epoll, &unit) {
                Ok(()) => {
                    let done_at = Instant::now();
                    service.started_at = Some(done_at);
                    service.started_once = true;
                    record_activation_done(service, done_at);
                    set_state(service, ServiceState::Running);
                }
                Err(err) => {
                    log::error(format_args!("{name}: cannot bind socket: {err}"));
                    fail_start(service, &cgroups, name, now, None);
                }
            }
            return;
        }

        // Timer units schedule deadlines in the event loop instead of spawning
        // a process (I-003).
        if service.unit.is_timer() {
            if matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting
            ) {
                return;
            }
            let Some(timer) = service.unit.timer.clone() else {
                log::error(format_args!("{name}: missing [Timer] configuration"));
                fail_start(service, &cgroups, name, now, None);
                return;
            };
            service.start_limiter.record(now);
            service.stop_requested = false;
            service.last_exit = None;
            service.last_exit_at = None;
            service.start_deadline = None;
            service.activation_started_at = Some(now);
            service.started_at = Some(now);
            service.started_once = true;
            service.timer_boot_fired = false;
            service.timer_startup_fired = false;
            service.timer_last_trigger = None;
            service.timer_next_trigger =
                compute_timer_deadline(&timer, self.started_at, now, false, false, None);
            record_activation_done(service, now);
            set_state(service, ServiceState::Running);
            return;
        }

        // Evaluate ConditionPathExists= preconditions before starting.
        if let Some(reason) = failed_path_condition(&service.unit) {
            log::info(format_args!("{name}: skipped ({reason})"));
            service.condition_skipped = true;
            service.last_reason = Some(format!("skipped: {reason}"));
            service.start_deadline = None;
            service.restart_deadline = None;
            return;
        }
        if !service.unit.unit.condition_path_exists.is_empty()
            || !service.unit.unit.condition_path_is_directory.is_empty()
        {
            log::debug(format_args!("{name}: path conditions satisfied"));
        }
        service.condition_skipped = false;

        if !service.start_limiter.can_start(now) {
            let count = service.start_limiter.recent_count(now);
            let interval = service.start_limiter.interval();
            let msg = format!(
                "start limit reached ({count} starts in {})",
                format_interval(interval)
            );
            log::error(format_args!(
                "start limit reached for {name}: {count} starts within {}; giving up",
                format_interval(interval)
            ));
            service.last_reason = Some(msg);
            set_state(service, ServiceState::Failed);
            service.restart_deadline = None;
            return;
        }

        // Create the per-unit cgroup before spawning.
        let cgroup_dir = match &cgroups {
            Some(cg) => match cg.prepare_unit(name) {
                Ok(dir) => {
                    service.cgroup_dir = Some(dir.clone());
                    Some(dir)
                }
                Err(err) => {
                    log::error(format_args!("{name}: cannot prepare cgroup: {err}"));
                    service.start_limiter.record(now);
                    fail_start(service, &cgroups, name, now, None);
                    return;
                }
            },
            None => None,
        };
        let procs_path = cgroup_dir.as_ref().map(|dir| dir.join("cgroup.procs"));

        let unit = service.unit.clone();
        let identity = match users::resolve_identity(
            unit.service.user.as_deref(),
            unit.service.group.as_deref(),
        ) {
            Ok(identity) => identity,
            Err(err) => {
                log::error(format_args!("{name}: {err}"));
                service.start_limiter.record(now);
                fail_start(service, &cgroups, name, now, None);
                return;
            }
        };

        service.start_limiter.record(now);
        service.stop_requested = false;
        service.last_exit = None;
        service.last_exit_at = None;
        rt.logs.clear_recent(name);
        service.pending_exec.clear();
        service.pre_index = 0;
        service.pre_pid = None;
        service.stop_exec_index = 0;
        service.stop_exec_pid = None;
        service.stop_post_index = 0;
        service.stop_post_pid = None;
        service.stop_phase = None;
        service.restart_after_stop = false;
        service.pidfile_wait = None;
        service.process_group = None;
        service.start_deadline = service.start_timeout().and_then(|t| now.checked_add(t));
        service.activation_started_at = Some(now);
        service.identity = identity.clone();
        service.env = unit.service.environment.clone();
        set_state(service, ServiceState::Starting);

        // Prepare RuntimeDirectory= / StateDirectory= / CacheDirectory= / LogsDirectory=.
        if let Err(err) = prepare_unit_directories(&unit, &dir_roots, &identity, &mut service.env) {
            log::error(format_args!("{name}: {err}"));
            service.start_limiter.record(now);
            fail_start(service, &cgroups, name, now, None);
            return;
        }

        // Type=notify gets a per-unit Unix datagram socket exported as
        // NOTIFY_SOCKET.
        if unit.service.service_type == ServiceType::Notify {
            match rt.notify.register(&rt.epoll, name) {
                Ok(path) => {
                    service
                        .env
                        .insert("NOTIFY_SOCKET".to_string(), path.display().to_string());
                }
                Err(err) => {
                    log::error(format_args!("{name}: cannot create NOTIFY_SOCKET: {err}"));
                    service.start_limiter.record(now);
                    fail_start(service, &cgroups, name, now, None);
                    return;
                }
            }
        }

        // Spawn the first ExecStartPre= command, if any. It runs async and the
        // event loop advances to the next hook / main exec on its exit.
        if let Some(pre) = unit.service.exec_start_pre.first() {
            let env = service.env.clone();
            let identity = service.identity.clone();
            let label = format!("{name} (ExecStartPre)");
            let sandbox = match sandbox_for_unit(&unit, &dir_roots, self.mode) {
                Ok(s) => s,
                Err(err) => {
                    log::error(format_args!("{name}: invalid sandbox config: {err}"));
                    let _ = rt.notify.unregister(&rt.epoll, name);
                    fail_start(service, &cgroups, name, now, None);
                    return;
                }
            };
            match spawn_captured(
                name,
                &label,
                pre,
                &unit,
                procs_path.as_deref(),
                &env,
                &identity,
                sandbox.as_ref(),
                rt,
            ) {
                Ok(pid) => {
                    service.pre_pid = Some(pid);
                    log::info(format_args!("{name}: started ExecStartPre (pid {pid})"));
                }
                Err(err) => {
                    log::error(format_args!("{name}: ExecStartPre failed to spawn: {err}"));
                    let _ = rt.notify.unregister(&rt.epoll, name);
                    fail_start(service, &cgroups, name, now, None);
                }
            }
        } else {
            self.spawn_main_service(name, rt, now);
        }
    }

    /// Spawn the first main `ExecStart=` line for a unit whose hooks are done.
    fn spawn_main_service(&mut self, name: &str, rt: &mut Runtime, now: Instant) {
        let (unit, procs_path, env, identity) = {
            let Some(service) = self.services.get(name) else {
                log::warn(format_args!(
                    "{name}: missing from supervisor in spawn_main_service"
                ));
                return;
            };
            (
                service.unit.clone(),
                service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
                service.env.clone(),
                service.identity.clone(),
            )
        };
        if unit.service.exec_start.is_empty() {
            log::error(format_args!("{name}: no ExecStart= defined"));
            let _ = rt.notify.unregister(&rt.epoll, name);
            self.fail_start(name, rt, now, None);
            return;
        }
        if unit.service.exec_start.len() > 1 && unit.service.service_type != ServiceType::Oneshot {
            log::warn(format_args!(
                "{name}: multiple ExecStart= lines; only the first is used for Type={}",
                unit.service.service_type
            ));
        }
        let main_cmd = unit.service.exec_start[0].clone();
        let (listen_fds, listen_fd_names) = rt.sockets.fds_for_service(&rt.epoll, name);
        let fd_names_opt = if listen_fd_names.is_empty() {
            None
        } else {
            Some(listen_fd_names.as_str())
        };

        let sandbox = match sandbox_for_unit(&unit, &self.dir_roots, self.mode) {
            Ok(s) => s,
            Err(err) => {
                log::error(format_args!("{name}: invalid sandbox config: {err}"));
                let _ = rt.notify.unregister(&rt.epoll, name);
                self.fail_start(name, rt, now, None);
                return;
            }
        };
        match spawn_captured_with_fds(
            name,
            name,
            &main_cmd,
            &unit,
            procs_path.as_deref(),
            &env,
            &identity,
            &listen_fds,
            fd_names_opt,
            sandbox.as_ref(),
            rt,
        ) {
            Ok(pid) => {
                let cgroups = self.cgroups.clone();
                let Some(service) = self.services.get_mut(name) else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor after spawning main (pid {pid})"
                    ));
                    return;
                };
                service.pid = Some(pid);
                service.process_group = Some(pid);
                service.started_at = Some(now);
                service.started_once = true;
                service.restart_deadline = None;
                service.pending_exec = if service.unit.service.service_type == ServiceType::Oneshot
                {
                    unit.service.exec_start[1..].iter().cloned().collect()
                } else {
                    VecDeque::new()
                };
                let cgroup_label = service
                    .cgroup_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "none".to_string());
                log::info(format_args!(
                    "started {name} (pid {pid}, cgroup={cgroup_label})"
                ));
                if log::is_debug() {
                    let argv = unit
                        .service
                        .exec_start
                        .first()
                        .map(|e| e.argv.join(" "))
                        .unwrap_or_default();
                    log::debug(format_args!(
                        "{name}: exec=\"{argv}\" type={:?} protect_system={:?} protect_home={:?} private_tmp={} private_devices={}",
                        unit.service.service_type,
                        unit.service.protect_system,
                        unit.service.protect_home,
                        unit.service.private_tmp,
                        unit.service.private_devices
                    ));
                }
                let _ = cgroups; // cgroups drop is cheap
                match unit.service.service_type {
                    ServiceType::Notify => {
                        // Stay in Starting until READY=1.
                        log::info(format_args!("{name}: waiting for READY=1 on NOTIFY_SOCKET"));
                    }
                    ServiceType::Forking => {
                        set_state(service, ServiceState::Running);
                        service.start_deadline = None;
                        log::warn(format_args!(
                            "{name}: Type=forking readiness approximated by parent exit (Milestone 4)"
                        ));
                    }
                    ServiceType::Simple => {
                        set_state(service, ServiceState::Running);
                        service.start_deadline = None;
                        record_activation_done(service, Instant::now());
                    }
                    ServiceType::Oneshot => {
                        set_state(service, ServiceState::Running);
                    }
                }
            }
            Err(err) => {
                log::error(format_args!("{name}: failed to spawn ExecStart: {err}"));
                let _ = rt.notify.unregister(&rt.epoll, name);
                self.fail_start(name, rt, now, None);
            }
        }
    }

    fn fail_start(&mut self, name: &str, rt: &mut Runtime, now: Instant, exit: Option<ChildExit>) {
        let cgroups = self.cgroups.clone();
        let _ = rt.notify.unregister(&rt.epoll, name);
        rt.sockets.rearm_for_service(&rt.epoll, name);
        if let Some(cg) = &cgroups {
            let _ = cg.remove_unit(name);
        }
        let Some(service) = self.services.get_mut(name) else {
            log::warn(format_args!(
                "{name}: missing from supervisor in fail_start"
            ));
            return;
        };
        service.cgroup_dir = None;
        service.process_group = None;
        service.pending_exec.clear();
        service.pre_pid = None;
        service.start_deadline = None;
        service.pidfile_wait = None;
        service.stop_phase = None;
        service.stop_exec_pid = None;
        service.last_exit = exit;
        service.last_exit_at = Some(now);
        handle_service_exit(service, now, false);
    }

    /// Begin an asynchronous stop for `name`.
    pub fn begin_stop(&mut self, name: &str, rt: &mut Runtime, grace: Duration, now: Instant) {
        let cgroups = self.cgroups.clone();
        let Some(service) = self.services.get_mut(name) else {
            return;
        };

        service.stop_requested = true;
        service.restart_deadline = None;
        service.pending_exec.clear();
        service.start_deadline = None;
        service.pidfile_wait = None;

        // Socket units simply close/unlink their listening sockets.
        if service.unit.is_socket() {
            rt.sockets.deactivate(&rt.epoll, name);
            if matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting
            ) {
                set_state(service, ServiceState::Stopping);
            }
            let _ = self.finalize_stop(name, rt, now, true);
            return;
        }

        // Timer units clear their pending deadline and stop immediately.
        if service.unit.is_timer() {
            service.timer_next_trigger = None;
            if matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting
            ) {
                set_state(service, ServiceState::Stopping);
            }
            let _ = self.finalize_stop(name, rt, now, true);
            return;
        }

        // A repeated stop must not discard an ExecStop/ExecStopPost hook or kill
        // deadline that is already in progress.
        if service.stop_phase.is_some()
            || service.stop_exec_pid.is_some()
            || service.stop_post_pid.is_some()
        {
            return;
        }

        // Cancel any in-flight ExecStartPre hook; it will be killed below via cgroup.
        let had_pre_pid = service.pre_pid.is_some();
        if let Some(pid) = service.pre_pid.take() {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }

        let cgroup_pids = match &cgroups {
            Some(cg) => match cg.pids_checked(name) {
                Ok(pids) => pids.len(),
                Err(err) => {
                    log::warn(format_args!(
                        "{name}: cannot inspect cgroup during stop: {err}"
                    ));
                    1
                }
            },
            None => 0,
        };
        let has_processes = service.pid.is_some()
            || service.process_group.is_some()
            || cgroup_pids > 0
            || had_pre_pid;

        let was_running = service.state == ServiceState::Running;
        let run_exec_stop_without_pid = !service.unit.service.exec_stop.is_empty()
            && service.pid.is_none()
            && was_running
            && service.unit.service.remain_after_exit;
        if matches!(
            service.state,
            ServiceState::Running | ServiceState::Starting
        ) {
            set_state(service, ServiceState::Stopping);
        }
        if !has_processes && !run_exec_stop_without_pid {
            let _ = self.finalize_stop(name, rt, now, true);
            return;
        }
        service.stop_exec_index = 0;
        service.stop_exec_pid = None;
        service.stop_post_index = 0;
        service.stop_post_pid = None;
        service.stop_phase = None;

        let unit = service.unit.clone();
        if !unit.service.exec_stop.is_empty()
            && (service.pid.is_some() || run_exec_stop_without_pid)
        {
            let mut cmd = unit.service.exec_stop[0].clone();
            if let Some(pid) = service.pid {
                cmd.with_main_pid(pid);
            }
            let procs_path = service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs"));
            let env = unit.service.environment.clone();
            // Stop hooks run with the identity established at start, never
            // with the supervisor's (root) identity after a lookup failure.
            let identity = service.identity.clone();
            let label = format!("{name} (ExecStop)");
            match spawn_captured(
                name,
                &label,
                &cmd,
                &unit,
                procs_path.as_deref(),
                &env,
                &identity,
                None,
                rt,
            ) {
                Ok(pid) => {
                    if let Some(service) = self.services.get_mut(name) {
                        service.stop_exec_pid = Some(pid);
                        let timeout = service.stop_timeout(grace);
                        service.stop_phase = Some(StopPhase::ExecStop {
                            deadline: now
                                .checked_add(timeout)
                                .or_else(|| now.checked_add(Duration::from_secs(60)))
                                .unwrap_or(now),
                        });
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor after spawning ExecStop (pid {pid})"
                        ));
                    }
                    log::info(format_args!("{name}: started ExecStop (pid {pid})"));
                    return;
                }
                Err(err) => {
                    log::warn(format_args!("{name}: ExecStop failed to spawn: {err}"));
                }
            }
        }

        self.enter_terminate_phase(name, rt, grace, now);
    }

    fn enter_terminate_phase(
        &mut self,
        name: &str,
        rt: &mut Runtime,
        grace: Duration,
        now: Instant,
    ) {
        let cgroups = self.cgroups.clone();
        let mut pids: BTreeSet<i32> = BTreeSet::new();
        if let Some(cg) = &cgroups {
            match cg.pids_checked(name) {
                Ok(found) => pids.extend(found),
                Err(err) => log::warn(format_args!("{name}: cannot list cgroup pids: {err}")),
            }
        }
        let main_pid = self.services.get(name).and_then(|s| s.pid);
        if let Some(pid) = main_pid {
            pids.insert(pid as i32);
        }
        if !pids.is_empty() {
            log::info(format_args!(
                "stopping {name}: sending SIGTERM to {} process(es)",
                pids.len()
            ));
            for pid in &pids {
                unsafe {
                    libc::kill(*pid, libc::SIGTERM);
                }
            }
        }
        if cgroups.is_none()
            && let Some(pgid) = self.services.get(name).and_then(|s| s.process_group)
            && pgid > 1
        {
            let _ = unsafe { libc::kill(-(pgid as i32), libc::SIGTERM) };
        }
        let Some(service) = self.services.get_mut(name) else {
            log::warn(format_args!(
                "{name}: missing from supervisor in enter_terminate_phase"
            ));
            return;
        };
        let timeout = service.stop_timeout(grace);
        service.stop_phase = Some(StopPhase::Terminate {
            deadline: now
                .checked_add(timeout)
                .or_else(|| now.checked_add(Duration::from_secs(60)))
                .unwrap_or(now),
        });
        if pids.is_empty() {
            self.advance_stop(name, rt, now, grace);
        }
    }

    fn advance_stops(&mut self, rt: &mut Runtime, now: Instant, grace: Duration) {
        let names: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| service.stop_requested && service.stop_phase.is_some())
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            self.advance_stop(&name, rt, now, grace);
        }
    }

    fn service_processes_gone(&self, name: &str) -> bool {
        match &self.cgroups {
            Some(cg) => match cg.has_processes(name) {
                Ok(populated) => !populated,
                Err(err) => {
                    log::warn(format_args!("{name}: cannot inspect cgroup: {err}"));
                    false
                }
            },
            None => {
                let service = self.services.get(name);
                service.is_none_or(|s| {
                    s.pid.is_none() && s.process_group.is_none_or(|pgid| !pgid_alive(pgid))
                })
            }
        }
    }

    fn kill_cgroup_processes(&self, name: &str) -> bool {
        let Some(cg) = &self.cgroups else {
            return true;
        };
        match cg.has_processes(name) {
            Ok(false) => true,
            Ok(true) => match cg.kill_unit(name) {
                Ok(()) => {
                    log::info(format_args!("sent cgroup.kill to {name}"));
                    true
                }
                Err(err) => {
                    log::error(format_args!("{name}: cgroup.kill failed: {err}"));
                    false
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err) => {
                log::warn(format_args!("{name}: cgroup status failed: {err}"));
                false
            }
        }
    }

    fn advance_stop(&mut self, name: &str, rt: &mut Runtime, now: Instant, grace: Duration) {
        let cgroups = self.cgroups.clone();
        let Some(service) = self.services.get(name) else {
            return;
        };
        if let Some(exec_pid) = service.stop_exec_pid {
            if let Some(StopPhase::ExecStop { deadline }) = service.stop_phase
                && now >= deadline
            {
                log::warn(format_args!(
                    "{name}: ExecStop timed out; killing pid {exec_pid}"
                ));
                unsafe {
                    libc::kill(exec_pid as i32, libc::SIGKILL);
                }
                if let Some(service) = self.services.get_mut(name) {
                    service.stop_exec_pid = None;
                } else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor after ExecStop timeout"
                    ));
                }
                self.enter_terminate_phase(name, rt, grace, now);
            }
            return;
        }
        if let Some(post_pid) = service.stop_post_pid {
            if let Some(StopPhase::ExecStopPost { deadline }) = service.stop_phase
                && now >= deadline
            {
                log::warn(format_args!(
                    "{name}: ExecStopPost timed out; killing pid {post_pid}"
                ));
                unsafe {
                    libc::kill(post_pid as i32, libc::SIGKILL);
                }
                if let Some(service) = self.services.get_mut(name) {
                    service.stop_post_pid = None;
                } else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor after ExecStopPost timeout"
                    ));
                }
                self.finish_stop(name, rt, now);
            }
            return;
        }
        let phase = match service.stop_phase {
            Some(phase) => phase,
            None => return,
        };
        let processes_gone = self.service_processes_gone(name);
        let main_gone = service.pid.is_none();

        match phase {
            StopPhase::ExecStop { .. } => {
                self.enter_terminate_phase(name, rt, grace, now);
            }
            StopPhase::ExecStopPost { .. } => {
                self.finish_stop(name, rt, now);
            }
            StopPhase::Terminate { deadline } => {
                if processes_gone && main_gone {
                    let _ = self.finalize_stop(name, rt, now, true);
                    return;
                }
                if now >= deadline {
                    if !processes_gone && let Some(cg) = &cgroups {
                        let remaining = cg.pids_checked(name).unwrap_or_default();
                        match cg.kill_unit(name) {
                            Ok(()) => log::info(format_args!(
                                "sent cgroup.kill to {name} ({} remaining process(es))",
                                remaining.len()
                            )),
                            Err(err) => {
                                log::error(format_args!("{name}: cgroup.kill failed: {err}"))
                            }
                        }
                    }
                    if let Some(pid) = self.services.get(name).and_then(|s| s.pid) {
                        log::warn(format_args!("{name}: sending SIGKILL to pid {pid}"));
                        unsafe {
                            libc::kill(pid as i32, libc::SIGKILL);
                        }
                    }
                    if cgroups.is_none()
                        && let Some(pgid) = self.services.get(name).and_then(|s| s.process_group)
                        && pgid > 1
                    {
                        log::warn(format_args!(
                            "{name}: sending SIGKILL to process group {pgid}"
                        ));
                        let _ = unsafe { libc::kill(-(pgid as i32), libc::SIGKILL) };
                    }
                    if let Some(service) = self.services.get_mut(name) {
                        service.stop_phase = Some(StopPhase::Kill {
                            deadline: now + Duration::from_secs(1),
                        });
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor entering Kill phase"
                        ));
                    }
                }
            }
            StopPhase::Kill { deadline } => {
                if processes_gone && main_gone {
                    let _ = self.finalize_stop(name, rt, now, true);
                    return;
                }
                if now >= deadline {
                    log::warn(format_args!(
                        "{name}: stop timeout reached with processes still alive"
                    ));
                    if self.finalize_stop(name, rt, now, true) {
                        return;
                    }
                    if let Some(service) = self.services.get_mut(name) {
                        service.stop_phase = Some(StopPhase::Kill {
                            deadline: now + Duration::from_secs(1),
                        });
                    }
                }
            }
        }
    }

    fn spawn_next_stop_post(&mut self, name: &str, rt: &mut Runtime, now: Instant) -> bool {
        loop {
            let (unit, index, env, identity, timeout) = {
                let Some(service) = self.services.get(name) else {
                    return false;
                };
                (
                    service.unit.clone(),
                    service.stop_post_index,
                    service.unit.service.environment.clone(),
                    service.identity.clone(),
                    service.stop_timeout(rt.stop_grace),
                )
            };
            let Some(cmd) = unit.service.exec_stop_post.get(index) else {
                return false;
            };
            let label = format!("{name} (ExecStopPost)");
            match spawn_captured(name, &label, cmd, &unit, None, &env, &identity, None, rt) {
                Ok(pid) => {
                    if let Some(service) = self.services.get_mut(name) {
                        service.stop_post_pid = Some(pid);
                        service.stop_phase = Some(StopPhase::ExecStopPost {
                            deadline: now
                                .checked_add(timeout)
                                .or_else(|| now.checked_add(Duration::from_secs(60)))
                                .unwrap_or(now),
                        });
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor after spawning ExecStopPost (pid {pid})"
                        ));
                    }
                    log::info(format_args!("{name}: started ExecStopPost (pid {pid})"));
                    return true;
                }
                Err(err) => {
                    log::warn(format_args!("{name}: ExecStopPost failed to spawn: {err}"));
                    if let Some(service) = self.services.get_mut(name) {
                        service.stop_post_index = index + 1;
                    } else {
                        log::warn(format_args!(
                            "{name}: missing from supervisor advancing ExecStopPost"
                        ));
                        return false;
                    }
                }
            }
        }
    }

    fn finalize_stop(
        &mut self,
        name: &str,
        rt: &mut Runtime,
        now: Instant,
        allow_post: bool,
    ) -> bool {
        let cgroups = self.cgroups.clone();
        if !self.kill_cgroup_processes(name) {
            if let Some(service) = self.services.get_mut(name) {
                service.stop_phase = Some(StopPhase::Kill {
                    deadline: now + Duration::from_secs(1),
                });
            }
            return false;
        }
        if cgroups.is_none() {
            let pgid = self.services.get(name).and_then(|s| s.process_group);
            if let Some(pgid) = pgid
                && pgid_alive(pgid)
            {
                let _ = unsafe { libc::kill(-(pgid as i32), libc::SIGKILL) };
                if let Some(service) = self.services.get_mut(name) {
                    service.stop_phase = Some(StopPhase::Kill {
                        deadline: now + Duration::from_secs(1),
                    });
                }
                return false;
            }
        }
        let mut cgroup_removed = true;
        if let Some(cg) = &cgroups {
            match cg.remove_unit(name) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    log::warn(format_args!("{name}: cannot remove cgroup yet: {err}"));
                    cgroup_removed = false;
                }
            }
        }
        let _ = rt.notify.unregister(&rt.epoll, name);
        rt.sockets.rearm_for_service(&rt.epoll, name);
        if cgroup_removed && let Some(service) = self.services.get_mut(name) {
            service.cgroup_dir = None;
        }
        if let Some(service) = self.services.get_mut(name) {
            service.process_group = None;
        }
        if allow_post
            && self.services.get(name).is_some_and(|s| {
                !s.unit.service.exec_stop_post.is_empty()
                    && s.stop_post_pid.is_none()
                    && s.stop_post_index == 0
            })
            && self.spawn_next_stop_post(name, rt, now)
        {
            return false;
        }
        self.finish_stop(name, rt, now);
        true
    }

    fn finish_stop(&mut self, name: &str, rt: &mut Runtime, now: Instant) {
        let (restart, pending_reload) = {
            let Some(service) = self.services.get_mut(name) else {
                log::warn(format_args!(
                    "{name}: missing from supervisor in finish_stop"
                ));
                return;
            };
            service.stop_phase = None;
            service.stop_exec_pid = None;
            service.stop_exec_index = 0;
            service.stop_post_pid = None;
            service.stop_post_index = 0;
            service.reload_pid = None;
            service.reload_index = 0;
            service.pre_pid = None;
            service.start_deadline = None;
            service.pidfile_wait = None;
            service.pending_exec.clear();
            if service.state != ServiceState::Stopped && service.state != ServiceState::Failed {
                set_state(service, ServiceState::Stopped);
            }
            let restart = service.restart_after_stop && !self.shutting_down;
            service.restart_after_stop = false;
            let pending_reload = service.pending_reload.take();
            (restart, pending_reload)
        };
        if restart {
            if let Some(staged) = pending_reload
                && let Err(err) = self.apply_unit_reload(staged)
            {
                log::error(format_args!(
                    "{name}: keeping previous definition after reload error: {err}"
                ));
            }
            let closure = self.collect_start_closure(name);
            for dep in closure {
                if let Some(service) = self.services.get_mut(&dep) {
                    service.stop_requested = false;
                    service.restart_deadline = None;
                    if service.state == ServiceState::Failed
                        && service.pid.is_none()
                        && service.pre_pid.is_none()
                        && service.stop_phase.is_none()
                    {
                        set_state(service, ServiceState::Stopped);
                    }
                }
                self.pending_starts.insert(dep);
            }
            self.advance_starts(rt, now);
        }
    }

    /// Fire active `.timer` units whose monotonic deadline has passed (I-003).
    fn check_unit_timers(&mut self, rt: &mut Runtime, now: Instant) {
        let due: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| {
                service.unit.is_timer()
                    && service.state == ServiceState::Running
                    && !service.stop_requested
                    && service.timer_next_trigger.is_some_and(|d| d <= now)
            })
            .map(|(name, _)| name.clone())
            .collect();

        let boot_at = self.started_at;
        let mut need_advance = false;
        for timer_name in due {
            let (target, on_unit_active) = {
                let Some(service) = self.services.get_mut(&timer_name) else {
                    continue;
                };
                let Some(timer) = service.unit.timer.clone() else {
                    service.timer_next_trigger = None;
                    continue;
                };
                let activated_at = service.started_at.unwrap_or(now);
                if !service.timer_boot_fired
                    && timer
                        .on_boot_sec
                        .and_then(|d| boot_at.checked_add(d))
                        .is_some_and(|d| d <= now)
                {
                    service.timer_boot_fired = true;
                }
                if !service.timer_startup_fired
                    && timer
                        .on_startup_sec
                        .and_then(|d| activated_at.checked_add(d))
                        .is_some_and(|d| d <= now)
                {
                    service.timer_startup_fired = true;
                }
                // Advance repeating schedules from `now` so a missed deadline
                // can never cause an epoll busy loop.
                if timer.on_unit_active_sec.is_some_and(|d| !d.is_zero()) {
                    service.timer_last_trigger = Some(now);
                }
                service.timer_next_trigger = compute_timer_deadline(
                    &timer,
                    boot_at,
                    activated_at,
                    service.timer_boot_fired,
                    service.timer_startup_fired,
                    service.timer_last_trigger,
                );
                (timer.target_unit(&timer_name), timer.on_unit_active_sec)
            };

            if let Err(err) = self.ensure_unit_loaded(&target) {
                log::error(format_args!(
                    "{timer_name}: cannot load target {target}: {err}"
                ));
                if on_unit_active.is_none()
                    && let Some(service) = self.services.get_mut(&timer_name)
                    && service.timer_next_trigger.is_none()
                {
                    service.last_exit = None;
                    service.last_exit_at = Some(now);
                }
                continue;
            }

            let busy = self.pending_starts.contains(&target)
                || self.services.get(&target).is_some_and(|s| {
                    matches!(
                        s.state,
                        ServiceState::Starting | ServiceState::Running | ServiceState::Stopping
                    )
                });
            if busy {
                log::info(format_args!(
                    "{timer_name}: target {target} already active; skipping trigger"
                ));
            } else {
                log::info(format_args!("{timer_name}: triggering {target}"));
                if let Some(s) = self.services.get_mut(&target) {
                    s.stop_requested = false;
                }
                self.pending_starts.insert(target);
                need_advance = true;
            }
        }
        if need_advance {
            self.advance_starts(rt, now);
        }
    }

    /// Periodic housekeeping: cgroup checks, stop progress, start timeouts.
    pub fn check_timers(&mut self, rt: &mut Runtime, now: Instant) {
        self.check_cgroups(rt, now);

        let grace = rt.stop_grace;
        self.advance_stops(rt, now, grace);

        if !self.shutting_down {
            self.check_unit_timers(rt, now);
        }

        let due_pidfiles: Vec<(String, String)> = self
            .services
            .iter()
            .filter_map(|(name, service)| {
                service
                    .pidfile_wait
                    .as_ref()
                    .filter(|wait| wait.deadline <= now)
                    .map(|wait| (name.clone(), wait.path.clone()))
            })
            .collect();
        for (name, pid_file) in due_pidfiles {
            let remaining = self
                .services
                .get(&name)
                .and_then(|service| service.pidfile_wait.as_ref())
                .map(|wait| wait.attempts_left)
                .unwrap_or(1);
            self.check_forking_pidfile(&name, &pid_file, remaining, rt, now);
        }

        // Retry removal of empty cgroup directories left behind by EBUSY.
        let stale: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| {
                matches!(service.state, ServiceState::Stopped | ServiceState::Failed)
                    && service.cgroup_dir.is_some()
                    && service.pid.is_none()
                    && service.pre_pid.is_none()
                    && service.stop_phase.is_none()
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in stale {
            if let Some(cg) = &self.cgroups {
                match cg.has_processes(&name) {
                    Ok(false) => {}
                    Ok(true) => match cg.kill_unit(&name) {
                        Ok(()) => log::info(format_args!(
                            "sent cgroup.kill to {name} (stale cgroup cleanup)"
                        )),
                        Err(err) => {
                            log::warn(format_args!("{name}: stale cgroup.kill failed: {err}"));
                            continue;
                        }
                    },
                    Err(err) => {
                        log::warn(format_args!("{name}: cannot inspect stale cgroup: {err}"));
                        continue;
                    }
                }
                match cg.remove_unit(&name) {
                    Ok(()) => {
                        if let Some(service) = self.services.get_mut(&name) {
                            service.cgroup_dir = None;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        if let Some(service) = self.services.get_mut(&name) {
                            service.cgroup_dir = None;
                        }
                    }
                    Err(err) => {
                        log::warn(format_args!("{name}: cannot remove cgroup yet: {err}"));
                    }
                }
            }
        }

        // Enforce TimeoutStartSec for services still activating.
        let expired: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| {
                service.start_deadline.is_some_and(|d| d <= now)
                    && !matches!(service.state, ServiceState::Stopped | ServiceState::Failed)
                    && service.stop_phase.is_none()
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in expired {
            let (timeout_ms, pid, pre_pid) = {
                let Some(service) = self.services.get(&name) else {
                    log::warn(format_args!(
                        "{name}: missing from supervisor checking start timeout"
                    ));
                    continue;
                };
                (
                    service
                        .start_timeout()
                        .unwrap_or(DEFAULT_TIMEOUT_START)
                        .as_millis(),
                    service.pid,
                    service.pre_pid,
                )
            };
            log::error(format_args!(
                "start timed out for {name} after {timeout_ms}ms"
            ));
            let pids: Vec<u32> = [pid, pre_pid].into_iter().flatten().collect();
            if let Some(cg) = &self.cgroups
                && !cg.pids(&name).is_empty()
            {
                let _ = cg.kill_unit(&name);
            }
            for p in pids {
                unsafe {
                    libc::kill(p as i32, libc::SIGKILL);
                }
            }
            let _ = rt.notify.unregister(&rt.epoll, &name);
            rt.sockets.rearm_for_service(&rt.epoll, &name);
            if let Some(cg) = &self.cgroups {
                let _ = cg.remove_unit(&name);
            }
            let Some(service) = self.services.get_mut(&name) else {
                log::warn(format_args!(
                    "{name}: missing from supervisor failing timed-out start"
                ));
                continue;
            };
            service.pid = None;
            service.pre_pid = None;
            service.cgroup_dir = None;
            service.start_deadline = None;
            service.pending_exec.clear();
            handle_service_exit(service, now, false);
        }
    }

    /// Check for `Type=forking` units whose cgroup became empty or whose
    /// tracked daemon PID vanished without a direct `waitpid` event.
    fn check_cgroups(&mut self, rt: &mut Runtime, now: Instant) {
        let Some(cgroups) = self.cgroups.clone() else {
            return;
        };
        let candidates: Vec<(String, Option<u32>, bool)> = self
            .services
            .iter()
            .filter(|(_, service)| {
                service.state == ServiceState::Running
                    && service.pre_pid.is_none()
                    && service.stop_phase.is_none()
                    && service.cgroup_dir.is_some()
                    && (service.pid.is_none()
                        || service.unit.service.service_type == ServiceType::Forking)
            })
            .map(|(name, service)| {
                (
                    name.clone(),
                    service.pid,
                    service.unit.service.service_type == ServiceType::Forking,
                )
            })
            .collect();
        for (name, tracked_pid, is_forking) in candidates {
            let pid_dead = tracked_pid.is_some_and(|p| unsafe { libc::kill(p as i32, 0) != 0 });
            let empty = cgroups.is_populated(&name) == Some(false);
            if !(empty || (is_forking && pid_dead)) {
                continue;
            }
            if is_forking && pid_dead && !empty {
                // Tracked main PID disappeared while helpers remain in cgroup;
                // clear the stale PID and keep watching the cgroup.
                if let Some(service) = self.services.get_mut(&name) {
                    service.pid = None;
                }
                log::warn(format_args!(
                    "{name}: tracked forking pid vanished; continuing cgroup tracking"
                ));
                continue;
            }
            let Some(service) = self.services.get_mut(&name) else {
                continue;
            };
            if service.state != ServiceState::Running {
                continue;
            }
            service.pid = None;
            log::info(format_args!(
                "{name}: cgroup is empty; forking service exited"
            ));
            handle_service_exit(service, now, true);
            let _ = rt.notify.unregister(&rt.epoll, &name);
            rt.sockets.rearm_for_service(&rt.epoll, &name);
            let _ = cgroups.remove_unit(&name);
            service.cgroup_dir = None;
        }
    }
}

/// Build a sandboxing plan for `unit`, automatically whitelisting its
/// managed `RuntimeDirectory=`/`StateDirectory=`/`CacheDirectory=`/`LogsDirectory=`.
fn sandbox_for_unit(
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
fn spawn_captured(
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
fn spawn_captured_with_fds(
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

/// Reap all children, log their exit, and dispatch to the supervisor.
pub fn reap_and_dispatch(mut supervisor: Option<&mut Supervisor>, rt: &mut Runtime, now: Instant) {
    let reaped = rt.children.reap_all();
    for child in reaped {
        log::info(format_args!("{}", child.describe()));
        if let Some(sup) = supervisor.as_deref_mut() {
            sup.on_child_exit(child.pid, child.exit, now, rt);
        }
    }
}

/// Apply a state transition, logging the change.
pub fn set_state(service: &mut Service, next: ServiceState) {
    if service.state == next {
        return;
    }
    let previous = service.state;
    match previous.transition(next) {
        Ok(new_state) => {
            log::info(format_args!(
                "{}: state {} -> {}",
                service.unit.name, previous, new_state
            ));
            service.state = new_state;
            crate::events::record(
                &service.unit.name,
                state_token(previous),
                state_token(new_state),
                service.last_reason.as_deref(),
            );
        }
        Err(err) => {
            log::warn(format_args!("{}: {err}", service.unit.name));
            service.state = next;
            crate::events::record(
                &service.unit.name,
                state_token(previous),
                state_token(next),
                service.last_reason.as_deref(),
            );
        }
    }
}

fn state_token(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Stopped => "stopped",
        ServiceState::Starting => "starting",
        ServiceState::Running => "running",
        ServiceState::Stopping => "stopping",
        ServiceState::Failed => "failed",
    }
}

/// Handle the exit (or failed start) of a service's main process: apply
/// restart policy with exponential backoff, or move to Stopped/Failed.
fn handle_service_exit(service: &mut Service, now: Instant, successful: bool) {
    let name = service.unit.name.clone();
    service.start_deadline = None;
    let uptime = service
        .started_at
        .take()
        .map(|t| now.saturating_duration_since(t))
        .unwrap_or(Duration::ZERO);

    let should_restart = match service.unit.service.restart {
        runix_core::units::RestartPolicy::No => false,
        runix_core::units::RestartPolicy::Always => true,
        runix_core::units::RestartPolicy::OnFailure => !successful,
    };

    if should_restart {
        if uptime >= STABLE_UPTIME {
            service.consecutive_restarts = 0;
        }
        service.consecutive_restarts = service.consecutive_restarts.saturating_add(1);
        let delay = restart_delay(
            service.unit.service.restart_sec,
            service.consecutive_restarts,
        );
        if successful {
            if service.state == ServiceState::Running {
                set_state(service, ServiceState::Stopping);
            }
            set_state(service, ServiceState::Stopped);
        } else {
            set_state(service, ServiceState::Failed);
        }
        log::info(format_args!(
            "scheduling restart of {name} in {}ms (attempt {})",
            delay.as_millis(),
            service.consecutive_restarts
        ));
        let exit_desc = service
            .last_exit
            .map(|e| e.describe())
            .unwrap_or_else(|| "exited".to_string());
        service.last_reason = Some(format!(
            "{exit_desc}; restart scheduled in {}ms (attempt {})",
            delay.as_millis(),
            service.consecutive_restarts
        ));
        service.restart_deadline = Some(
            now.checked_add(delay)
                .unwrap_or_else(|| now + Duration::from_secs(1)),
        );
    } else if successful {
        if !service.stop_requested
            && service.unit.service.service_type == ServiceType::Oneshot
            && service.unit.service.remain_after_exit
        {
            set_state(service, ServiceState::Running);
            service.last_reason = Some("oneshot completed (RemainAfterExit)".to_string());
            log::info(format_args!("{name}: exited cleanly (RemainAfterExit)"));
            return;
        }
        if service.state == ServiceState::Running {
            set_state(service, ServiceState::Stopping);
        }
        set_state(service, ServiceState::Stopped);
        if service.last_reason.is_none() {
            if service.unit.service.service_type == ServiceType::Oneshot {
                service.last_reason = Some("oneshot completed cleanly".to_string());
            } else {
                service.last_reason = Some("exited cleanly".to_string());
            }
        }
        log::info(format_args!("{name}: stopped"));
    } else {
        let exit_desc = service
            .last_exit
            .map(|e| e.describe())
            .unwrap_or_else(|| "failed".to_string());
        service.last_reason = Some(exit_desc);
        set_state(service, ServiceState::Failed);
        log::error(format_args!("{name}: failed"));
    }
}

fn is_service_stopped_for_shutdown(service: &Service) -> bool {
    matches!(service.state, ServiceState::Stopped | ServiceState::Failed)
        && service.stop_phase.is_none()
        && service.stop_exec_pid.is_none()
        && service.stop_post_pid.is_none()
}

fn request_unit_name(unit: &str) -> Result<String, String> {
    let name = runix_core::units::normalize_unit_name(unit);
    if runix_core::units::valid_unit_name(&name) {
        Ok(name)
    } else {
        Err(format!("invalid unit name: {unit}"))
    }
}

/// Earliest pending deadline for a `.timer` unit, or `None` if all one-shot
/// triggers have fired and no repeating interval is configured.
fn compute_timer_deadline(
    timer: &runix_core::units::TimerSection,
    boot_at: Instant,
    activated_at: Instant,
    boot_fired: bool,
    startup_fired: bool,
    last_trigger: Option<Instant>,
) -> Option<Instant> {
    let mut best: Option<Instant> = None;
    let mut consider = |candidate: Option<Instant>| {
        if let Some(t) = candidate {
            best = Some(match best {
                Some(current) => current.min(t),
                None => t,
            });
        }
    };
    if !boot_fired {
        consider(timer.on_boot_sec.and_then(|d| boot_at.checked_add(d)));
    }
    if !startup_fired {
        consider(
            timer
                .on_startup_sec
                .and_then(|d| activated_at.checked_add(d)),
        );
    }
    if let Some(interval) = timer.on_unit_active_sec
        && !interval.is_zero()
    {
        if let Some(last) = last_trigger {
            consider(last.checked_add(interval));
        } else if timer.on_boot_sec.is_none() && timer.on_startup_sec.is_none() {
            consider(activated_at.checked_add(interval));
        }
    }
    best
}

/// True when `name` is a template unit without an instance (`foo@.service`,
/// `foo@.socket`, `foo@.timer`).
fn is_bare_template_name(name: &str) -> bool {
    name.ends_with("@.service") || name.ends_with("@.socket") || name.ends_with("@.timer")
}

/// If a D-Bus system service file under `dirs` maps `SystemdService=<unit>`
/// with a direct `Exec=` (not empty and not `/bin/false`), return its filename.
fn dbus_activated_by(unit: &str, dirs: &[PathBuf]) -> Option<String> {
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("service") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut matches_unit = false;
            let mut has_direct_exec = false;
            for raw in text.lines() {
                let line = raw.trim();
                if let Some(val) = line.strip_prefix("SystemdService=") {
                    if runix_core::units::normalize_unit_name(val.trim()) == unit {
                        matches_unit = true;
                    }
                } else if let Some(val) = line.strip_prefix("Exec=") {
                    let exec = val.trim();
                    if !exec.is_empty() && exec != "/bin/false" {
                        has_direct_exec = true;
                    }
                }
            }
            if matches_unit && has_direct_exec {
                return Some(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Log unit parse warnings. Unknown/ignored directives are sent at `info` so
/// they stay in `/run/runix/runix.log` without flooding `tty1` at
/// `runix.log_level=warn`; semantic mapping warnings remain at `warn`.
fn log_unit_warnings(name: &str, warnings: &[String]) {
    for warning in warnings {
        if warning.starts_with("ignored directive") {
            log::info(format_args!("{name}: {warning}"));
        } else {
            log::warn(format_args!("{name}: {warning}"));
        }
    }
}

type GraphState = (UnitGraph, Vec<String>, BTreeMap<String, Vec<String>>);

/// Apply implicit ordering, build the dependency graph, check for cycles, and
/// compute start order + predecessor map without mutating the supervisor.
fn build_graph_state(mut units: Vec<Unit>) -> Result<GraphState, String> {
    apply_implicit_dbus_ordering(&mut units);
    let graph = UnitGraph::from_units(units);
    let order = match graph.start_order() {
        Ok(order) => order,
        Err(GraphError::Cycle { path }) => {
            return Err(format!("dependency cycle: {}", path.join(" -> ")));
        }
    };
    let mut predecessors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (before, after) in graph.ordering_edges() {
        predecessors
            .entry(after.clone())
            .or_default()
            .push(before.clone());
    }
    Ok((graph, order, predecessors))
}

/// Automatically order `Type=dbus` units after the loaded system D-Bus bus
/// unit (distro-agnostic: checks `dbus.service`, `dbus-broker.service`, then
/// `dbus-daemon.service`) so upstream units do not race the bus at boot.
fn apply_implicit_dbus_ordering(units: &mut [Unit]) {
    const BUS_CANDIDATES: &[&str] = &["dbus.service", "dbus-broker.service", "dbus-daemon.service"];
    let Some(bus_name) = BUS_CANDIDATES
        .iter()
        .find(|cand| units.iter().any(|u| u.name == **cand))
        .map(|s| (*s).to_string())
    else {
        return;
    };
    let bus_after: Vec<String> = units
        .iter()
        .find(|u| u.name == bus_name)
        .map(|u| u.unit.after.clone())
        .unwrap_or_default();
    for unit in units.iter_mut() {
        if unit.name == bus_name || unit.is_socket() || unit.is_timer() || !unit.service.is_dbus {
            continue;
        }
        if unit.unit.before.contains(&bus_name) || bus_after.contains(&unit.name) {
            continue;
        }
        if !unit.unit.after.contains(&bus_name) {
            unit.unit.after.push(bus_name.clone());
            log::info(format_args!(
                "{}: ordering after D-Bus bus {bus_name} (Type=dbus)",
                unit.name
            ));
        }
    }
}

/// Handle a failed spawn: drop the cgroup and apply exit logic.
fn fail_start(
    service: &mut Service,
    cgroups: &Option<CgroupManager>,
    name: &str,
    now: Instant,
    exit: Option<ChildExit>,
) {
    if let Some(cg) = cgroups {
        let _ = cg.remove_unit(name);
    }
    service.cgroup_dir = None;
    service.start_deadline = None;
    service.last_exit = exit;
    service.last_exit_at = Some(now);
    handle_service_exit(service, now, false);
}

/// Format a duration for logs: `10s` when whole seconds, otherwise `250ms`.
fn format_interval(duration: Duration) -> String {
    if duration.subsec_millis() == 0 {
        format!("{}s", duration.as_secs())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

fn format_unit_list(list: &[String]) -> String {
    if list.is_empty() {
        "-".to_string()
    } else {
        list.join(" ")
    }
}

fn state_glyph(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Running => "●",
        ServiceState::Starting => "●",
        ServiceState::Stopping => "◐",
        ServiceState::Stopped => "○",
        ServiceState::Failed => "✗",
    }
}

fn format_duration_human(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else if secs < 86400 {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        }
    } else {
        let days = secs / 86400;
        let hours = (secs % 86400) / 3600;
        if hours == 0 {
            format!("{days}d")
        } else {
            format!("{days}d {hours}h")
        }
    }
}

fn format_state_summary(service: &Service, now: Instant) -> String {
    let pid = service
        .pid
        .map(|pid| format!(" (PID {pid})"))
        .unwrap_or_default();
    let uptime = service
        .started_at
        .map(|started| {
            format!(
                " · up {}",
                format_duration_human(now.saturating_duration_since(started))
            )
        })
        .unwrap_or_default();
    let ago = service
        .last_exit_at
        .map(|at| {
            format!(
                " · {} ago",
                format_duration_human(now.saturating_duration_since(at))
            )
        })
        .unwrap_or_default();
    match service.state {
        ServiceState::Running => format!("running{pid}{uptime}"),
        ServiceState::Starting => format!("starting{pid}{uptime}"),
        ServiceState::Stopping => format!("stopping{pid}{uptime}"),
        ServiceState::Stopped => {
            let detail = match service.last_exit {
                Some(ChildExit::Exited(code)) if code != 0 => format!(" (exit code {code})"),
                Some(ChildExit::Signaled(sig)) => format!(" (signal {sig})"),
                _ => String::new(),
            };
            format!("stopped{detail}{ago}")
        }
        ServiceState::Failed => {
            let reason = match service.last_exit {
                Some(ChildExit::Exited(code)) => format!(" (exit code {code})"),
                Some(ChildExit::Signaled(sig)) => format!(" (signal {sig})"),
                None => " (no exit status)".to_string(),
            };
            format!("failed{reason}{ago}")
        }
    }
}

fn record_activation_done(service: &mut Service, now: Instant) {
    if let Some(started) = service.activation_started_at.take() {
        service.activation_duration = Some(now.saturating_duration_since(started));
    }
}

fn format_blame_duration(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    if secs >= 60.0 {
        let mins = duration.as_secs() / 60;
        let rem = secs - (mins as f64 * 60.0);
        format!("{mins}m {rem:.2}s")
    } else if secs >= 1.0 {
        format!("{secs:.2}s")
    } else {
        format!("{:.1}ms", secs * 1000.0)
    }
}

fn non_root_user(user: Option<&str>) -> Option<&str> {
    let user = user?.trim();
    if user.is_empty() || user == "root" || user == "0" {
        None
    } else {
        Some(user)
    }
}

fn format_compact_exit(exit: ChildExit) -> String {
    match exit {
        ChildExit::Exited(code) => format!("exit {code}"),
        ChildExit::Signaled(sig) => format!("signal {sig}"),
    }
}

fn read_self_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kib.saturating_mul(1024));
        }
    }
    None
}

fn read_cgroup_metrics(service: &Service) -> (Option<u64>, Option<usize>) {
    let Some(dir) = service.cgroup_dir.as_ref() else {
        return (None, None);
    };
    let memory = std::fs::read_to_string(dir.join("memory.current"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    let processes = std::fs::read_to_string(dir.join("cgroup.procs"))
        .ok()
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count());
    (memory, processes)
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Read a pid from a `PIDFile=`, retrying briefly.
fn read_pid_file_once(path: &str) -> io::Result<u32> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PIDFile is not a small regular file: {path}"),
        ));
    }
    let mut bytes = Vec::with_capacity(64);
    {
        use std::io::Read;
        let mut bounded = (&mut file).take(65);
        bounded.read_to_end(&mut bytes)?;
    }
    if bytes.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PIDFile is too large: {path}"),
        ));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PIDFile is not UTF-8: {path}"),
        )
    })?;
    let trimmed = content.trim();
    let pid = trimmed.parse::<u32>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid pid '{trimmed}' in {path}"),
        )
    })?;
    if pid <= 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid pid '{pid}' in {path}"),
        ));
    }
    Ok(pid)
}

fn pid_alive(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return false;
    }
    if unsafe { libc::kill(pid as i32, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn pgid_alive(pgid: u32) -> bool {
    if pgid <= 1 || pgid > i32::MAX as u32 {
        return false;
    }
    if unsafe { libc::kill(-(pgid as i32), 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// True if `pid` equals `ancestor` or descends from it in the process tree.
fn process_is_descendant(pid: u32, ancestor: u32) -> bool {
    let mut current = pid;
    for _ in 0..64 {
        if current == ancestor {
            return true;
        }
        if current <= 1 {
            return false;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{current}/stat")) else {
            return false;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = rest.split_whitespace();
        let Some(_state) = fields.next() else {
            return false;
        };
        let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            return false;
        };
        if ppid == current {
            return false;
        }
        current = ppid;
    }
    false
}

/// Resolve unit directories: explicit `--unit-dir` entries, or the defaults.
pub fn resolve_unit_dirs(cfg: &Config) -> Vec<PathBuf> {
    if cfg.unit_dirs.is_empty() {
        paths::DEFAULT_UNIT_DIRS.iter().map(PathBuf::from).collect()
    } else {
        cfg.unit_dirs.clone()
    }
}

/// Resolve the enabled directory: explicit `--enabled-dir`, else PID 1 uses
/// `/etc/runix/enabled` and subreaper uses a per-process temp directory.
pub fn resolve_enabled_dir(cfg: &Config, mode: runix_core::RunMode) -> PathBuf {
    match &cfg.enabled_dir {
        Some(dir) => dir.clone(),
        None => match mode {
            runix_core::RunMode::Pid1 => PathBuf::from(paths::ENABLED_DIR),
            runix_core::RunMode::Subreaper => {
                std::env::temp_dir().join(format!("runix-enabled-{}", std::process::id()))
            }
        },
    }
}

/// Unit names enabled in `enabled_dir` (sorted), ignoring dot files.
pub fn enabled_unit_names(enabled_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(enabled_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// Load units according to the CLI config and enabled directory.
pub fn load_units(
    loader: &UnitLoader,
    cfg: &Config,
    enabled_dir: &Path,
) -> Result<Vec<Unit>, String> {
    if !cfg.units.is_empty() {
        let mut units: Vec<Unit> = Vec::new();
        for name in &cfg.units {
            let canonical = request_unit_name(name)?;
            let unit = loader
                .load(&canonical)
                .map_err(|err| format!("{canonical}: {err}"))?;
            if !units.iter().any(|existing| existing.name == unit.name) {
                units.push(unit);
            }
        }
        return Ok(units);
    }
    let enabled = enabled_unit_names(enabled_dir);
    if !enabled.is_empty() {
        let mut units = Vec::new();
        let mut seen = BTreeSet::new();
        let mut errors: Vec<String> = Vec::new();
        let mut queue: VecDeque<String> = enabled.into_iter().collect();
        while let Some(name) = queue.pop_front() {
            let canonical = match request_unit_name(&name) {
                Ok(canonical) => canonical,
                Err(err) => {
                    let msg = format!("{name}: {err}");
                    log::error(format_args!("skipping invalid enabled unit: {msg}"));
                    errors.push(msg);
                    continue;
                }
            };
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let unit = match loader.load(&canonical) {
                Ok(unit) => unit,
                Err(err) => {
                    let msg = format!("{canonical}: {err}");
                    log::error(format_args!(
                        "skipping missing or malformed unit (degraded boot): {msg}"
                    ));
                    errors.push(msg);
                    continue;
                }
            };
            for dep in unit.unit.requires.iter().chain(unit.unit.wants.iter()) {
                if (dep.ends_with(".service")
                    || dep.ends_with(".socket")
                    || dep.ends_with(".timer"))
                    && !seen.contains(dep)
                    && loader.find_unit_file(dep).is_some()
                {
                    queue.push_back(dep.clone());
                }
            }
            units.push(unit);
        }
        if units.is_empty() {
            let reason = errors
                .into_iter()
                .next()
                .unwrap_or_else(|| "no enabled units could be loaded".to_string());
            return Err(reason);
        }
        if !errors.is_empty() {
            log::warn(format_args!(
                "degraded boot: skipped {} broken/missing unit(s); continuing with {} unit(s)",
                errors.len(),
                units.len()
            ));
        }
        return Ok(units);
    }
    loader
        .load_all()
        .map_err(|err| format!("cannot load units: {err}"))
}

/// Evaluate `[Unit] ConditionPathExists=` entries using systemd semantics:
/// all non-triggering conditions must pass (AND), and if any `|` triggering
/// conditions exist, at least one of them must pass (OR). Returns a short
/// reason if the unit should be skipped, or `None` when it should start.
fn failed_path_condition(unit: &Unit) -> Option<String> {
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
fn prepare_unit_directories(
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

#[cfg(test)]
mod tests {
    use super::*;
    use runix_core::units::parse_unit;

    fn unit(name: &str, text: &str) -> Unit {
        parse_unit(name, text).unwrap()
    }

    fn loader() -> UnitLoader {
        UnitLoader::new(vec![])
    }

    #[test]
    fn supervisor_builds_order_and_skips_missing_requires() {
        let units = vec![
            unit(
                "a.service",
                "[Unit]\nAfter=b.service\nRequires=b.service\n[Service]\nExecStart=/bin/true\n",
            ),
            unit(
                "b.service",
                "[Service]\nType=oneshot\nExecStart=/bin/true\n",
            ),
            unit(
                "c.service",
                "[Unit]\nRequires=missing.service\n[Service]\nExecStart=/bin/true\n",
            ),
        ];
        let sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        assert_eq!(sup.services.len(), 3);
        assert_eq!(
            sup.order,
            vec![
                "b.service".to_string(),
                "a.service".to_string(),
                "c.service".to_string()
            ]
        );
        assert_eq!(
            sup.predecessors.get("a.service").unwrap(),
            &vec!["b.service".to_string()]
        );
        let c = sup.services.get("c.service").unwrap();
        assert_eq!(c.unit.unit.requires, vec!["missing.service"]);
    }

    #[test]
    fn supervisor_reports_dependency_cycle() {
        let units = vec![
            unit(
                "a.service",
                "[Unit]\nAfter=b.service\n[Service]\nExecStart=/bin/true\n",
            ),
            unit(
                "b.service",
                "[Unit]\nAfter=a.service\n[Service]\nExecStart=/bin/true\n",
            ),
        ];
        let err = match Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        ) {
            Ok(_) => panic!("expected cycle error"),
            Err(err) => err,
        };
        assert!(err.starts_with("dependency cycle: "), "{err}");
        assert!(err.contains("a.service"));
        assert!(err.contains("b.service"));
    }

    #[test]
    fn next_deadline_is_minimum() {
        let units = vec![unit("a.service", "[Service]\nExecStart=/bin/true\n")];
        let mut sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        assert_eq!(sup.next_deadline(), None);
        let t1 = Instant::now() + Duration::from_secs(5);
        let t2 = Instant::now() + Duration::from_secs(2);
        sup.services.get_mut("a.service").unwrap().restart_deadline = Some(t1);
        assert_eq!(sup.next_deadline(), Some(t1));
        sup.services.get_mut("a.service").unwrap().restart_deadline = Some(t2);
        assert_eq!(sup.next_deadline(), Some(t2));
        let t3 = t2 - Duration::from_secs(1);
        sup.services.get_mut("a.service").unwrap().start_deadline = Some(t3);
        assert_eq!(sup.next_deadline(), Some(t3));
        sup.services.get_mut("a.service").unwrap().stop_phase = Some(StopPhase::Terminate {
            deadline: t3 - Duration::from_millis(1),
        });
        assert_eq!(sup.next_deadline(), Some(t3 - Duration::from_millis(1)));
    }

    #[test]
    fn read_only_control_queries_do_not_load_units_or_touch_files() {
        let dir = std::env::temp_dir().join(format!(
            "runix-readonly-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("unloaded.service"),
            "[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        let units = vec![unit(
            "loaded.service",
            "[Unit]\nDescription=Loaded\n[Service]\nType=simple\nExecStart=/bin/true\n",
        )];
        let sup = Supervisor::new(
            units,
            None,
            UnitLoader::new(vec![dir.clone()]),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let logs = LogRegistry::new();
        let now = Instant::now();

        let Response::Ok(lines) = sup.handle_read_only(&Request::Status, &logs, now) else {
            panic!("STATUS should be readable");
        };
        assert!(lines.iter().any(|line| line.starts_with("loaded.service")));
        assert!(matches!(
            sup.handle_read_only(&Request::Blame, &logs, now),
            Response::Ok(_)
        ));

        let Response::Ok(details) =
            sup.handle_read_only(&Request::StatusUnit("loaded".into()), &logs, now)
        else {
            panic!("loaded STATUS should be readable");
        };
        assert!(details.iter().any(|line| line.contains("(loaded)")));
        assert!(!details.iter().any(|line| line.contains("enabled)")));

        // Non-root STATUS of an installed but unloaded unit must not load it.
        let unloaded = sup.handle_read_only(&Request::StatusUnit("unloaded".into()), &logs, now);
        assert_eq!(
            unloaded,
            Response::Err("unit not loaded: unloaded.service".to_string())
        );
        assert!(!sup.services.contains_key("unloaded.service"));

        // Invalid names are rejected without any filesystem lookup.
        let bad = sup.handle_read_only(&Request::StatusUnit("../../etc/passwd".into()), &logs, now);
        assert!(matches!(bad, Response::Err(err) if err.starts_with("invalid unit name:")));

        for request in [
            Request::Start("loaded".into()),
            Request::Stop("loaded".into()),
            Request::Restart("loaded".into()),
            Request::Reload("loaded".into()),
            Request::Enable("loaded".into()),
            Request::Disable("loaded".into()),
            Request::Cat("loaded".into()),
            Request::Override("loaded".into()),
            Request::PowerOff,
            Request::Reboot,
        ] {
            assert_eq!(
                sup.handle_read_only(&request, &logs, now),
                Response::Err("permission denied: root required".to_string()),
                "{request:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_cancels_pending_restart_after_stop() {
        let units = vec![unit(
            "app.service",
            "[Service]\nType=simple\nRestart=no\nExecStart=/bin/true\n",
        )];
        let mut sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let epoll =
            rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll,
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_millis(20),
        };
        {
            let service = sup.services.get_mut("app.service").unwrap();
            service.state = ServiceState::Running;
            service.restart_after_stop = true;
        }
        sup.stop_all_blocking(&mut rt, Duration::from_millis(20));
        let service = sup.services.get("app.service").unwrap();
        assert_eq!(service.state, ServiceState::Stopped);
        assert!(service.pid.is_none());
        assert!(!sup.pending_starts.contains("app.service"));
    }

    #[test]
    fn request_unit_names_reject_paths() {
        assert_eq!(
            request_unit_name("sshd").unwrap(),
            "sshd.service".to_string()
        );
        assert_eq!(
            request_unit_name("getty@ttyS0.service").unwrap(),
            "getty@ttyS0.service".to_string()
        );
        for bad in ["../escape", "dir/escape", ".", "..", ".hidden", "a b"] {
            assert!(
                request_unit_name(bad)
                    .unwrap_err()
                    .starts_with("invalid unit name:")
            );
        }
    }

    #[test]
    fn status_overview_and_unit_details_format() {
        let units = vec![
            unit(
                "a.service",
                "[Unit]\nDescription=Alpha service\n[Service]\nExecStart=/bin/true\n",
            ),
            unit(
                "niri.service",
                "[Unit]\nDescription=Niri compositor\n[Service]\nUser=arch\nExecStart=/bin/true\n",
            ),
        ];
        let sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let overview = sup.status_overview_lines(Instant::now(), true);
        assert!(overview[0].starts_with("UNIT"), "{overview:?}");
        assert!(overview[0].contains("STATE"), "{overview:?}");
        assert!(overview[0].contains("PID"), "{overview:?}");
        assert!(overview[0].contains("UPTIME"), "{overview:?}");
        assert!(overview[0].contains("MEM"), "{overview:?}");
        assert!(overview[0].contains("DESCRIPTION"), "{overview:?}");
        assert!(overview.contains(&"SYSTEM".to_string()), "{overview:?}");
        assert!(
            overview.contains(&"USER (arch)".to_string()),
            "{overview:?}"
        );
        assert!(
            overview.iter().any(|line| line.starts_with("a.service")
                && line.contains("stopped")
                && line.contains("Alpha service")),
            "{overview:?}"
        );
        assert!(
            overview
                .iter()
                .any(|line| line.starts_with("Summary: 2 units (2 stopped)")),
            "{overview:?}"
        );
        let service = sup.services.get("a.service").unwrap();
        let logs = LogRegistry::new();
        let details = sup.unit_status_lines(service, &logs, Instant::now(), true);
        let report =
            runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
        assert_eq!(report.header, "○ a.service — Alpha service");
        assert_eq!(report.state, "stopped");
        assert_eq!(report.state_summary, "stopped");
        assert!(
            report.unit_line.starts_with("Unit: ") && report.unit_line.ends_with("(disabled)"),
            "{report:?}"
        );
        assert!(
            report
                .process
                .iter()
                .any(|line| line.starts_with("Memory: ") && line.contains("Processes: ")),
            "{report:?}"
        );
        assert!(
            report.process.iter().any(|line| line == "Last exit: -"),
            "{report:?}"
        );
        assert!(
            report
                .deps
                .iter()
                .any(|(label, value)| label == "Requires" && value == "-"),
            "{report:?}"
        );
    }

    #[test]
    fn activation_blocks_until_oneshot_completes() {
        let units = vec![
            unit(
                "dep.service",
                "[Service]\nType=oneshot\nExecStart=/bin/true\n",
            ),
            unit(
                "app.service",
                "[Unit]\nAfter=dep.service\n[Service]\nExecStart=/bin/true\n",
            ),
        ];
        let mut sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        // A pending dependency blocks.
        sup.pending_starts.insert("dep.service".to_string());
        assert!(sup.activation_blocks("dep.service"));
        sup.pending_starts.remove("dep.service");
        // Running oneshot with a live pid is still activating.
        {
            let dep = sup.services.get_mut("dep.service").unwrap();
            dep.state = ServiceState::Running;
            dep.pid = Some(123);
        }
        assert!(sup.activation_blocks("dep.service"));
        // Oneshot finished (stopped, no pid): no longer blocks.
        {
            let dep = sup.services.get_mut("dep.service").unwrap();
            dep.pid = None;
            dep.state = ServiceState::Stopped;
        }
        assert!(!sup.activation_blocks("dep.service"));
        // Simple service running with pid: activated, does not block.
        {
            let app = sup.services.get_mut("app.service").unwrap();
            app.state = ServiceState::Running;
            app.pid = Some(124);
        }
        assert!(!sup.activation_blocks("app.service"));
        // Notify service still starting blocks.
        {
            let app = sup.services.get_mut("app.service").unwrap();
            app.state = ServiceState::Starting;
        }
        assert!(sup.activation_blocks("app.service"));
    }

    #[test]
    fn on_notify_reconciles_valid_mainpid_and_rejects_bogus() {
        let units = vec![unit(
            "svc.service",
            "[Service]\nType=notify\nExecStart=/bin/true\n",
        )];
        let mut sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC)
                .unwrap(),
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };
        let self_pid = std::process::id();
        {
            let svc = sup.services.get_mut("svc.service").unwrap();
            svc.state = ServiceState::Starting;
            svc.pid = Some(self_pid);
        }
        let msg = |pairs: Vec<(String, String)>| crate::notify::NotifyMessage {
            sender: self_pid as i32,
            pairs,
        };
        // Reject invalid / zero PID values from an authorized sender.
        sup.on_notify(
            "svc.service",
            &msg(vec![("MAINPID".into(), "notanumber".into())]),
            &mut rt,
            Instant::now(),
        );
        sup.on_notify(
            "svc.service",
            &msg(vec![("MAINPID".into(), "0".into())]),
            &mut rt,
            Instant::now(),
        );
        sup.on_notify(
            "svc.service",
            &msg(vec![("MAINPID".into(), "2".into())]),
            &mut rt,
            Instant::now(),
        );
        assert_eq!(sup.services["svc.service"].pid, Some(self_pid));
        // READY=1 from the service process transitions it to running.
        sup.on_notify(
            "svc.service",
            &msg(vec![("READY".into(), "1".into())]),
            &mut rt,
            Instant::now(),
        );
        assert_eq!(sup.services["svc.service"].pid, Some(self_pid));
        assert_eq!(sup.services["svc.service"].state, ServiceState::Running);
        // A sender outside the unit is rejected.
        sup.on_notify(
            "svc.service",
            &crate::notify::NotifyMessage {
                sender: 2,
                pairs: vec![("STATUS".into(), "spoofed".into())],
            },
            &mut rt,
            Instant::now(),
        );
    }

    #[test]
    fn pidfile_reader_is_bounded_nonblocking_and_rejects_nonregular_files() {
        let dir = std::env::temp_dir().join(format!(
            "runix-pidfile-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.pid");
        std::fs::write(&good, "4242\n").unwrap();
        assert_eq!(read_pid_file_once(good.to_str().unwrap()).unwrap(), 4242);
        let big = dir.join("big.pid");
        std::fs::write(&big, "1".repeat(1000)).unwrap();
        assert!(read_pid_file_once(big.to_str().unwrap()).is_err());
        let zero = dir.join("zero.pid");
        std::fs::write(&zero, "0\n").unwrap();
        assert!(read_pid_file_once(zero.to_str().unwrap()).is_err());
        let fifo = dir.join("fifo.pid");
        let fifo_c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let started = Instant::now();
        assert!(read_pid_file_once(fifo.to_str().unwrap()).is_err());
        assert!(started.elapsed() < Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn type_dbus_orders_after_dbus_bus_unit() {
        let dbus = parse_unit(
            "dbus-broker.service",
            "[Unit]\nDescription=bus\n[Service]\nType=notify\nExecStart=/bin/true\n",
        )
        .unwrap();
        let ppd = parse_unit(
            "power-profiles-daemon.service",
            "[Unit]\nDescription=ppd\n[Service]\nType=dbus\nExecStart=/bin/true\n",
        )
        .unwrap();
        let plain = parse_unit(
            "plain.service",
            "[Unit]\nDescription=plain\n[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        assert!(ppd.service.is_dbus);
        assert!(!plain.service.is_dbus);
        let sup = Supervisor::new(
            vec![ppd, dbus, plain],
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        assert!(
            sup.predecessors["power-profiles-daemon.service"]
                .contains(&"dbus-broker.service".to_string())
        );
        let bus_pos = sup
            .order
            .iter()
            .position(|u| u == "dbus-broker.service")
            .unwrap();
        let ppd_pos = sup
            .order
            .iter()
            .position(|u| u == "power-profiles-daemon.service")
            .unwrap();
        assert!(bus_pos < ppd_pos, "order: {:?}", sup.order);
        assert!(!sup.predecessors.contains_key("plain.service"));
    }

    #[test]
    fn type_dbus_does_not_create_cycle_with_explicit_before() {
        let dbus = parse_unit(
            "dbus.service",
            "[Unit]\nDescription=bus\n[Service]\nType=simple\nExecStart=/bin/true\n",
        )
        .unwrap();
        let early = parse_unit(
            "early.service",
            "[Unit]\nBefore=dbus.service\n[Service]\nType=dbus\nExecStart=/bin/true\n",
        )
        .unwrap();
        let sup = Supervisor::new(
            vec![dbus, early],
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        assert!(
            !sup.predecessors
                .get("early.service")
                .is_some_and(|p| p.contains(&"dbus.service".to_string()))
        );
    }

    #[test]
    fn exec_start_pre_failure_preserves_exit_code() {
        let svc = parse_unit(
            "pre.service",
            "[Service]\nExecStartPre=/bin/false\nExecStart=/bin/true\n",
        )
        .unwrap();
        let mut sup = Supervisor::new(
            vec![svc],
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC)
                .unwrap(),
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };
        {
            let service = sup.services.get_mut("pre.service").unwrap();
            service.state = ServiceState::Starting;
            service.pre_pid = Some(4242);
            service.pre_index = 0;
        }
        sup.on_child_exit(4242, Some(ChildExit::Exited(23)), Instant::now(), &mut rt);
        let service = &sup.services["pre.service"];
        assert_eq!(service.state, ServiceState::Failed);
        assert_eq!(service.last_exit, Some(ChildExit::Exited(23)));
        assert!(service.last_exit_at.is_some());
    }

    #[test]
    fn enable_handles_templates_also_and_rejects_bare_template() {
        let base = std::env::temp_dir().join(format!(
            "runix-enable-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let unit_dir = base.join("units");
        let enabled_dir = base.join("enabled");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::write(
            unit_dir.join("app@.service"),
            "[Service]\nExecStart=/bin/echo %i\n[Install]\nAlso=app@%i.socket missing.service\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("app@.socket"),
            "[Socket]\nListenStream=/run/app-%i.sock\n[Install]\nAlso=app@%i.service\n",
        )
        .unwrap();

        let loader = UnitLoader::new(vec![unit_dir.clone()]);
        let mut sup = Supervisor::new(Vec::new(), None, loader, enabled_dir.clone()).unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC)
                .unwrap(),
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };

        // Bare template without instance must fail.
        let bare = sup.handle_request(
            &Request::Enable("app@.service".into()),
            &mut rt,
            Instant::now(),
        );
        assert!(matches!(bare, Response::Err(_)), "{bare:?}");

        // Concrete instance enables itself + expanded Also= socket without looping
        // on the reciprocal Also=, and warns on missing Also=.
        let resp = sup.handle_request(
            &Request::Enable("app@demo.service".into()),
            &mut rt,
            Instant::now(),
        );
        let Response::Ok(lines) = resp else {
            panic!("expected Ok, got {resp:?}");
        };
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("enabled app@demo.service -> ")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("enabled app@demo.socket -> ")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Also= unit not found: missing.service")),
            "{lines:?}"
        );
        assert!(enabled_dir.join("app@demo.service").is_symlink());
        assert!(enabled_dir.join("app@demo.socket").is_symlink());

        // Reloading via enabled_dir instantiates %i = demo cleanly.
        let cfg = Config {
            unit_dirs: vec![unit_dir.clone()],
            enabled_dir: Some(enabled_dir.clone()),
            ..Config::default()
        };
        let loaded = load_units(&UnitLoader::new(vec![unit_dir]), &cfg, &enabled_dir).unwrap();
        let names: Vec<&str> = loaded.iter().map(|u| u.name.as_str()).collect();
        assert!(names.contains(&"app@demo.service"), "{names:?}");
        assert!(names.contains(&"app@demo.socket"), "{names:?}");
        let sock = loaded.iter().find(|u| u.name == "app@demo.socket").unwrap();
        assert_eq!(
            sock.socket.as_ref().unwrap().listen_stream,
            vec!["/run/app-demo.sock"]
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn enable_skips_dbus_activated_also_and_warns_direct() {
        let base = std::env::temp_dir().join(format!(
            "runix-dbus-enable-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let unit_dir = base.join("units");
        let enabled_dir = base.join("enabled");
        let dbus_dir = base.join("dbus");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::create_dir_all(&dbus_dir).unwrap();
        std::fs::write(
            unit_dir.join("nm.service"),
            "[Service]\nExecStart=/bin/true\n[Install]\nAlso=nm-disp.service stub.service\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("nm-disp.service"),
            "[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(
            unit_dir.join("stub.service"),
            "[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(
            dbus_dir.join("org.freedesktop.nm_dispatcher.service"),
            "[D-BUS Service]\nName=org.freedesktop.nm_dispatcher\nExec=/usr/lib/nm-dispatcher\nSystemdService=nm-disp.service\n",
        )
        .unwrap();
        std::fs::write(
            dbus_dir.join("org.freedesktop.stub.service"),
            "[D-BUS Service]\nName=org.freedesktop.stub\nExec=/bin/false\nSystemdService=stub.service\n",
        )
        .unwrap();

        let loader = UnitLoader::new(vec![unit_dir]);
        let mut sup = Supervisor::new(Vec::new(), None, loader, enabled_dir.clone()).unwrap();
        sup.dbus_service_dirs = vec![dbus_dir];
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC)
                .unwrap(),
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };

        let resp = sup.handle_request(
            &Request::Enable("nm.service".into()),
            &mut rt,
            Instant::now(),
        );
        let Response::Ok(lines) = resp else {
            panic!("expected Ok, got {resp:?}");
        };
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("enabled nm.service -> ")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("enabled stub.service -> ")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("skipped Also= nm-disp.service")
                    && l.contains("org.freedesktop.nm_dispatcher.service")),
            "{lines:?}"
        );
        assert!(enabled_dir.join("nm.service").is_symlink());
        assert!(enabled_dir.join("stub.service").is_symlink());
        assert!(!enabled_dir.join("nm-disp.service").is_symlink());

        // Direct enable still succeeds, with a duplicate-daemon warning.
        let direct = sup.handle_request(
            &Request::Enable("nm-disp.service".into()),
            &mut rt,
            Instant::now(),
        );
        let Response::Ok(dlines) = direct else {
            panic!("expected Ok, got {direct:?}");
        };
        assert!(
            dlines
                .iter()
                .any(|l| l.starts_with("warning: nm-disp.service is D-Bus activated")),
            "{dlines:?}"
        );
        assert!(enabled_dir.join("nm-disp.service").is_symlink());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn blame_lines_sorts_slowest_first_and_handles_empty() {
        let units = vec![
            unit("fast.service", "[Service]\nExecStart=/bin/true\n"),
            unit("slow.service", "[Service]\nExecStart=/bin/true\n"),
            unit("mid.service", "[Service]\nExecStart=/bin/true\n"),
            unit("never.service", "[Service]\nExecStart=/bin/true\n"),
        ];
        let mut sup = Supervisor::new(
            units,
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        assert_eq!(
            sup.blame_lines(),
            vec!["no activation timings recorded yet".to_string()]
        );
        sup.services
            .get_mut("fast.service")
            .unwrap()
            .activation_duration = Some(Duration::from_millis(5));
        sup.services
            .get_mut("mid.service")
            .unwrap()
            .activation_duration = Some(Duration::from_millis(320));
        sup.services
            .get_mut("slow.service")
            .unwrap()
            .activation_duration = Some(Duration::from_millis(1450));
        let lines = sup.blame_lines();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(
            lines[0].contains("TIME") && lines[0].contains("UNIT"),
            "{lines:?}"
        );
        assert!(
            lines[1].ends_with("slow.service") && lines[1].contains("1.45s"),
            "{lines:?}"
        );
        assert!(
            lines[2].ends_with("mid.service") && lines[2].contains("320.0ms"),
            "{lines:?}"
        );
        assert!(
            lines[3].ends_with("fast.service") && lines[3].contains("5.0ms"),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("never.service")));
    }

    #[test]
    fn timer_deadlines_start_stop_and_skip_active_target() {
        let now = Instant::now();
        let t_unit = parse_unit(
            "tick.timer",
            "[Timer]\nOnBootSec=10s\nOnStartupSec=5s\nOnUnitActiveSec=20s\nUnit=job.service\n",
        )
        .unwrap();
        let t = t_unit.timer.as_ref().unwrap();
        assert_eq!(
            compute_timer_deadline(t, now, now, false, false, None),
            Some(now + Duration::from_secs(5))
        );
        assert_eq!(
            compute_timer_deadline(t, now, now, false, true, None),
            Some(now + Duration::from_secs(10))
        );
        assert_eq!(
            compute_timer_deadline(t, now, now, true, true, Some(now)),
            Some(now + Duration::from_secs(20))
        );

        let standalone = parse_unit("rep.timer", "[Timer]\nOnUnitActiveSec=15s\n").unwrap();
        assert_eq!(
            compute_timer_deadline(
                standalone.timer.as_ref().unwrap(),
                now,
                now,
                false,
                false,
                None
            ),
            Some(now + Duration::from_secs(15))
        );

        let job = unit(
            "job.service",
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        );
        let mut sup = Supervisor::new(
            vec![t_unit, job],
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        let mut rt = Runtime {
            children: ChildTable::new(),
            logs: LogRegistry::new(),
            epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC)
                .unwrap(),
            notify: NotifyRegistry::new(RunMode::Subreaper),
            sockets: SocketRegistry::new(),
            stop_grace: Duration::from_secs(1),
        };

        sup.start_service("tick.timer", &mut rt, now);
        assert_eq!(sup.services["tick.timer"].state, ServiceState::Running);
        assert!(sup.next_deadline().is_some());

        let status = sup.unit_status_lines(&sup.services["tick.timer"], &rt.logs, now, false);
        let report =
            runix_core::protocol::UnitStatusReport::decode(&status).expect("structured status");
        assert!(
            report
                .process
                .iter()
                .any(|l| l.contains("Type: timer · Triggers: job.service")),
            "{report:?}"
        );

        // Duplicate trigger suppression: when target is already running, firing
        // advances the timer without queuing another start.
        sup.services.get_mut("job.service").unwrap().state = ServiceState::Running;
        sup.services
            .get_mut("tick.timer")
            .unwrap()
            .timer_next_trigger = Some(now);
        sup.check_unit_timers(&mut rt, now + Duration::from_millis(10));
        assert!(!sup.pending_starts.contains("job.service"));
        assert!(
            sup.services["tick.timer"]
                .timer_next_trigger
                .is_some_and(|next| next > now)
        );

        // Stopping clears the pending deadline immediately.
        sup.begin_stop("tick.timer", &mut rt, Duration::from_secs(1), now);
        assert_eq!(sup.services["tick.timer"].state, ServiceState::Stopped);
        assert_eq!(sup.services["tick.timer"].timer_next_trigger, None);
    }

    #[test]
    fn load_units_skips_missing_and_malformed_enabled_units_when_others_load() {
        let dir = std::env::temp_dir().join(format!(
            "runix-degraded-load-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let unit_dir = dir.join("units");
        let enabled_dir = dir.join("enabled");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::create_dir_all(&enabled_dir).unwrap();

        std::fs::write(
            unit_dir.join("good.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(unit_dir.join("broken.service"), "[Service\nnot valid").unwrap();
        symlink(
            unit_dir.join("good.service"),
            enabled_dir.join("good.service"),
        )
        .unwrap();
        symlink(
            unit_dir.join("broken.service"),
            enabled_dir.join("broken.service"),
        )
        .unwrap();
        symlink(
            unit_dir.join("missing.service"),
            enabled_dir.join("missing.service"),
        )
        .unwrap();

        let loaded = load_units(
            &UnitLoader::new(vec![unit_dir]),
            &Config::default(),
            &enabled_dir,
        )
        .unwrap();
        let names: Vec<&str> = loaded.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["good.service"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_units_errors_when_all_enabled_units_fail() {
        let dir = std::env::temp_dir().join(format!(
            "runix-all-bad-load-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let unit_dir = dir.join("units");
        let enabled_dir = dir.join("enabled");
        std::fs::create_dir_all(&unit_dir).unwrap();
        std::fs::create_dir_all(&enabled_dir).unwrap();

        symlink(
            unit_dir.join("missing.service"),
            enabled_dir.join("missing.service"),
        )
        .unwrap();
        let err = load_units(
            &UnitLoader::new(vec![unit_dir]),
            &Config::default(),
            &enabled_dir,
        )
        .unwrap_err();
        assert!(err.contains("missing.service"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn why_explains_failed_unit_and_blocked_dependent_without_loading() {
        let seatd = unit(
            "seatd.service",
            "[Service]\nType=simple\nExecStart=/bin/true\n",
        );
        let greetd = unit(
            "greetd.service",
            "[Unit]\nRequires=seatd.service\n[Service]\nType=simple\nExecStart=/bin/true\n",
        );
        let mut sup = Supervisor::new(
            vec![seatd, greetd],
            None,
            loader(),
            PathBuf::from("/nonexistent/runix-enabled"),
        )
        .unwrap();
        {
            let s = sup.services.get_mut("seatd.service").unwrap();
            s.state = ServiceState::Failed;
            s.last_reason = Some("exited with code 1".to_string());
        }
        let logs = LogRegistry::new();
        let now = Instant::now();
        let Response::Ok(lines) =
            sup.handle_read_only(&Request::Why(Some("greetd".into())), &logs, now)
        else {
            panic!("expected OK for WHY greetd");
        };
        assert_eq!(
            lines,
            vec![
                "greetd.service\tstopped\tblocked by failed required unit seatd.service (exited with code 1)"
            ]
        );
        let Response::Err(msg) =
            sup.handle_read_only(&Request::Why(Some("nope.service".into())), &logs, now)
        else {
            panic!("expected ERR for unloaded unit");
        };
        assert!(msg.contains("unit not loaded: nope.service"), "{msg}");
    }
}
