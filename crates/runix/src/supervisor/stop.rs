//! Graceful stop, `ExecStop=`/`ExecStopPost=`, and parallel shutdown waves.

use super::{
    Runtime, Service, StopPhase, Supervisor, pgid_alive, reap_and_dispatch, set_state,
    spawn_captured,
};
use crate::log;
use runix_core::state::ServiceState;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, Instant};

impl Supervisor {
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

    pub(super) fn enter_terminate_phase(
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

    pub(super) fn advance_stops(&mut self, rt: &mut Runtime, now: Instant, grace: Duration) {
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

    pub(super) fn advance_stop(
        &mut self,
        name: &str,
        rt: &mut Runtime,
        now: Instant,
        grace: Duration,
    ) {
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

    pub(super) fn spawn_next_stop_post(
        &mut self,
        name: &str,
        rt: &mut Runtime,
        now: Instant,
    ) -> bool {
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

    pub(super) fn finalize_stop(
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

    pub(super) fn finish_stop(&mut self, name: &str, rt: &mut Runtime, now: Instant) {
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
}

fn is_service_stopped_for_shutdown(service: &Service) -> bool {
    matches!(service.state, ServiceState::Stopped | ServiceState::Failed)
        && service.stop_phase.is_none()
        && service.stop_exec_pid.is_none()
        && service.stop_post_pid.is_none()
}
