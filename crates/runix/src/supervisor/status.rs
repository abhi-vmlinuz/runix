//! Status, blame, and `why` rendering helpers for [`Supervisor`].

use super::{Service, Supervisor, request_unit_name};
use crate::logs::LogRegistry;
use runix_core::state::{ChildExit, ServiceState};
use runix_core::units::ServiceType;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

impl Supervisor {
    /// Overview table plus a state-count summary for `runixctl status`.
    ///
    /// Keeps unit names at column 0 with plain state strings so piped callers
    /// and shell tests can grep cleanly; `runixctl` adds glyphs, colors, and
    /// moves the summary to the top on interactive TTYs.
    pub(super) fn status_overview_lines(&self, now: Instant, inspect_files: bool) -> Vec<String> {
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
    pub(super) fn blame_lines(&self) -> Vec<String> {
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
    pub(super) fn unit_status_lines(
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

    pub(super) fn why_reason_for(&self, service: &Service) -> String {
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

    pub(super) fn why_lines(&self, target: Option<&str>) -> Result<Vec<String>, String> {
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
}

/// Format a duration for logs: `10s` when whole seconds, otherwise `250ms`.
pub(super) fn format_interval(duration: Duration) -> String {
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
