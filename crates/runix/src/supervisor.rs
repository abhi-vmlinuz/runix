//! Milestone 3/4: service supervision on top of `runix-core`'s unit parser
//! and dependency graph.
//!
//! Responsibilities:
//! * load units from `--unit-dir` (or from the enabled directory) and build a
//!   supervisor in graph order,
//! * place each service in its own cgroup (`/sys/fs/cgroup/runix/<unit>` in
//!   PID 1 mode, delegated cgroup in subreaper mode),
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
use runix_core::state::{
    STABLE_UPTIME, START_LIMIT_BURST, START_LIMIT_INTERVAL, StartLimiter, restart_delay,
};
use runix_core::units::{
    ExecCommand, GraphError, RequirementKind, ServiceType, Unit, UnitGraph, UnitLoader,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cgroups::CgroupManager;
use crate::children::{ChildTable, SpawnRequest, WaitOutcome};
use crate::log;
use crate::logs::{LOG_BUFFER_LIMIT, LineBuffer, LogRegistry};
use crate::notify::NotifyRegistry;
use crate::users::{self, Identity};

/// Timeout for synchronous `ExecStartPre=`/`ExecStop=` hook commands.
const HOOK_TIMEOUT: Duration = Duration::from_secs(10);

/// Runtime resources owned by the event loop and used while starting,
/// stopping and controlling services.
pub struct Runtime {
    pub children: ChildTable,
    pub logs: LogRegistry,
    pub epoll: OwnedFd,
    pub notify: NotifyRegistry,
    pub stop_grace: Duration,
}

/// Runtime state of one supervised unit.
pub struct Service {
    pub unit: Unit,
    pub state: ServiceState,
    pub pid: Option<u32>,
    pub cgroup_dir: Option<PathBuf>,
    /// Remaining `ExecStart=` lines of a `Type=oneshot` unit.
    pending_exec: VecDeque<ExecCommand>,
    start_limiter: StartLimiter,
    consecutive_restarts: u32,
    restart_deadline: Option<Instant>,
    started_at: Option<Instant>,
    stop_requested: bool,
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
            cgroup_dir: None,
            pending_exec: VecDeque::new(),
            start_limiter: StartLimiter::new(burst, interval),
            consecutive_restarts: 0,
            restart_deadline: None,
            started_at: None,
            stop_requested: false,
        }
    }

    /// State summary used by `runixctl status`.
    pub fn status_line(&self) -> String {
        let pid = self
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        format!("{} state={} pid={}", self.unit.name, self.state, pid)
    }
}

/// The supervisor owns one `Service` per loaded unit.
pub struct Supervisor {
    services: BTreeMap<String, Service>,
    order: Vec<String>,
    cgroups: Option<CgroupManager>,
    loader: UnitLoader,
    enabled_dir: PathBuf,
}

impl Supervisor {
    /// Build the supervisor from parsed units and compute the start order.
    ///
    /// Returns an error string if the ordering graph has a cycle.
    pub fn new(
        units: Vec<Unit>,
        cgroups: Option<CgroupManager>,
        loader: UnitLoader,
        enabled_dir: PathBuf,
    ) -> Result<Self, String> {
        for unit in &units {
            for warning in &unit.warnings {
                log::warn(format_args!("{}: {warning}", unit.name));
            }
        }
        let graph = UnitGraph::from_units(units.clone());
        let order = match graph.start_order() {
            Ok(order) => order,
            Err(GraphError::Cycle { path }) => {
                return Err(format!("dependency cycle: {}", path.join(" -> ")));
            }
        };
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
            cgroups,
            loader,
            enabled_dir,
        })
    }

    /// Earliest pending restart deadline, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.services
            .values()
            .filter_map(|service| service.restart_deadline)
            .min()
    }

    /// Start every unit in graph order, skipping units with missing
    /// `Requires=` dependencies.
    pub fn start_initial(&mut self, rt: &mut Runtime, now: Instant) {
        let order = self.order.clone();
        for name in order {
            let missing: Vec<String> = self
                .services
                .get(&name)
                .map(|service| {
                    service
                        .unit
                        .unit
                        .requires
                        .iter()
                        .filter(|dep| !self.services.contains_key(*dep))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !missing.is_empty() {
                log::error(format_args!(
                    "not starting {name}: missing required unit(s) {}",
                    missing.join(", ")
                ));
                if let Some(service) = self.services.get_mut(&name) {
                    set_state(service, ServiceState::Failed);
                }
                continue;
            }
            self.start_service(&name, rt, now);
        }
    }

    /// Start any service whose restart deadline has passed.
    pub fn process_restarts(&mut self, rt: &mut Runtime, now: Instant) {
        let due: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| service.restart_deadline.is_some_and(|d| d <= now))
            .map(|(name, _)| name.clone())
            .collect();
        for name in due {
            if let Some(service) = self.services.get_mut(&name) {
                service.restart_deadline = None;
            }
            self.start_service(&name, rt, now);
        }
    }

    /// Stop every running service in reverse start order.
    pub fn stop_all(&mut self, rt: &mut Runtime, grace: Duration) {
        let reverse: Vec<String> = self.order.iter().rev().cloned().collect();
        for name in reverse {
            self.stop_unit(&name, rt, grace);
        }
    }

    /// Handle a notification datagram for `name`.
    pub fn on_notify(&mut self, name: &str, pairs: &[(String, String)], _now: Instant) {
        let Some(service) = self.services.get_mut(name) else {
            return;
        };
        for (key, value) in pairs {
            match key.as_str() {
                "READY" => {
                    if value == "1" {
                        if service.unit.service.service_type == ServiceType::Notify {
                            if service.state == ServiceState::Starting {
                                set_state(service, ServiceState::Running);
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
                    if service.pid.map(|p| p.to_string()) != Some(value.clone()) {
                        log::warn(format_args!(
                            "{name}: MAINPID={value} does not match spawned pid; ignoring"
                        ));
                    }
                }
                other => {
                    log::info(format_args!("{name}: notify {other}={value}"));
                }
            }
        }
    }

    /// Handle one runtime control request.
    pub fn handle_request(
        &mut self,
        request: &runix_core::protocol::Request,
        rt: &mut Runtime,
        now: Instant,
    ) -> runix_core::protocol::Response {
        use runix_core::protocol::{Request, Response};
        match request {
            Request::Status => {
                let lines: Vec<String> = self
                    .order
                    .iter()
                    .filter_map(|name| self.services.get(name))
                    .map(Service::status_line)
                    .collect();
                Response::Ok(lines)
            }
            Request::Start(unit) => {
                let name = runix_core::units::normalize_unit_name(unit);
                if !self.services.contains_key(&name) {
                    return Response::Err(format!("unit not found: {name}"));
                }
                let already = self.services.get(&name).and_then(|s| {
                    (s.pid.is_some() || s.state == ServiceState::Running).then_some(s.state)
                });
                if let Some(state) = already {
                    return Response::Ok(vec![format!("{name}: already active (state={state})")]);
                }
                if let Some(service) = self.services.get_mut(&name) {
                    service.stop_requested = false;
                    service.restart_deadline = None;
                }
                let missing = self
                    .services
                    .get(&name)
                    .map(|s| {
                        s.unit
                            .unit
                            .requires
                            .iter()
                            .filter(|dep| !self.services.contains_key(*dep))
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if !missing.is_empty() {
                    return Response::Err(format!(
                        "cannot start {name}: missing required unit(s) {}",
                        missing.join(", ")
                    ));
                }
                self.start_service(&name, rt, now);
                Response::Ok(vec![format!("{name}: start requested")])
            }
            Request::Stop(unit) => {
                let name = runix_core::units::normalize_unit_name(unit);
                if !self.services.contains_key(&name) {
                    return Response::Err(format!("unit not found: {name}"));
                }
                self.stop_unit(&name, rt, rt.stop_grace);
                Response::Ok(vec![format!("{name}: stopped")])
            }
            Request::Restart(unit) => {
                let name = runix_core::units::normalize_unit_name(unit);
                if !self.services.contains_key(&name) {
                    return Response::Err(format!("unit not found: {name}"));
                }
                self.stop_unit(&name, rt, rt.stop_grace);
                if let Some(service) = self.services.get_mut(&name) {
                    service.stop_requested = false;
                    service.restart_deadline = None;
                }
                self.start_service(&name, rt, now);
                Response::Ok(vec![format!("{name}: restarted")])
            }
            Request::Enable(unit) => {
                let name = runix_core::units::normalize_unit_name(unit);
                let Some(path) = self.loader.find_unit_file(&name) else {
                    return Response::Err(format!("unit not found: {name}"));
                };
                if let Err(err) = std::fs::create_dir_all(&self.enabled_dir) {
                    return Response::Err(format!(
                        "cannot create enabled dir {}: {err}",
                        self.enabled_dir.display()
                    ));
                }
                let link = self.enabled_dir.join(&name);
                let _ = std::fs::remove_file(&link);
                let target = std::fs::canonicalize(&path).unwrap_or(path);
                match symlink(&target, &link) {
                    Ok(()) => Response::Ok(vec![format!("enabled {name} -> {}", target.display())]),
                    Err(err) => Response::Err(format!("cannot enable {name}: {err}")),
                }
            }
            Request::Disable(unit) => {
                let name = runix_core::units::normalize_unit_name(unit);
                let link = self.enabled_dir.join(&name);
                match std::fs::remove_file(&link) {
                    Ok(()) => Response::Ok(vec![format!("disabled {name}")]),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        Response::Ok(vec![format!("{name}: already disabled")])
                    }
                    Err(err) => Response::Err(format!("cannot disable {name}: {err}")),
                }
            }
        }
    }

    /// Called for every reaped child; acts only when `pid` is a service main
    /// process.
    pub fn on_child_exit(
        &mut self,
        pid: u32,
        exit: Option<ChildExit>,
        now: Instant,
        rt: &mut Runtime,
    ) {
        let name = match self
            .services
            .iter()
            .find(|(_, service)| service.pid == Some(pid))
            .map(|(name, _)| name.clone())
        {
            Some(name) => name,
            None => return,
        };
        let cgroups = self.cgroups.clone();
        let service = self.services.get_mut(&name).expect("service exists");

        service.pid = None;
        let successful = matches!(exit, Some(ChildExit::Exited(0)));

        if service.stop_requested {
            service.started_at = None;
            service.pending_exec.clear();
            let _ = rt.notify.unregister(&rt.epoll, &name);
            set_state(service, ServiceState::Stopped);
            return;
        }

        if service.unit.service.service_type == ServiceType::Oneshot && successful {
            if let Some(next_cmd) = service.pending_exec.pop_front() {
                let unit = service.unit.clone();
                let procs_path = service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs"));
                let identity = match users::resolve_identity(
                    unit.service.user.as_deref(),
                    unit.service.group.as_deref(),
                ) {
                    Ok(identity) => identity,
                    Err(err) => {
                        log::error(format_args!("{name}: {err}"));
                        service.pending_exec.clear();
                        handle_service_exit(service, now, false);
                        return;
                    }
                };
                let env = unit.service.environment.clone();
                match spawn_service_exec(
                    &name,
                    &next_cmd,
                    &unit,
                    procs_path.as_deref(),
                    &env,
                    &identity,
                    rt,
                ) {
                    Ok(pid) => {
                        service.pid = Some(pid);
                        let cgroup_label = service
                            .cgroup_dir
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "none".to_string());
                        log::info(format_args!(
                            "started {name} (pid {pid}, cgroup={cgroup_label})"
                        ));
                        return;
                    }
                    Err(err) => {
                        log::error(format_args!(
                            "{name}: failed to spawn next ExecStart: {err}"
                        ));
                        service.pending_exec.clear();
                        handle_service_exit(service, now, false);
                        return;
                    }
                }
            }
        } else if service.unit.service.service_type == ServiceType::Oneshot && !successful {
            service.pending_exec.clear();
        }

        if service.unit.service.service_type == ServiceType::Forking && successful {
            service.started_at = None;
            if let Some(pid_file) = service.unit.service.pid_file.clone() {
                match read_pid_file(&pid_file) {
                    Ok(daemon_pid) => {
                        service.pid = Some(daemon_pid);
                        log::info(format_args!(
                            "{name}: forking parent exited 0; main pid from PIDFile {pid_file}: {daemon_pid}"
                        ));
                    }
                    Err(err) => {
                        log::warn(format_args!(
                            "{name}: forking parent exited 0; cannot read PIDFile {pid_file}: {err}; tracking via cgroup only"
                        ));
                    }
                }
            } else {
                log::info(format_args!(
                    "{name}: forking parent exited 0; service stays running (cgroup managed, no PIDFile)"
                ));
            }
            return;
        }

        handle_service_exit(service, now, successful);
        let _ = rt.notify.unregister(&rt.epoll, &name);

        // Clean up the cgroup after the main process exited: kill leftovers
        // (e.g. background children) and drop the directory.
        if let Some(cg) = &cgroups {
            let pids = cg.pids(&name);
            if !pids.is_empty() {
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
            let _ = cg.remove_unit(&name);
            service.cgroup_dir = None;
        }
    }

    fn start_service(&mut self, name: &str, rt: &mut Runtime, now: Instant) {
        let cgroups = self.cgroups.clone();
        let Some(service) = self.services.get_mut(name) else {
            return;
        };
        if service.pid.is_some() {
            return;
        }

        if !service.start_limiter.can_start(now) {
            let count = service.start_limiter.recent_count(now);
            let interval = service.start_limiter.interval();
            log::error(format_args!(
                "start limit reached for {name}: {count} starts within {}; giving up",
                format_interval(interval)
            ));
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
                    fail_start(service, &cgroups, name, now);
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
                fail_start(service, &cgroups, name, now);
                return;
            }
        };

        service.start_limiter.record(now);
        service.stop_requested = false;
        service.pending_exec.clear();
        set_state(service, ServiceState::Starting);

        // Build the service environment: unit Environment=/EnvironmentFile=
        // (the child itself starts from a clean environment with a default PATH).
        let mut env = unit.service.environment.clone();

        // Type=notify gets a per-unit Unix datagram socket exported as
        // NOTIFY_SOCKET.
        if unit.service.service_type == ServiceType::Notify {
            match rt.notify.register(&rt.epoll, name) {
                Ok(path) => {
                    env.insert("NOTIFY_SOCKET".to_string(), path.display().to_string());
                }
                Err(err) => {
                    log::error(format_args!("{name}: cannot create NOTIFY_SOCKET: {err}"));
                    service.start_limiter.record(now);
                    fail_start(service, &cgroups, name, now);
                    return;
                }
            }
        }

        // ExecStartPre= commands run synchronously before the main process;
        // their stdout/stderr is captured through the unit log prefix.
        for pre in &unit.service.exec_start_pre {
            let result = run_hook(
                name,
                "ExecStartPre",
                pre,
                &unit,
                procs_path.as_deref(),
                &env,
                &identity,
                HOOK_TIMEOUT,
                rt,
            );
            match result {
                Ok(Some(ChildExit::Exited(0))) => {
                    log::info(format_args!("{name}: ExecStartPre exited with code 0"));
                }
                Ok(_) if pre.flags.ignore_failure => {
                    log::warn(format_args!(
                        "{name}: ExecStartPre failed (ignored due to '-' prefix)"
                    ));
                }
                Ok(_) => {
                    log::error(format_args!("{name}: ExecStartPre failed"));
                    let _ = rt.notify.unregister(&rt.epoll, name);
                    fail_start(service, &cgroups, name, now);
                    return;
                }
                Err(err) => {
                    log::error(format_args!("{name}: ExecStartPre failed: {err}"));
                    let _ = rt.notify.unregister(&rt.epoll, name);
                    fail_start(service, &cgroups, name, now);
                    return;
                }
            }
        }

        if unit.service.exec_start.is_empty() {
            log::error(format_args!("{name}: no ExecStart= defined"));
            let _ = rt.notify.unregister(&rt.epoll, name);
            fail_start(service, &cgroups, name, now);
            return;
        }
        if unit.service.exec_start.len() > 1 && unit.service.service_type != ServiceType::Oneshot {
            log::warn(format_args!(
                "{name}: multiple ExecStart= lines; only the first is used for Type={}",
                unit.service.service_type
            ));
        }
        let main_cmd = unit.service.exec_start[0].clone();
        service.pending_exec = unit.service.exec_start[1..].iter().cloned().collect();

        match spawn_service_exec(
            name,
            &main_cmd,
            &unit,
            procs_path.as_deref(),
            &env,
            &identity,
            rt,
        ) {
            Ok(pid) => {
                service.pid = Some(pid);
                service.started_at = Some(now);
                service.restart_deadline = None;
                let cgroup_label = cgroup_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "none".to_string());
                log::info(format_args!(
                    "started {name} (pid {pid}, cgroup={cgroup_label})"
                ));
                match unit.service.service_type {
                    ServiceType::Notify => {
                        // Stay in Starting until the service sends READY=1.
                        log::warn(format_args!("{name}: waiting for READY=1 on NOTIFY_SOCKET"));
                    }
                    ServiceType::Forking => {
                        set_state(service, ServiceState::Running);
                        log::warn(format_args!(
                            "{name}: Type=forking readiness approximated by parent exit (Milestone 4)"
                        ));
                    }
                    _ => set_state(service, ServiceState::Running),
                }
            }
            Err(err) => {
                log::error(format_args!("{name}: failed to spawn ExecStart: {err}"));
                let _ = rt.notify.unregister(&rt.epoll, name);
                fail_start(service, &cgroups, name, now);
            }
        }
    }

    fn stop_unit(&mut self, name: &str, rt: &mut Runtime, grace: Duration) {
        let cgroups = self.cgroups.clone();
        let has_processes = {
            let Some(service) = self.services.get_mut(name) else {
                return;
            };
            service.stop_requested = true;
            service.restart_deadline = None;
            let cgroup_pids = cgroups.as_ref().map(|cg| cg.pids(name).len()).unwrap_or(0);
            service.pid.is_some() || cgroup_pids > 0
        };

        if !has_processes {
            let service = self.services.get_mut(name).expect("service exists");
            if matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting
            ) {
                set_state(service, ServiceState::Stopping);
            }
            set_state(service, ServiceState::Stopped);
            service.pending_exec.clear();
            if let Some(cg) = &cgroups {
                let _ = cg.remove_unit(name);
            }
            service.cgroup_dir = None;
            let _ = rt.notify.unregister(&rt.epoll, name);
            return;
        }

        {
            let service = self.services.get_mut(name).expect("service exists");
            if matches!(
                service.state,
                ServiceState::Running | ServiceState::Starting
            ) {
                set_state(service, ServiceState::Stopping);
            }
        }

        let (unit, main_pid, procs_path) = {
            let service = self.services.get(name).expect("service exists");
            (
                service.unit.clone(),
                service.pid,
                service.cgroup_dir.as_ref().map(|d| d.join("cgroup.procs")),
            )
        };

        // ExecStop= runs first, with $MAINPID substituted, when we have a pid.
        // Its output is captured through the unit log prefix like a hook.
        if !unit.service.exec_stop.is_empty() && main_pid.is_some() {
            let identity = users::resolve_identity(
                unit.service.user.as_deref(),
                unit.service.group.as_deref(),
            )
            .unwrap_or_default();
            for stop_cmd in &unit.service.exec_stop {
                let mut cmd = stop_cmd.clone();
                if let Some(pid) = main_pid {
                    cmd.with_main_pid(pid);
                }
                match run_hook(
                    name,
                    "ExecStop",
                    &cmd,
                    &unit,
                    procs_path.as_deref(),
                    &unit.service.environment,
                    &identity,
                    grace.max(Duration::from_millis(100)),
                    rt,
                ) {
                    Ok(Some(exit)) => {
                        log::info(format_args!("{name}: ExecStop exited {}", exit.describe()))
                    }
                    Ok(None) => {
                        log::warn(format_args!("{name}: ExecStop ended without exit status"));
                    }
                    Err(err) => {
                        log::warn(format_args!("{name}: ExecStop failed: {err}"));
                    }
                }
            }
        }

        // SIGTERM every process in the unit cgroup (and the main pid).
        let mut pids: BTreeSet<i32> = BTreeSet::new();
        if let Some(cg) = &cgroups {
            for pid in cg.pids(name) {
                pids.insert(pid);
            }
        }
        if let Some(pid) = self.services.get(name).and_then(|s| s.pid) {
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

        // Wait up to the grace period for everything to exit.
        let deadline = Instant::now() + grace;
        loop {
            reap_and_dispatch(Some(self), rt, Instant::now());
            let cgroup_has_pids = cgroups.as_ref().is_some_and(|cg| !cg.pids(name).is_empty());
            let main_alive = self
                .services
                .get(name)
                .is_some_and(|service| service.pid.is_some());
            if !cgroup_has_pids && !main_alive {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Anything still alive gets cgroup.kill (or SIGKILL without cgroups).
        let remaining: Vec<i32> = cgroups.as_ref().map(|cg| cg.pids(name)).unwrap_or_default();
        let main_alive = self.services.get(name).and_then(|s| s.pid);
        if !remaining.is_empty() {
            if let Some(cg) = &cgroups {
                match cg.kill_unit(name) {
                    Ok(()) => log::info(format_args!(
                        "sent cgroup.kill to {name} ({} remaining process(es))",
                        remaining.len()
                    )),
                    Err(err) => log::error(format_args!("{name}: cgroup.kill failed: {err}")),
                }
            }
        } else if let Some(pid) = main_alive {
            log::warn(format_args!("{name}: sending SIGKILL to pid {pid}"));
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }

        // Wait briefly for the killed processes to be reaped.
        let kill_deadline = Instant::now() + Duration::from_secs(1);
        loop {
            reap_and_dispatch(Some(self), rt, Instant::now());
            let cgroup_has_pids = cgroups.as_ref().is_some_and(|cg| !cg.pids(name).is_empty());
            let main_alive = self
                .services
                .get(name)
                .is_some_and(|service| service.pid.is_some());
            if !cgroup_has_pids && !main_alive {
                break;
            }
            if Instant::now() >= kill_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        if let Some(cg) = &cgroups
            && let Err(err) = cg.remove_unit(name)
            && err.kind() != io::ErrorKind::NotFound
        {
            log::warn(format_args!("{name}: cannot remove cgroup: {err}"));
        }
        let service = self.services.get_mut(name).expect("service exists");
        service.cgroup_dir = None;
        service.pending_exec.clear();
        if service.state != ServiceState::Stopped {
            set_state(service, ServiceState::Stopped);
        }
        let _ = rt.notify.unregister(&rt.epoll, name);
    }

    /// Check for `Type=forking` units that kept running under cgroup management
    /// (no main pid tracked) and whose cgroup became empty.
    pub fn check_cgroups(&mut self, rt: &mut Runtime, now: Instant) {
        let Some(cgroups) = self.cgroups.clone() else {
            return;
        };
        let candidates: Vec<String> = self
            .services
            .iter()
            .filter(|(_, service)| {
                service.state == ServiceState::Running
                    && service.pid.is_none()
                    && service.cgroup_dir.is_some()
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in candidates {
            if cgroups.is_populated(&name) != Some(false) {
                continue;
            }
            // Re-check after borrowing.
            let Some(service) = self.services.get_mut(&name) else {
                continue;
            };
            if service.state != ServiceState::Running {
                continue;
            }
            log::info(format_args!(
                "{name}: cgroup is empty; forking service exited"
            ));
            handle_service_exit(service, now, true);
            let _ = rt.notify.unregister(&rt.epoll, &name);
            let _ = cgroups.remove_unit(&name);
            service.cgroup_dir = None;
        }
    }
}

/// Format a duration for logs: `10s` when whole seconds, otherwise `250ms`.
fn format_interval(duration: Duration) -> String {
    if duration.subsec_millis() == 0 {
        format!("{}s", duration.as_secs())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

/// Read a pid from a `PIDFile=`, retrying briefly in case the daemon writes
/// it just after the parent exits.
fn read_pid_file(path: &str) -> io::Result<u32> {
    let mut last_err: Option<io::Error> = None;
    for attempt in 0..20 {
        match std::fs::read_to_string(path) {
            Ok(content) => {
                let trimmed = content.trim();
                return trimmed.parse::<u32>().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid pid '{trimmed}' in {path}"),
                    )
                });
            }
            Err(err) => {
                last_err = Some(err);
                if attempt < 19 {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("PIDFile not found: {path}"),
        )
    }))
}

/// One non-blocking pipe used to capture `ExecStartPre=`/`ExecStop=` output.
struct HookPipe {
    unit: String,
    fd: OwnedFd,
    buffer: LineBuffer,
    eof: bool,
}

impl HookPipe {
    fn new(unit: &str, fd: OwnedFd) -> Self {
        let _ = rustix::io::ioctl_fionbio(&fd, true);
        Self {
            unit: unit.to_string(),
            fd,
            buffer: LineBuffer::new(LOG_BUFFER_LIMIT),
            eof: false,
        }
    }

    fn drain(&mut self) {
        if self.eof {
            return;
        }
        loop {
            let mut chunk = [0u8; 4096];
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    chunk.as_mut_ptr() as *mut libc::c_void,
                    chunk.len(),
                )
            };
            if n > 0 {
                for line in self.buffer.feed(&chunk[..n as usize]) {
                    log::service(&self.unit, &line);
                }
            } else if n == 0 {
                for line in self.buffer.finish() {
                    log::service(&self.unit, &line);
                }
                self.eof = true;
                break;
            } else {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EAGAIN) => break,
                    Some(libc::EINTR) => continue,
                    _ => {
                        self.eof = true;
                        break;
                    }
                }
            }
        }
    }

    fn is_eof(&self) -> bool {
        self.eof
    }
}

/// Run a short-lived hook (`ExecStartPre=`, `ExecStop=`) while capturing its
/// stdout/stderr into the unit log prefix.
#[allow(clippy::too_many_arguments)]
fn run_hook(
    name: &str,
    kind: &str,
    cmd: &ExecCommand,
    unit: &Unit,
    procs_path: Option<&Path>,
    env: &BTreeMap<String, String>,
    identity: &Identity,
    timeout: Duration,
    rt: &mut Runtime,
) -> io::Result<Option<ChildExit>> {
    let label = format!("{name} ({kind})");
    let req = SpawnRequest {
        argv: &cmd.argv,
        label: &label,
        cgroup_procs: procs_path,
        capture_output: true,
        env: Some(env),
        working_directory: unit.service.working_directory.as_deref().map(Path::new),
        identity: Some(identity),
    };
    let spawned = rt.children.spawn(&req)?;
    let pid = spawned.pid;
    let mut pipes: Vec<HookPipe> = Vec::new();
    if let Some(stdout) = spawned.stdout {
        pipes.push(HookPipe::new(name, stdout));
    }
    if let Some(stderr) = spawned.stderr {
        pipes.push(HookPipe::new(name, stderr));
    }

    let deadline = Instant::now() + timeout;
    let mut exit: Option<Option<ChildExit>> = None;
    loop {
        for pipe in &mut pipes {
            pipe.drain();
        }
        let all_pipes_done = pipes.iter().all(HookPipe::is_eof);
        if exit.is_none() {
            match rt.children.try_wait(pid)? {
                WaitOutcome::Exited(status) => exit = Some(status),
                WaitOutcome::Running => {}
            }
        }
        if exit.is_some() && all_pipes_done {
            break;
        }
        if Instant::now() >= deadline {
            log::warn(format_args!(
                "{name}: {kind} timed out after {}ms; killing",
                timeout.as_millis()
            ));
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            let _ = rt.children.wait(pid);
            for pipe in &mut pipes {
                pipe.drain();
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{kind} timed out"),
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for pipe in &mut pipes {
        pipe.drain();
    }
    Ok(exit.flatten())
}

/// Spawn one `ExecStart=` command with log capture, and register its pipes.
fn spawn_service_exec(
    name: &str,
    cmd: &ExecCommand,
    unit: &Unit,
    procs_path: Option<&Path>,
    env: &BTreeMap<String, String>,
    identity: &Identity,
    rt: &mut Runtime,
) -> io::Result<u32> {
    let req = SpawnRequest {
        argv: &cmd.argv,
        label: name,
        cgroup_procs: procs_path,
        capture_output: true,
        env: Some(env),
        working_directory: unit.service.working_directory.as_deref().map(Path::new),
        identity: Some(identity),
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

/// Reap all children, log their exit, and dispatch service main-pid exits to
/// the supervisor.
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
        }
        Err(err) => {
            log::warn(format_args!("{}: {err}", service.unit.name));
            service.state = next;
        }
    }
}

/// Handle the exit (or failed start) of a service's main process: apply
/// restart policy with exponential backoff, or move to Stopped/Failed.
fn handle_service_exit(service: &mut Service, now: Instant, successful: bool) {
    let name = service.unit.name.clone();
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
        service.restart_deadline = Some(now + delay);
    } else if successful {
        if service.state == ServiceState::Running {
            set_state(service, ServiceState::Stopping);
        }
        set_state(service, ServiceState::Stopped);
        log::info(format_args!("{name}: stopped"));
    } else {
        set_state(service, ServiceState::Failed);
        log::error(format_args!("{name}: failed"));
    }
}

/// Handle a failed spawn or pre-command: drop the cgroup and apply exit logic.
fn fail_start(service: &mut Service, cgroups: &Option<CgroupManager>, name: &str, now: Instant) {
    if let Some(cg) = cgroups {
        let _ = cg.remove_unit(name);
    }
    service.cgroup_dir = None;
    handle_service_exit(service, now, false);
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
///
/// * Explicit `UNIT...` args: load those units (template fallback supported).
/// * No UNIT args and at least one enabled unit: load the enabled units.
/// * No UNIT args and no enabled units: load all concrete `*.service` files.
pub fn load_units(
    loader: &UnitLoader,
    cfg: &Config,
    enabled_dir: &Path,
) -> Result<Vec<Unit>, String> {
    if !cfg.units.is_empty() {
        let mut units: Vec<Unit> = Vec::new();
        for name in &cfg.units {
            let unit = loader.load(name).map_err(|err| format!("{name}: {err}"))?;
            if !units.iter().any(|existing| existing.name == unit.name) {
                units.push(unit);
            }
        }
        return Ok(units);
    }
    let enabled = enabled_unit_names(enabled_dir);
    if !enabled.is_empty() {
        let mut units = Vec::new();
        for name in enabled {
            let unit = loader.load(&name).map_err(|err| format!("{name}: {err}"))?;
            units.push(unit);
        }
        return Ok(units);
    }
    loader
        .load_all()
        .map_err(|err| format!("cannot load units: {err}"))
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
        // c is in the order but will be skipped at start time because of the
        // missing required unit; verify its requires are visible.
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
    }

    #[test]
    fn status_line_format() {
        let service = Service::new(unit("a.service", "[Service]\nExecStart=/bin/true\n"));
        assert_eq!(service.status_line(), "a.service state=stopped pid=-");
    }
}
