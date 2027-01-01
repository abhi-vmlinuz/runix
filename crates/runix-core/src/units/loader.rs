//! Locating and loading `.service` files from directories.
//!
//! Search order matches systemd's idea of overrides: earlier directories win.
//! A concrete instance such as `getty@ttyS0.service` falls back to the
//! template file `getty@.service`; the unit is then parsed under its
//! instantiated name so `%i` / `%I` resolve correctly.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use super::{ParseError, Unit, normalize_unit_name, parse_unit_with_env_file_reader};

/// Errors from resolving or parsing a unit file.
#[derive(Debug)]
pub enum LoadError {
    NotFound {
        name: String,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: ParseError,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::NotFound { name } => write!(f, "unit not found: {name}"),
            LoadError::Io { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            LoadError::Parse { path, source } => {
                write!(f, "cannot parse {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::NotFound { .. } => None,
            LoadError::Io { source, .. } => Some(source),
            LoadError::Parse { source, .. } => Some(source),
        }
    }
}

/// Derive the template filename for an instantiated unit:
/// `getty@ttyS0.service` -> `getty@.service`.
fn template_name(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    let (stem, suffix) = name.split_at(dot);
    let (prefix, instance) = stem.split_once('@')?;
    if instance.is_empty() {
        return None;
    }
    Some(format!("{prefix}@{suffix}"))
}

/// Searches one or more directories (highest priority first) for unit files.
#[derive(Debug, Clone, Default)]
pub struct UnitLoader {
    dirs: Vec<PathBuf>,
}

impl UnitLoader {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self { dirs }
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// Find the file for `name`, trying the exact name in all directories
    /// first, then the `prefix@.service` template in all directories.
    ///
    /// A symlink to `/dev/null` in a higher-priority directory masks the unit
    /// (systemd `systemctl mask` convention): the search returns `None`
    /// instead of falling through to a lower-priority directory.
    pub fn find_unit_file(&self, name: &str) -> Option<PathBuf> {
        let canonical = normalize_unit_name(name);
        if !super::valid_unit_name(&canonical) {
            return None;
        }
        for dir in &self.dirs {
            let candidate = dir.join(&canonical);
            if let Ok(meta) = fs::symlink_metadata(&candidate) {
                if meta.file_type().is_symlink()
                    && let Ok(target) = fs::read_link(&candidate)
                    && target == Path::new("/dev/null")
                {
                    return None;
                }
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        if let Some(template) = template_name(&canonical) {
            for dir in &self.dirs {
                let candidate = dir.join(&template);
                if let Ok(meta) = fs::symlink_metadata(&candidate) {
                    if meta.file_type().is_symlink()
                        && let Ok(target) = fs::read_link(&candidate)
                        && target == Path::new("/dev/null")
                    {
                        return None;
                    }
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    /// Drop-in files for `name`, in application order.
    ///
    /// For an instantiated unit such as `getty@ttyS0.service`, template
    /// drop-ins (`getty@.service.d/*.conf`) are applied first, then
    /// instance-specific ones (`getty@ttyS0.service.d/*.conf`). Within each
    /// class, files are sorted by file name; for the same file name, a file in
    /// an earlier (higher priority) directory shadows the later one.
    pub fn dropin_files(&self, name: &str) -> Vec<PathBuf> {
        let canonical = normalize_unit_name(name);
        if !super::valid_unit_name(&canonical) {
            return Vec::new();
        }
        let mut classes = Vec::new();
        if let Some(template) = template_name(&canonical) {
            classes.push(format!("{template}.d"));
        }
        classes.push(format!("{canonical}.d"));

        let mut out = Vec::new();
        for class in classes {
            let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
            for dir in &self.dirs {
                let dropin_dir = dir.join(&class);
                let entries = match fs::read_dir(&dropin_dir) {
                    Ok(entries) => entries,
                    Err(_) => continue,
                };
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let Some(file_name) = file_name.to_str() else {
                        continue;
                    };
                    if !file_name.ends_with(".conf") || !entry.path().is_file() {
                        continue;
                    }
                    // Directories are in priority order: first seen wins.
                    found
                        .entry(file_name.to_string())
                        .or_insert_with(|| entry.path());
                }
            }
            out.extend(found.into_values());
        }
        out
    }

    fn read_unit_with_spans(&self, name: &str) -> Result<LoadedUnitText, LoadError> {
        let canonical = normalize_unit_name(name);
        let path = self
            .find_unit_file(&canonical)
            .ok_or_else(|| LoadError::NotFound {
                name: canonical.clone(),
            })?;
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut next_line = 1usize;

        let mut append_file = |file_path: &PathBuf| -> Result<(), LoadError> {
            let mut content = fs::read_to_string(file_path).map_err(|source| LoadError::Io {
                path: file_path.clone(),
                source,
            })?;
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            let line_count = content.bytes().filter(|&b| b == b'\n').count();
            if line_count > 0 {
                let end = next_line + line_count - 1;
                spans.push(LineSpan {
                    path: file_path.clone(),
                    start: next_line,
                    end,
                });
                next_line = end + 1;
            }
            text.push_str(&content);
            Ok(())
        };

        append_file(&path)?;
        for dropin in self.dropin_files(&canonical) {
            append_file(&dropin)?;
        }
        Ok(LoadedUnitText { path, text, spans })
    }

    /// Read the raw text of `name`: the resolved base unit file followed by
    /// any drop-in files from [`UnitLoader::dropin_files`], concatenated in
    /// order. Returns the base file path and the merged text.
    pub fn read_unit_text(&self, name: &str) -> Result<(PathBuf, String), LoadError> {
        let loaded = self.read_unit_with_spans(name)?;
        Ok((loaded.path, loaded.text))
    }

    /// Load and parse `name`.
    ///
    /// The base unit file is followed by any drop-in files from
    /// [`UnitLoader::dropin_files`], concatenated in order so later directives
    /// override or extend earlier ones exactly like systemd drop-ins.
    ///
    /// `EnvironmentFile=` paths are read from the real filesystem: missing
    /// files with a leading `-` are skipped, missing required files are an
    /// error.
    pub fn load(&self, name: &str) -> Result<Unit, LoadError> {
        let canonical = normalize_unit_name(name);
        let loaded = self.read_unit_with_spans(&canonical)?;
        parse_unit_with_env_file_reader(&canonical, &loaded.text, &mut |env_path| {
            fs::read_to_string(env_path).ok()
        })
        .map_err(|source| {
            let (err_path, err_source) = remap_parse_error(loaded.path, &loaded.spans, source);
            LoadError::Parse {
                path: err_path,
                source: err_source,
            }
        })
    }

    /// Load every concrete `*.service` and `*.socket` file (template files
    /// containing `@` with an empty instance are skipped; instantiate them by
    /// name instead). Earlier directories shadow later ones; the result is
    /// sorted by name.
    pub fn load_all(&self) -> Result<Vec<Unit>, LoadError> {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut names: Vec<String> = Vec::new();
        for dir in &self.dirs {
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(LoadError::Io {
                        path: dir.clone(),
                        source,
                    });
                }
            };
            for entry in entries {
                let entry = entry.map_err(|source| LoadError::Io {
                    path: dir.clone(),
                    source,
                })?;
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if (!name.ends_with(".service") && !name.ends_with(".socket")) || name.contains('@')
                {
                    continue;
                }
                if seen.insert(name.to_string()) {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        names.into_iter().map(|name| self.load(&name)).collect()
    }
}

/// Convenience helper: load one unit file by path, using `name` for specifiers.
pub fn load_unit_file(path: &Path, name: &str) -> Result<Unit, LoadError> {
    let text = fs::read_to_string(path).map_err(|source| LoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_unit_with_env_file_reader(name, &text, &mut |env_path| {
        fs::read_to_string(env_path).ok()
    })
    .map_err(|source| LoadError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

struct LineSpan {
    path: PathBuf,
    start: usize,
    end: usize,
}

struct LoadedUnitText {
    path: PathBuf,
    text: String,
    spans: Vec<LineSpan>,
}

fn remap_parse_error(
    base: PathBuf,
    spans: &[LineSpan],
    mut source: ParseError,
) -> (PathBuf, ParseError) {
    let line = match &mut source {
        ParseError::MissingEquals { line, .. }
        | ParseError::MissingKey { line }
        | ParseError::InvalidServiceType { line, .. }
        | ParseError::InvalidRestartPolicy { line, .. }
        | ParseError::InvalidTimeSpan { line, .. }
        | ParseError::InvalidStartLimit { line, .. }
        | ParseError::InvalidTimeout { line, .. }
        | ParseError::InvalidExecCommand { line, .. }
        | ParseError::InvalidEnvironment { line, .. } => line,
        ParseError::InvalidUnitName(_) | ParseError::MissingEnvironmentFile { .. } => {
            return (base, source);
        }
    };
    for span in spans {
        if *line >= span.start && *line <= span.end {
            *line = *line - span.start + 1;
            return (span.path.clone(), source);
        }
    }
    (base, source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::ServiceType;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "runix-loader-test-{}-{}-{n}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn template_name_derivation() {
        assert_eq!(
            template_name("getty@ttyS0.service").as_deref(),
            Some("getty@.service")
        );
        assert_eq!(template_name("sshd.service"), None);
        assert_eq!(template_name("getty@.service"), None);
    }

    #[test]
    fn refuses_paths_that_escape_the_unit_directory() {
        let root = std::env::temp_dir().join(format!(
            "runix-loader-escape-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("units");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            root.join("outside.service"),
            "[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        let loader = UnitLoader::new(vec![dir.clone()]);
        assert!(loader.find_unit_file("../outside.service").is_none());
        assert!(loader.find_unit_file("../outside").is_none());
        assert!(loader.load("../outside").is_err());
        assert!(loader.dropin_files("../outside").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_exact_and_template_files_with_dir_precedence() {
        let high = temp_dir("high");
        let low = temp_dir("low");
        fs::write(low.join("sshd.service"), "[Service]\nExecStart=/low/sshd\n").unwrap();
        fs::write(
            high.join("sshd.service"),
            "[Service]\nExecStart=/high/sshd\n",
        )
        .unwrap();
        fs::write(
            low.join("getty@.service"),
            "[Service]\nExecStart=/bin/agetty %i\n",
        )
        .unwrap();

        let loader = UnitLoader::new(vec![high.clone(), low.clone()]);
        assert_eq!(
            loader.find_unit_file("sshd.service"),
            Some(high.join("sshd.service"))
        );
        assert_eq!(
            loader.find_unit_file("getty@ttyS0.service"),
            Some(low.join("getty@.service"))
        );
        assert_eq!(loader.find_unit_file("missing.service"), None);

        let unit = loader.load("getty@ttyS0.service").unwrap();
        assert_eq!(unit.name, "getty@ttyS0.service");
        assert_eq!(
            unit.service.exec_start[0].argv,
            vec!["/bin/agetty", "ttyS0"]
        );

        let unit = loader.load("sshd").unwrap();
        assert_eq!(unit.name, "sshd.service");
        assert_eq!(unit.service.exec_start[0].argv, vec!["/high/sshd"]);

        let _ = fs::remove_dir_all(high);
        let _ = fs::remove_dir_all(low);
    }

    #[test]
    fn load_all_skips_templates_and_shadowed_files() {
        let high = temp_dir("all-high");
        let low = temp_dir("all-low");
        fs::write(
            high.join("b.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        fs::write(low.join("b.service"), "[Service]\nExecStart=/bin/false\n").unwrap();
        fs::write(
            low.join("a.service"),
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        )
        .unwrap();
        fs::write(
            low.join("getty@.service"),
            "[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        fs::write(low.join("notes.txt"), "ignored").unwrap();

        let loader = UnitLoader::new(vec![high.clone(), low.clone()]);
        let units = loader.load_all().unwrap();
        let names: Vec<&str> = units.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["a.service", "b.service"]);
        assert_eq!(units[1].service.exec_start[0].argv, vec!["/bin/true"]);
        assert_eq!(units[0].service.service_type, ServiceType::Oneshot);

        let _ = fs::remove_dir_all(high);
        let _ = fs::remove_dir_all(low);
    }

    #[test]
    fn missing_unit_is_not_found() {
        let loader = UnitLoader::new(vec![]);
        let err = loader.load("nope.service").unwrap_err();
        assert!(matches!(err, LoadError::NotFound { .. }));
        assert!(err.to_string().contains("unit not found"));
    }

    #[test]
    fn load_all_ignores_missing_directories() {
        let loader = UnitLoader::new(vec![PathBuf::from("/nonexistent/runix/units")]);
        assert!(loader.load_all().unwrap().is_empty());
    }

    #[test]
    fn dropins_override_extend_and_reset() {
        let dir = temp_dir("dropin");
        fs::write(
            dir.join("demo.service"),
            "[Unit]\nDescription=Base\n[Service]\nType=simple\nRestart=no\nEnvironment=A=1\nExecStart=/bin/echo base\n",
        )
        .unwrap();
        let dropin_dir = dir.join("demo.service.d");
        fs::create_dir_all(&dropin_dir).unwrap();
        fs::write(
            dropin_dir.join("10-extra.conf"),
            "[Service]\nEnvironment=B=2\nRestart=always\nExecStart=/bin/echo extra\n",
        )
        .unwrap();
        fs::write(
            dropin_dir.join("20-replace.conf"),
            "[Service]\nExecStart=\nExecStart=/bin/echo replaced\n",
        )
        .unwrap();
        // Non-.conf files are ignored.
        fs::write(dropin_dir.join("README.txt"), "ignored").unwrap();

        let loader = UnitLoader::new(vec![dir.clone()]);
        let unit = loader.load("demo.service").unwrap();
        assert_eq!(unit.unit.description.as_deref(), Some("Base"));
        assert_eq!(unit.service.restart, crate::units::RestartPolicy::Always);
        assert_eq!(
            unit.service.environment.get("A").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            unit.service.environment.get("B").map(String::as_str),
            Some("2")
        );
        // 10-extra appended /bin/echo extra, then 20-replace reset the list.
        assert_eq!(unit.service.exec_start.len(), 1);
        assert_eq!(
            unit.service.exec_start[0].argv,
            vec!["/bin/echo", "replaced"]
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dropin_dir_precedence_and_sorting() {
        let high = temp_dir("dropin-high");
        let low = temp_dir("dropin-low");
        fs::write(low.join("demo.service"), "[Service]\nExecStart=/bin/true\n").unwrap();
        fs::create_dir_all(high.join("demo.service.d")).unwrap();
        fs::create_dir_all(low.join("demo.service.d")).unwrap();
        // Same file name in both dirs: high priority wins.
        fs::write(
            high.join("demo.service.d/10-conf.conf"),
            "[Service]\nEnvironment=FROM=high\n",
        )
        .unwrap();
        fs::write(
            low.join("demo.service.d/10-conf.conf"),
            "[Service]\nEnvironment=FROM=low\n",
        )
        .unwrap();
        // A different drop-in name from the low dir is still applied.
        fs::write(
            low.join("demo.service.d/20-extra.conf"),
            "[Service]\nEnvironment=EXTRA=yes\n",
        )
        .unwrap();

        let loader = UnitLoader::new(vec![high.clone(), low.clone()]);
        assert_eq!(loader.dropin_files("demo.service").len(), 2);
        let unit = loader.load("demo.service").unwrap();
        assert_eq!(
            unit.service.environment.get("FROM").map(String::as_str),
            Some("high")
        );
        assert_eq!(
            unit.service.environment.get("EXTRA").map(String::as_str),
            Some("yes")
        );

        let _ = fs::remove_dir_all(high);
        let _ = fs::remove_dir_all(low);
    }

    #[test]
    fn template_dropins_apply_to_instances() {
        let dir = temp_dir("template-dropin");
        fs::write(
            dir.join("getty@.service"),
            "[Unit]\nDescription=Getty on %I\n[Service]\nExecStart=/bin/true\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("getty@.service.d")).unwrap();
        fs::create_dir_all(dir.join("getty@ttyS0.service.d")).unwrap();
        fs::write(
            dir.join("getty@.service.d/10-template.conf"),
            "[Service]\nEnvironment=TEMPLATE=1\n",
        )
        .unwrap();
        fs::write(
            dir.join("getty@ttyS0.service.d/20-instance.conf"),
            "[Service]\nEnvironment=INSTANCE=1\n",
        )
        .unwrap();

        let loader = UnitLoader::new(vec![dir.clone()]);
        let files = loader.dropin_files("getty@ttyS0.service");
        assert_eq!(files.len(), 2);
        assert!(files[0].ends_with("getty@.service.d/10-template.conf"));
        assert!(files[1].ends_with("getty@ttyS0.service.d/20-instance.conf"));

        let unit = loader.load("getty@ttyS0.service").unwrap();
        assert_eq!(
            unit.service.environment.get("TEMPLATE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            unit.service.environment.get("INSTANCE").map(String::as_str),
            Some("1")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn masked_unit_hides_lower_priority_file() {
        let high = temp_dir("masked-high");
        let low = temp_dir("masked-low");
        fs::write(low.join("demo.service"), "[Service]\nExecStart=/bin/true\n").unwrap();
        std::os::unix::fs::symlink("/dev/null", high.join("demo.service")).unwrap();
        let loader = UnitLoader::new(vec![high.clone(), low.clone()]);
        assert_eq!(loader.find_unit_file("demo.service"), None);
        assert!(matches!(
            loader.load("demo.service").unwrap_err(),
            LoadError::NotFound { .. }
        ));
        let _ = fs::remove_dir_all(high);
        let _ = fs::remove_dir_all(low);
    }

    #[test]
    fn default_unit_dirs_include_systemd_dirs() {
        let dirs = crate::paths::DEFAULT_UNIT_DIRS;
        let pos = |needle: &str| dirs.iter().position(|d| *d == needle).unwrap();
        assert!(pos("/etc/runix/system") < pos("/etc/systemd/system"));
        assert!(pos("/etc/systemd/system") < pos("/run/systemd/system"));
        assert!(pos("/run/systemd/system") < pos("/usr/lib/systemd/system"));
    }

    #[test]
    fn load_reads_environment_file_from_filesystem() {
        let dir = temp_dir("envfile");
        let env_file = dir.join("service.env");
        fs::write(&env_file, "OPTIONS=\"-4 -p 2222\"\n").unwrap();
        fs::write(
            dir.join("demo.service"),
            format!(
                "[Service]\nEnvironment=OPTIONS=\nEnvironmentFile={}\nExecStart=/bin/echo $OPTIONS\n",
                env_file.display()
            ),
        )
        .unwrap();
        let loader = UnitLoader::new(vec![dir.clone()]);
        let unit = loader.load("demo.service").unwrap();
        assert_eq!(
            unit.service.environment.get("OPTIONS").map(String::as_str),
            Some("-4 -p 2222")
        );
        assert_eq!(
            unit.service.exec_start[0].argv,
            vec!["/bin/echo", "-4", "-p", "2222"]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dropin_parse_error_reports_dropin_file_and_line() {
        let dir = temp_dir("dropin-err-span");
        let base_path = dir.join("demo.service");
        let dropin_dir = dir.join("demo.service.d");
        let dropin_path = dropin_dir.join("10-bad.conf");
        fs::create_dir_all(&dropin_dir).unwrap();
        fs::write(&base_path, "[Service]\nExecStart=/bin/true").unwrap();
        fs::write(&dropin_path, "[Service]\n# comment\nNotADirective\n").unwrap();

        let loader = UnitLoader::new(vec![dir.clone()]);
        let err = loader.load("demo.service").unwrap_err();
        match err {
            LoadError::Parse {
                path,
                source: ParseError::MissingEquals { line, content },
            } => {
                assert_eq!(path, dropin_path);
                assert_eq!(line, 3);
                assert_eq!(content, "NotADirective");
            }
            other => panic!("unexpected error: {other:?}"),
        }

        fs::write(&base_path, "[Service]\nBadBase\n").unwrap();
        fs::write(&dropin_path, "[Service]\nExecStart=/bin/true\n").unwrap();
        let err = loader.load("demo.service").unwrap_err();
        match err {
            LoadError::Parse {
                path,
                source: ParseError::MissingEquals { line, content },
            } => {
                assert_eq!(path, base_path);
                assert_eq!(line, 2);
                assert_eq!(content, "BadBase");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }
}
