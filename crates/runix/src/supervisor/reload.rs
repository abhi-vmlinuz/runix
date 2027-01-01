//! On-demand unit loading, live reload staging/validation, and graph building.

use super::{Service, StagedUnitReload, Supervisor, request_unit_name};
use crate::log;
use runix_core::cli::Config;
use runix_core::paths;
use runix_core::state::ServiceState;
use runix_core::units::{GraphError, RequirementKind, Unit, UnitGraph, UnitLoader};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

impl Supervisor {
    /// Load a unit from the unit directories into the running supervisor if it
    /// is not already loaded, recomputing the ordering graph. Required and
    /// wanted dependencies that exist on disk are loaded too.
    pub(super) fn ensure_unit_loaded(&mut self, name: &str) -> Result<(), String> {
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
    pub(super) fn stage_unit_reload(&self, name: &str) -> Result<StagedUnitReload, String> {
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
    pub(super) fn apply_unit_reload(&mut self, staged: StagedUnitReload) -> Result<(), String> {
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
    pub(super) fn add_loaded_unit(&mut self, unit: Unit) -> Result<(), String> {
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
}

/// Log unit parse warnings. Unknown/ignored directives are sent at `info` so
/// they stay in `/run/runix/runix.log` without flooding `tty1` at
/// `runix.log_level=warn`; semantic mapping warnings remain at `warn`.
pub(super) fn log_unit_warnings(name: &str, warnings: &[String]) {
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
pub(super) fn build_graph_state(mut units: Vec<Unit>) -> Result<GraphState, String> {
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
pub(super) fn apply_implicit_dbus_ordering(units: &mut [Unit]) {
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
