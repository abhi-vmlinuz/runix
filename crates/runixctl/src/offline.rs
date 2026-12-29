//! Offline pre-boot validation (`runixctl check`) and dependency graph export
//! (`runixctl graph`).
//!
//! Runs entirely in `runixctl` using `runix-core`'s pure unit parser and
//! `UnitGraph` so PID 1 stays untouched and configurations are validated with
//! the exact same rules the supervisor uses at boot.

use runix_core::paths;
use runix_core::units::{
    GraphError, RequirementKind, Unit, UnitGraph, UnitLoader, normalize_unit_name, valid_unit_name,
};
use std::collections::{BTreeSet, VecDeque};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Supported output formats for `runixctl graph`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphFormat {
    Ascii,
    Dot,
    Mermaid,
    Json,
}

impl GraphFormat {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "ascii" | "text" => Ok(Self::Ascii),
            "dot" | "graphviz" => Ok(Self::Dot),
            "mermaid" => Ok(Self::Mermaid),
            "json" => Ok(Self::Json),
            other => Err(format!(
                "unknown graph format '{other}' (expected ascii, dot, mermaid, or json)"
            )),
        }
    }
}

/// Parsed offline subcommand (`check` or `graph`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineCmd {
    Check {
        root: Option<PathBuf>,
        unit_dirs: Vec<PathBuf>,
        enabled_dir: PathBuf,
        json: bool,
    },
    Graph {
        unit_dirs: Vec<PathBuf>,
        enabled_dir: PathBuf,
        format: GraphFormat,
        root: Option<String>,
    },
}

/// Parse arguments following `check`.
pub fn parse_check<I>(args: I) -> Result<Option<OfflineCmd>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut root: Option<PathBuf> = None;
    let mut unit_dirs = Vec::new();
    let mut enabled_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--json" => json = true,
            "--root" => {
                let value = it.next().ok_or("--root requires a path")?;
                if value.is_empty() {
                    return Err("--root requires a non-empty path".to_string());
                }
                root = Some(PathBuf::from(value));
            }
            "--unit-dir" => {
                let value = it.next().ok_or("--unit-dir requires a path")?;
                if value.is_empty() {
                    return Err("--unit-dir requires a non-empty path".to_string());
                }
                unit_dirs.push(PathBuf::from(value));
            }
            "--enabled-dir" => {
                let value = it.next().ok_or("--enabled-dir requires a path")?;
                if value.is_empty() {
                    return Err("--enabled-dir requires a non-empty path".to_string());
                }
                enabled_dir = Some(PathBuf::from(value));
            }
            other => return Err(format!("unknown check argument: {other}")),
        }
    }
    let prefix = |abs: &str| -> PathBuf {
        match &root {
            Some(base) => base.join(abs.trim_start_matches('/')),
            None => PathBuf::from(abs),
        }
    };
    if unit_dirs.is_empty() {
        unit_dirs = paths::DEFAULT_UNIT_DIRS.iter().map(|p| prefix(p)).collect();
    }
    let enabled_dir = enabled_dir.unwrap_or_else(|| prefix(paths::ENABLED_DIR));
    Ok(Some(OfflineCmd::Check {
        root,
        unit_dirs,
        enabled_dir,
        json,
    }))
}

/// Parse arguments following `graph`.
pub fn parse_graph<I>(args: I) -> Result<Option<OfflineCmd>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut unit_dirs = Vec::new();
    let mut enabled_dir = PathBuf::from(paths::ENABLED_DIR);
    let mut format = GraphFormat::Ascii;
    let mut root: Option<String> = None;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--format" => {
                let value = it.next().ok_or("--format requires a value")?;
                format = GraphFormat::parse(&value)?;
            }
            "--unit-dir" => {
                let value = it.next().ok_or("--unit-dir requires a path")?;
                if value.is_empty() {
                    return Err("--unit-dir requires a non-empty path".to_string());
                }
                unit_dirs.push(PathBuf::from(value));
            }
            "--enabled-dir" => {
                let value = it.next().ok_or("--enabled-dir requires a path")?;
                if value.is_empty() {
                    return Err("--enabled-dir requires a non-empty path".to_string());
                }
                enabled_dir = PathBuf::from(value);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown graph option: {other}"));
            }
            other => {
                if root.is_some() {
                    return Err("graph accepts at most one unit name".to_string());
                }
                root = Some(normalize_unit_name(other));
            }
        }
    }
    if unit_dirs.is_empty() {
        unit_dirs = paths::DEFAULT_UNIT_DIRS.iter().map(PathBuf::from).collect();
    }
    Ok(Some(OfflineCmd::Graph {
        unit_dirs,
        enabled_dir,
        format,
        root,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: &'static str,
    pub unit: Option<String>,
    pub message: String,
}

#[derive(Debug)]
struct LoadedUnits {
    units: Vec<Unit>,
    errors: Vec<Finding>,
    warnings: Vec<Finding>,
    source_label: String,
}

fn enabled_unit_names(enabled_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(enabled_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.ends_with(".service") || name.ends_with(".socket") || name.ends_with(".timer")
        })
        .collect();
    names.sort();
    names
}

fn load_units(unit_dirs: &[PathBuf], enabled_dir: &Path) -> LoadedUnits {
    let loader = UnitLoader::new(unit_dirs.to_vec());
    let enabled = enabled_unit_names(enabled_dir);
    let mut units = Vec::new();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !enabled.is_empty() {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<String> = enabled.into_iter().collect();
        while let Some(name) = queue.pop_front() {
            let canonical = normalize_unit_name(&name);
            if !valid_unit_name(&canonical) {
                errors.push(Finding {
                    severity: "fail",
                    unit: Some(name),
                    message: "invalid unit name".to_string(),
                });
                continue;
            }
            if !seen.insert(canonical.clone()) {
                continue;
            }
            match loader.load(&canonical) {
                Ok(unit) => {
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
                Err(err) => {
                    errors.push(Finding {
                        severity: "fail",
                        unit: Some(canonical),
                        message: err.to_string(),
                    });
                }
            }
        }
        return LoadedUnits {
            units,
            errors,
            warnings,
            source_label: format!("enabled: {}", enabled_dir.display()),
        };
    }

    match loader.load_all() {
        Ok(loaded) => {
            units = loaded;
        }
        Err(err) => {
            errors.push(Finding {
                severity: "fail",
                unit: None,
                message: err.to_string(),
            });
        }
    }
    if units.is_empty() && errors.is_empty() {
        warnings.push(Finding {
            severity: "warn",
            unit: None,
            message: "no units found in configured unit directories".to_string(),
        });
    }
    LoadedUnits {
        units,
        errors,
        warnings,
        source_label: "unit-dirs".to_string(),
    }
}

fn check_exec_path(
    unit: &Unit,
    root: Option<&Path>,
    warnings: &mut Vec<Finding>,
    errors: &mut Vec<Finding>,
) {
    let has_condition = !unit.unit.condition_path_exists.is_empty()
        || !unit.unit.condition_path_is_directory.is_empty();
    for cmd in &unit.service.exec_start {
        if !cmd.executable.starts_with('/') {
            continue;
        }
        let resolved = match root {
            Some(base) => base.join(cmd.executable.trim_start_matches('/')),
            None => PathBuf::from(&cmd.executable),
        };
        let problem = match std::fs::metadata(&resolved) {
            Ok(meta) if meta.permissions().mode() & 0o111 == 0 => {
                Some(format!("ExecStart is not executable: {}", cmd.executable))
            }
            Ok(_) => None,
            Err(_) => Some(format!("ExecStart binary not found: {}", cmd.executable)),
        };
        if let Some(message) = problem {
            let finding = Finding {
                severity: if cmd.flags.ignore_failure || has_condition {
                    "warn"
                } else {
                    "fail"
                },
                unit: Some(unit.name.clone()),
                message,
            };
            if finding.severity == "fail" {
                errors.push(finding);
            } else {
                warnings.push(finding);
            }
        }
    }
}

/// Run `runixctl check`, returning `(lines, exit_ok)`.
pub fn run_check(
    root: Option<&Path>,
    unit_dirs: &[PathBuf],
    enabled_dir: &Path,
    json: bool,
) -> (Vec<String>, bool) {
    let mut loaded = load_units(unit_dirs, enabled_dir);
    let mut errors = std::mem::take(&mut loaded.errors);
    let mut warnings = std::mem::take(&mut loaded.warnings);

    for unit in &loaded.units {
        for warn in &unit.warnings {
            warnings.push(Finding {
                severity: "warn",
                unit: Some(unit.name.clone()),
                message: warn.clone(),
            });
        }
        check_exec_path(unit, root, &mut warnings, &mut errors);
    }

    let graph = UnitGraph::from_units(loaded.units.iter().cloned());
    let start_order = match graph.start_order() {
        Ok(order) => Some(order),
        Err(GraphError::Cycle { path }) => {
            errors.push(Finding {
                severity: "fail",
                unit: None,
                message: format!("dependency cycle: {}", path.join(" -> ")),
            });
            None
        }
    };

    for (unit_name, dep, kind) in graph.missing_requirements() {
        match kind {
            RequirementKind::Requires => errors.push(Finding {
                severity: "fail",
                unit: Some(unit_name.clone()),
                message: format!("requires missing unit {dep}"),
            }),
            RequirementKind::Wants => warnings.push(Finding {
                severity: "warn",
                unit: Some(unit_name.clone()),
                message: format!("wants missing unit {dep}"),
            }),
        }
    }

    let ok = errors.is_empty();
    if json {
        let mut out = String::from("{\"ok\":");
        out.push_str(if ok { "true" } else { "false" });
        out.push_str(&format!(",\"units\":{},\"errors\":[", loaded.units.len()));
        push_findings_json(&mut out, &errors);
        out.push_str("],\"warnings\":[");
        push_findings_json(&mut out, &warnings);
        out.push_str("],\"order\":[");
        if let Some(order) = &start_order {
            for (i, u) in order.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, u);
            }
        }
        out.push_str("]}");
        return (vec![out], ok);
    }

    let mut lines = vec![format!(
        "checked {} unit(s) ({})",
        loaded.units.len(),
        loaded.source_label
    )];
    for f in &errors {
        match &f.unit {
            Some(u) => lines.push(format!("  FAIL  {u}: {}", f.message)),
            None => lines.push(format!("  FAIL  {}", f.message)),
        }
    }
    for f in &warnings {
        match &f.unit {
            Some(u) => lines.push(format!("  WARN  {u}: {}", f.message)),
            None => lines.push(format!("  WARN  {}", f.message)),
        }
    }
    if ok {
        lines.push(format!("result: ok ({} warning(s))", warnings.len()));
    } else {
        lines.push(format!(
            "result: FAILED ({} error(s), {} warning(s))",
            errors.len(),
            warnings.len()
        ));
    }
    (lines, ok)
}

fn subgraph_nodes(graph: &UnitGraph, root: &str) -> Result<BTreeSet<String>, String> {
    if !graph.contains(root) {
        return Err(format!("unit not found in graph: {root}"));
    }
    let mut keep = BTreeSet::new();
    let mut queue = VecDeque::new();
    keep.insert(root.to_string());
    queue.push_back(root.to_string());
    while let Some(cur) = queue.pop_front() {
        for (unit, dep, _) in graph.requirements() {
            if unit == &cur && keep.insert(dep.clone()) {
                queue.push_back(dep.clone());
            }
        }
        for (before, after) in graph.ordering_edges() {
            if after == &cur && keep.insert(before.clone()) {
                queue.push_back(before.clone());
            }
        }
    }
    Ok(keep)
}

/// Run `runixctl graph`, returning rendered lines.
pub fn run_graph(
    unit_dirs: &[PathBuf],
    enabled_dir: &Path,
    format: GraphFormat,
    root: Option<&str>,
) -> Result<Vec<String>, String> {
    let loaded = load_units(unit_dirs, enabled_dir);
    let graph = UnitGraph::from_units(loaded.units);
    let keep = match root {
        Some(name) => Some(subgraph_nodes(&graph, name)?),
        None => None,
    };
    let in_scope = |name: &str| keep.as_ref().is_none_or(|s| s.contains(name));
    let mut nodes: Vec<String> = graph
        .units()
        .keys()
        .filter(|n| in_scope(n))
        .cloned()
        .collect();
    nodes.sort();

    let order: Vec<String> = match graph.start_order() {
        Ok(full) => full.into_iter().filter(|n| in_scope(n)).collect(),
        Err(GraphError::Cycle { path }) => {
            return Err(format!("dependency cycle: {}", path.join(" -> ")));
        }
    };

    let req_edges: Vec<(&str, &str, RequirementKind)> = graph
        .requirements()
        .iter()
        .filter(|(u, d, _)| in_scope(u) && in_scope(d))
        .map(|(u, d, k)| (u.as_str(), d.as_str(), *k))
        .collect();
    let ord_edges: Vec<(&str, &str)> = graph
        .ordering_edges()
        .iter()
        .filter(|(b, a)| in_scope(b) && in_scope(a))
        .map(|(b, a)| (b.as_str(), a.as_str()))
        .collect();
    let missing: Vec<(&str, &str, RequirementKind)> = graph
        .missing_requirements()
        .iter()
        .filter(|(u, _, _)| in_scope(u))
        .map(|(u, d, k)| (u.as_str(), d.as_str(), *k))
        .collect();

    let mut lines = Vec::new();
    match format {
        GraphFormat::Ascii => {
            lines.push(format!("start order ({} unit(s)):", order.len()));
            for (i, u) in order.iter().enumerate() {
                lines.push(format!("  {}. {u}", i + 1));
            }
            if !req_edges.is_empty() || !ord_edges.is_empty() || !missing.is_empty() {
                lines.push("edges:".to_string());
                for (u, d, k) in &req_edges {
                    let kind = match k {
                        RequirementKind::Requires => "requires",
                        RequirementKind::Wants => "wants",
                    };
                    lines.push(format!("  {u} --{kind}--> {d}"));
                }
                for (b, a) in &ord_edges {
                    lines.push(format!("  {b} --before--> {a}"));
                }
                for (u, d, k) in &missing {
                    let kind = match k {
                        RequirementKind::Requires => "missing-requires",
                        RequirementKind::Wants => "missing-wants",
                    };
                    lines.push(format!("  {u} --{kind}--> {d}"));
                }
            }
        }
        GraphFormat::Dot => {
            lines.push("digraph runix {".to_string());
            lines.push("  rankdir=TB;".to_string());
            for u in &nodes {
                lines.push(format!("  \"{}\";", escape_dot(u)));
            }
            for (u, d, k) in &req_edges {
                let label = match k {
                    RequirementKind::Requires => "requires",
                    RequirementKind::Wants => "wants",
                };
                lines.push(format!(
                    "  \"{}\" -> \"{}\" [label=\"{label}\"];",
                    escape_dot(u),
                    escape_dot(d)
                ));
            }
            for (b, a) in &ord_edges {
                lines.push(format!(
                    "  \"{}\" -> \"{}\" [style=dashed,label=\"before\"];",
                    escape_dot(b),
                    escape_dot(a)
                ));
            }
            for (u, d, k) in &missing {
                let label = match k {
                    RequirementKind::Requires => "missing requires",
                    RequirementKind::Wants => "missing wants",
                };
                lines.push(format!(
                    "  \"{}\" -> \"{}\" [color=red,style=dotted,label=\"{label}\"];",
                    escape_dot(u),
                    escape_dot(d)
                ));
            }
            lines.push("}".to_string());
        }
        GraphFormat::Mermaid => {
            lines.push("flowchart TD".to_string());
            for (idx, u) in nodes.iter().enumerate() {
                lines.push(format!("  n{idx}[\"{}\"]", escape_dot(u)));
            }
            let id_of = |name: &str| {
                nodes
                    .iter()
                    .position(|n| n == name)
                    .map(|i| format!("n{i}"))
                    .unwrap_or_else(|| format!("m[\"{}\"]", escape_dot(name)))
            };
            for (u, d, k) in &req_edges {
                let label = match k {
                    RequirementKind::Requires => "requires",
                    RequirementKind::Wants => "wants",
                };
                lines.push(format!("  {} -->|{label}| {}", id_of(u), id_of(d)));
            }
            for (b, a) in &ord_edges {
                lines.push(format!("  {} -.->|before| {}", id_of(b), id_of(a)));
            }
        }
        GraphFormat::Json => {
            let mut out = String::from("{\"nodes\":[");
            for (i, u) in nodes.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, u);
            }
            out.push_str("],\"order\":[");
            for (i, u) in order.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, u);
            }
            out.push_str("],\"edges\":[");
            let mut first = true;
            for (u, d, k) in &req_edges {
                if !first {
                    out.push(',');
                }
                first = false;
                let kind = match k {
                    RequirementKind::Requires => "requires",
                    RequirementKind::Wants => "wants",
                };
                out.push_str("{\"from\":");
                push_json_string(&mut out, u);
                out.push_str(",\"to\":");
                push_json_string(&mut out, d);
                out.push_str(&format!(",\"kind\":\"{kind}\"}}"));
            }
            for (b, a) in &ord_edges {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str("{\"from\":");
                push_json_string(&mut out, b);
                out.push_str(",\"to\":");
                push_json_string(&mut out, a);
                out.push_str(",\"kind\":\"before\"}");
            }
            out.push_str("],\"missing\":[");
            for (i, (u, d, k)) in missing.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let kind = match k {
                    RequirementKind::Requires => "requires",
                    RequirementKind::Wants => "wants",
                };
                out.push_str("{\"from\":");
                push_json_string(&mut out, u);
                out.push_str(",\"to\":");
                push_json_string(&mut out, d);
                out.push_str(&format!(",\"kind\":\"{kind}\"}}"));
            }
            out.push_str("]}");
            lines.push(out);
        }
    }
    Ok(lines)
}

fn escape_dot(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(crate) fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_findings_json(out: &mut String, findings: &[Finding]) {
    for (i, f) in findings.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"severity\":");
        push_json_string(out, f.severity);
        out.push_str(",\"unit\":");
        match &f.unit {
            Some(u) => push_json_string(out, u),
            None => out.push_str("null"),
        }
        out.push_str(",\"message\":");
        push_json_string(out, &f.message);
        out.push('}');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_env(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "runixctl-offline-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let units = root.join("units");
        let enabled = root.join("enabled");
        std::fs::create_dir_all(&units).unwrap();
        std::fs::create_dir_all(&enabled).unwrap();
        (root, units, enabled)
    }

    #[test]
    fn check_reports_missing_malformed_exec_and_cycle() {
        let (root, units, enabled) = temp_env("bad");
        std::fs::write(
            units.join("a.service"),
            "[Unit]\nAfter=b.service\nRequires=nope.service\n[Service]\nExecStart=/nonexistent/bin\n",
        )
        .unwrap();
        std::fs::write(
            units.join("b.service"),
            "[Unit]\nAfter=a.service\n[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(units.join("broken.service"), "[Service\nnot valid").unwrap();
        for name in [
            "a.service",
            "b.service",
            "broken.service",
            "missing.service",
        ] {
            symlink(units.join(name), enabled.join(name)).unwrap();
        }

        let (lines, ok) = run_check(None, &[units], &enabled, false);
        assert!(!ok, "{lines:?}");
        let joined = lines.join("\n");
        assert!(joined.contains("broken.service"), "{joined}");
        assert!(joined.contains("missing.service"), "{joined}");
        assert!(joined.contains("ExecStart binary not found"), "{joined}");
        assert!(
            joined.contains("requires missing unit nope.service"),
            "{joined}"
        );
        assert!(joined.contains("dependency cycle:"), "{joined}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_passes_valid_units_and_emits_json() {
        let (root, units, enabled) = temp_env("ok");
        std::fs::write(
            units.join("good.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        symlink(units.join("good.service"), enabled.join("good.service")).unwrap();

        let (lines, ok) = run_check(None, &[units], &enabled, true);
        assert!(ok, "{lines:?}");
        assert!(lines[0].contains("\"ok\":true"), "{lines:?}");
        assert!(
            lines[0].contains("\"order\":[\"good.service\"]"),
            "{lines:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_with_root_resolves_default_dirs_and_exec_paths() {
        let (root, _, _) = temp_env("root-override");
        let sys = root.join("etc/runix/system");
        let enabled = root.join("etc/runix/enabled");
        let bin_dir = root.join("usr/local/bin");
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::create_dir_all(&enabled).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let fake_bin = bin_dir.join("runix-test-only-bin");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::fs::write(
            sys.join("svc.service"),
            "[Service]\nExecStart=/usr/local/bin/runix-test-only-bin\n",
        )
        .unwrap();
        symlink(sys.join("svc.service"), enabled.join("svc.service")).unwrap();

        let Some(OfflineCmd::Check {
            root: parsed_root,
            unit_dirs,
            enabled_dir,
            json,
        }) = parse_check(["--root".to_string(), root.to_string_lossy().into_owned()]).unwrap()
        else {
            panic!("expected OfflineCmd::Check");
        };
        let (lines, ok) = run_check(parsed_root.as_deref(), &unit_dirs, &enabled_dir, json);
        assert!(ok, "{lines:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn graph_renders_formats_and_filters_root() {
        let (root, units, enabled) = temp_env("graph");
        std::fs::write(
            units.join("base.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(
            units.join("app.service"),
            "[Unit]\nRequires=base.service\nAfter=base.service\n[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        std::fs::write(
            units.join("other.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        for name in ["base.service", "app.service", "other.service"] {
            symlink(units.join(name), enabled.join(name)).unwrap();
        }

        let ascii = run_graph(
            std::slice::from_ref(&units),
            &enabled,
            GraphFormat::Ascii,
            Some("app.service"),
        )
        .unwrap()
        .join("\n");
        assert!(
            ascii.contains("base.service") && ascii.contains("app.service"),
            "{ascii}"
        );
        assert!(!ascii.contains("other.service"), "{ascii}");

        let dot = run_graph(
            std::slice::from_ref(&units),
            &enabled,
            GraphFormat::Dot,
            None,
        )
        .unwrap()
        .join("\n");
        assert!(dot.starts_with("digraph runix {"), "{dot}");

        let mermaid = run_graph(
            std::slice::from_ref(&units),
            &enabled,
            GraphFormat::Mermaid,
            None,
        )
        .unwrap()
        .join("\n");
        assert!(mermaid.starts_with("flowchart TD"), "{mermaid}");

        let json = run_graph(&[units], &enabled, GraphFormat::Json, Some("app.service"))
            .unwrap()
            .join("\n");
        assert!(json.contains("\"kind\":\"requires\""), "{json}");
        assert!(!json.contains("other.service"), "{json}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
