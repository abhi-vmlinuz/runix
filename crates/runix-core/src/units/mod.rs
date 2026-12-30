//! systemd `.service` unit parsing and data model.
//!
//! The parser is pure: it takes the unit name and file contents as strings and
//! returns a typed [`Unit`]. `EnvironmentFile=` contents are read through a
//! caller-supplied callback so tests stay hermetic and the loader can decide
//! how files are resolved.

pub mod env;
pub mod exec;
pub mod graph;
pub mod loader;
pub mod specifiers;

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use self::env::{parse_env_file, parse_environment_line};
use self::exec::parse_exec_line;
use self::specifiers::Specifiers;

pub use self::exec::{ExecCommand, ExecFlags, Token};
pub use self::graph::{GraphError, RequirementKind, UnitGraph};
pub use self::loader::{LoadError, UnitLoader};

/// Default `RestartSec=` when the directive is absent (matches systemd's 100ms).
pub const DEFAULT_RESTART_SEC: Duration = Duration::from_millis(100);

/// Unit type suffixes recognised when normalising unit names.
pub const UNIT_SUFFIXES: &[&str] = &[
    ".service",
    ".socket",
    ".device",
    ".mount",
    ".automount",
    ".swap",
    ".target",
    ".path",
    ".timer",
    ".slice",
    ".scope",
];

/// Append `.service` when `name` does not already end in a known unit suffix.
pub fn normalize_unit_name(name: &str) -> String {
    let trimmed = name.trim();
    if UNIT_SUFFIXES.iter().any(|suffix| trimmed.ends_with(suffix)) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.service")
    }
}

/// A unit identifier is one basename, including after specifier expansion.
pub fn valid_unit_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 255
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.' | b'@' | b'\\')
        })
}

/// A parsed `.service`, `.socket`, or `.timer` unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// Canonical unit name, e.g. `sshd.service`, `getty@ttyS0.service`, `dbus.socket`, or `demo.timer`.
    pub name: String,
    pub unit: UnitSection,
    pub service: ServiceSection,
    /// Present for `.socket` units (or units containing a `[Socket]` section).
    pub socket: Option<SocketSection>,
    /// Present for `.timer` units (or units containing a `[Timer]` section).
    pub timer: Option<TimerSection>,
    pub install: InstallSection,
    /// Directives/specifiers that were ignored instead of failing the parse.
    pub warnings: Vec<String>,
}

impl Unit {
    /// True when this unit is a `.socket` activation unit.
    pub fn is_socket(&self) -> bool {
        self.name.ends_with(".socket")
    }

    /// True when this unit is a `.timer` unit.
    pub fn is_timer(&self) -> bool {
        self.name.ends_with(".timer")
    }

    /// True when `[Install] WantedBy=` contains `target`.
    pub fn is_wanted_by(&self, target: &str) -> bool {
        let target = normalize_unit_name(target);
        self.install
            .wanted_by
            .iter()
            .any(|wanted| wanted == &target)
    }
}

/// One `ConditionPathExists=` entry (supports leading `|` trigger and `!` negation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCondition {
    pub path: String,
    pub negated: bool,
    /// True when prefixed with `|` (OR-ed together with other triggering conditions).
    pub trigger: bool,
}

/// `[Socket]` section for minimal socket activation (`Accept=no`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SocketSection {
    pub listen_stream: Vec<String>,
    pub listen_datagram: Vec<String>,
    pub accept: bool,
    /// Target service unit to activate (defaults to `<stem>.service`).
    pub service: Option<String>,
    /// Octal mode applied to created Unix sockets (e.g. `0o660`, `0o666`).
    pub socket_mode: Option<u32>,
    /// Owner user applied to created Unix sockets (`SocketUser=`).
    pub socket_user: Option<String>,
    /// Owner group applied to created Unix sockets (`SocketGroup=`).
    pub socket_group: Option<String>,
    /// Octal mode applied to created parent directories (default `0o755`).
    pub directory_mode: Option<u32>,
    /// Listen backlog for stream sockets (default `128`).
    pub backlog: Option<i32>,
    /// Value exported in `LISTEN_FDNAMES` (defaults to the socket unit name).
    pub file_descriptor_name: Option<String>,
}

impl SocketSection {
    /// Resolve the service unit name activated by this socket unit.
    pub fn target_service(&self, socket_unit_name: &str) -> String {
        if let Some(service) = &self.service {
            return normalize_unit_name(service);
        }
        let stem = socket_unit_name
            .strip_suffix(".socket")
            .unwrap_or(socket_unit_name);
        format!("{stem}.service")
    }
}

/// `[Timer]` section for minimal monotonic timer units (I-003).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimerSection {
    /// Delay after supervisor start (boot) before firing once.
    pub on_boot_sec: Option<Duration>,
    /// Delay after timer activation before firing once.
    pub on_startup_sec: Option<Duration>,
    /// Repeating interval after the timer fires / target unit becomes active.
    pub on_unit_active_sec: Option<Duration>,
    /// Target unit to trigger (defaults to `<stem>.service`).
    pub unit: Option<String>,
}

impl TimerSection {
    /// Resolve the unit name triggered by this timer unit.
    pub fn target_unit(&self, timer_unit_name: &str) -> String {
        if let Some(unit) = &self.unit {
            return normalize_unit_name(unit);
        }
        let stem = timer_unit_name
            .strip_suffix(".timer")
            .unwrap_or(timer_unit_name);
        format!("{stem}.service")
    }
}

/// `[Unit]` section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitSection {
    pub description: Option<String>,
    pub after: Vec<String>,
    pub before: Vec<String>,
    pub requires: Vec<String>,
    pub wants: Vec<String>,
    /// `ConditionPathExists=` preconditions (all must pass to start the unit).
    pub condition_path_exists: Vec<PathCondition>,
    /// `ConditionPathIsDirectory=` preconditions (all must pass to start the unit).
    pub condition_path_is_directory: Vec<PathCondition>,
    /// `StartLimitBurst=` override (defaults to `runix_core::state::START_LIMIT_BURST`).
    pub start_limit_burst: Option<usize>,
    /// `StartLimitIntervalSec=` override (defaults to
    /// `runix_core::state::START_LIMIT_INTERVAL`; zero disables the limit).
    pub start_limit_interval: Option<Duration>,
}

/// Supported `Type=` values. `Type=idle`, `Type=exec` and `Type=notify-reload`
/// are mapped onto these with a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServiceType {
    #[default]
    Simple,
    Oneshot,
    Forking,
    Notify,
}

impl fmt::Display for ServiceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ServiceType::Simple => "simple",
            ServiceType::Oneshot => "oneshot",
            ServiceType::Forking => "forking",
            ServiceType::Notify => "notify",
        };
        f.write_str(s)
    }
}

/// Supported `Restart=` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RestartPolicy {
    #[default]
    No,
    Always,
    OnFailure,
}

impl fmt::Display for RestartPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            RestartPolicy::No => "no",
            RestartPolicy::Always => "always",
            RestartPolicy::OnFailure => "on-failure",
        };
        f.write_str(s)
    }
}

/// Supported `StandardInput=` values.
///
/// `tty`, `tty-force` and `tty-fail` all connect standard input to the
/// terminal named by `TTYPath=` (default `/dev/console`) in a fresh session,
/// making it the child's controlling terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StandardInput {
    #[default]
    Null,
    Tty,
    Inherit,
}

impl fmt::Display for StandardInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            StandardInput::Null => "null",
            StandardInput::Tty => "tty",
            StandardInput::Inherit => "inherit",
        };
        f.write_str(s)
    }
}

/// Supported `StandardOutput=` / `StandardError=` values.
///
/// `Capture` is the runix default: the stream is read through a non-blocking
/// pipe and forwarded to the console with the unit name as prefix (what
/// systemd would call `journal`). `Null` discards the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StandardOutput {
    #[default]
    Capture,
    Null,
    Tty,
    Inherit,
}

impl fmt::Display for StandardOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            StandardOutput::Capture => "capture",
            StandardOutput::Null => "null",
            StandardOutput::Tty => "tty",
            StandardOutput::Inherit => "inherit",
        };
        f.write_str(s)
    }
}

/// One `EnvironmentFile=` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentFile {
    pub path: String,
    /// True when the directive had a leading `-` (missing file is ignored).
    pub optional: bool,
}

/// Supported `ProtectSystem=` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProtectSystem {
    #[default]
    Off,
    Yes,
    Full,
    Strict,
}

/// Supported `ProtectHome=` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProtectHome {
    #[default]
    Off,
    Yes,
    ReadOnly,
    Tmpfs,
}

/// One entry in `ReadWritePaths=`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadWritePath {
    pub path: String,
    /// True when prefixed with `-` (missing path is ignored).
    pub optional: bool,
}

/// `[Service]` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSection {
    pub service_type: ServiceType,
    /// `RemainAfterExit=` keeps a cleanly exited `Type=oneshot` unit active.
    pub remain_after_exit: bool,
    /// True when the unit file specified `Type=dbus` (mapped to `Simple`).
    pub is_dbus: bool,
    pub exec_start: Vec<ExecCommand>,
    pub exec_start_pre: Vec<ExecCommand>,
    pub exec_stop: Vec<ExecCommand>,
    pub exec_stop_post: Vec<ExecCommand>,
    pub exec_reload: Vec<ExecCommand>,
    pub restart: RestartPolicy,
    pub restart_sec: Duration,
    /// `TimeoutStartSec=` override (default 90s when None).
    pub timeout_start: Option<Duration>,
    /// `TimeoutStopSec=` override (when None, the supervisor's stop grace is used).
    pub timeout_stop: Option<Duration>,
    pub user: Option<String>,
    pub group: Option<String>,
    pub working_directory: Option<String>,
    /// `RuntimeDirectory=` names created under `/run` (or temp root in subreaper mode).
    pub runtime_directory: Vec<String>,
    pub runtime_directory_mode: Option<u32>,
    /// `StateDirectory=` names created under `/var/lib`.
    pub state_directory: Vec<String>,
    pub state_directory_mode: Option<u32>,
    /// `CacheDirectory=` names created under `/var/cache`.
    pub cache_directory: Vec<String>,
    pub cache_directory_mode: Option<u32>,
    /// `LogsDirectory=` names created under `/var/log`.
    pub logs_directory: Vec<String>,
    pub logs_directory_mode: Option<u32>,
    /// `UMask=` octal file-creation mask (default `0o022` when None).
    pub umask: Option<u32>,
    /// Fully resolved environment (Environment= then EnvironmentFile=).
    pub environment: BTreeMap<String, String>,
    pub environment_files: Vec<EnvironmentFile>,
    pub pid_file: Option<String>,
    pub standard_input: StandardInput,
    pub standard_output: StandardOutput,
    pub standard_error: StandardOutput,
    /// `TTYPath=` used for tty standard streams (default `/dev/console`).
    pub tty_path: Option<String>,
    /// `NoNewPrivileges=` (`prctl(PR_SET_NO_NEW_PRIVS, 1)`).
    pub no_new_privileges: bool,
    /// `PrivateTmp=` (private tmpfs on `/tmp` and `/var/tmp`).
    pub private_tmp: bool,
    /// `ProtectSystem=` read-only filesystem protection.
    pub protect_system: ProtectSystem,
    /// `ProtectHome=` isolation for `/home`, `/root`, and `/run/user`.
    pub protect_home: ProtectHome,
    /// `PrivateDevices=` private `/dev` with only standard virtual nodes.
    pub private_devices: bool,
    /// `ReadWritePaths=` writable exceptions when `ProtectSystem=` is active.
    pub read_write_paths: Vec<ReadWritePath>,
    /// `CapabilityBoundingSet=` allowed capability bitmask (`None` = unrestricted).
    pub capability_bounding_set: Option<u64>,
}

impl Default for ServiceSection {
    fn default() -> Self {
        Self {
            service_type: ServiceType::Simple,
            remain_after_exit: false,
            is_dbus: false,
            exec_start: Vec::new(),
            exec_start_pre: Vec::new(),
            exec_stop: Vec::new(),
            exec_stop_post: Vec::new(),
            exec_reload: Vec::new(),
            restart: RestartPolicy::No,
            restart_sec: DEFAULT_RESTART_SEC,
            timeout_start: None,
            timeout_stop: None,
            user: None,
            group: None,
            working_directory: None,
            runtime_directory: Vec::new(),
            runtime_directory_mode: None,
            state_directory: Vec::new(),
            state_directory_mode: None,
            cache_directory: Vec::new(),
            cache_directory_mode: None,
            logs_directory: Vec::new(),
            logs_directory_mode: None,
            umask: None,
            environment: BTreeMap::new(),
            environment_files: Vec::new(),
            pid_file: None,
            standard_input: StandardInput::Null,
            standard_output: StandardOutput::Capture,
            standard_error: StandardOutput::Capture,
            tty_path: None,
            no_new_privileges: false,
            private_tmp: false,
            protect_system: ProtectSystem::Off,
            protect_home: ProtectHome::Off,
            private_devices: false,
            read_write_paths: Vec::new(),
            capability_bounding_set: None,
        }
    }
}

/// `[Install]` section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallSection {
    pub wanted_by: Vec<String>,
    /// Additional units enabled alongside this unit (`Also=`).
    pub also: Vec<String>,
}

/// Errors from parsing a unit file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    InvalidUnitName(String),
    MissingEquals {
        line: usize,
        content: String,
    },
    MissingKey {
        line: usize,
    },
    InvalidServiceType {
        line: usize,
        value: String,
    },
    InvalidRestartPolicy {
        line: usize,
        value: String,
    },
    InvalidTimeSpan {
        line: usize,
        value: String,
    },
    InvalidStartLimit {
        line: usize,
        key: &'static str,
        value: String,
    },
    InvalidTimeout {
        line: usize,
        key: &'static str,
        value: String,
    },
    InvalidExecCommand {
        line: usize,
        message: String,
    },
    InvalidEnvironment {
        line: usize,
        message: String,
    },
    MissingEnvironmentFile {
        path: String,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::InvalidUnitName(name) => write!(f, "invalid unit name: {name:?}"),
            ParseError::MissingEquals { line, content } => {
                write!(f, "line {line}: expected 'Key=Value', got '{content}'")
            }
            ParseError::MissingKey { line } => write!(f, "line {line}: empty directive name"),
            ParseError::InvalidServiceType { line, value } => {
                write!(f, "line {line}: unsupported Type={value}")
            }
            ParseError::InvalidRestartPolicy { line, value } => {
                write!(f, "line {line}: unsupported Restart={value}")
            }
            ParseError::InvalidTimeSpan { line, value } => {
                write!(f, "line {line}: invalid time span '{value}'")
            }
            ParseError::InvalidStartLimit { line, key, value } => {
                write!(f, "line {line}: invalid {key}={value}")
            }
            ParseError::InvalidTimeout { line, key, value } => {
                write!(f, "line {line}: invalid {key}={value}")
            }
            ParseError::InvalidExecCommand { line, message } => {
                write!(f, "line {line}: invalid exec command: {message}")
            }
            ParseError::InvalidEnvironment { line, message } => {
                write!(f, "line {line}: invalid environment assignment: {message}")
            }
            ParseError::MissingEnvironmentFile { path } => {
                write!(f, "required EnvironmentFile not found: {path}")
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parse a unit using only its text; `EnvironmentFile=` entries are treated as
/// missing (optional ones are skipped, required ones are an error).
pub fn parse_unit(name: &str, text: &str) -> Result<Unit, ParseError> {
    parse_unit_with_env_file_reader(name, text, &mut |_| None)
}

/// Parse a unit, resolving `EnvironmentFile=` paths through `read_env_file`.
///
/// The callback returns `Some(contents)` when the file could be read, or
/// `None` when it does not exist / cannot be read. Optional files (leading
/// `-`) are skipped, required ones produce
/// [`ParseError::MissingEnvironmentFile`].
pub fn parse_unit_with_env_file_reader(
    name: &str,
    text: &str,
    read_env_file: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<Unit, ParseError> {
    let canonical_name = normalize_unit_name(name);
    if !valid_unit_name(&canonical_name) {
        return Err(ParseError::InvalidUnitName(canonical_name));
    }
    let specs = Specifiers::new(&canonical_name);
    let mut raw = RawUnit::new(&canonical_name);
    let mut section: Option<Section> = None;

    for (line_no, line) in logical_lines(text) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed[1..trimmed.len() - 1].trim();
            section = Some(match header {
                "Unit" => Section::Unit,
                "Service" => Section::Service,
                "Socket" => {
                    raw.saw_socket_section = true;
                    Section::Socket
                }
                "Timer" => {
                    raw.saw_timer_section = true;
                    Section::Timer
                }
                "Install" => Section::Install,
                other => {
                    raw.warnings.push(format!("ignored section [{other}]"));
                    Section::Other
                }
            });
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(ParseError::MissingEquals {
                line: line_no,
                content: trimmed.to_string(),
            });
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            return Err(ParseError::MissingKey { line: line_no });
        }
        match section {
            None => {
                raw.warnings
                    .push(format!("ignored directive outside any section: {key}"));
            }
            Some(Section::Unit) => raw.parse_unit_key(key, value, line_no)?,
            Some(Section::Service) => raw.parse_service_key(key, value, line_no)?,
            Some(Section::Socket) => raw.parse_socket_key(key, value, line_no)?,
            Some(Section::Timer) => raw.parse_timer_key(key, value, line_no)?,
            Some(Section::Install) => raw.parse_install_key(key, value, line_no)?,
            Some(Section::Other) => {
                // Already warned about the section header; ignore its keys.
            }
        }
    }

    raw.compile(specs, read_env_file)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Unit,
    Service,
    Socket,
    Timer,
    Install,
    Other,
}

/// Join lines ending with a backslash into one logical line, remembering the
/// first physical line number.
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut start_line = 0;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim_end_matches('\r');
        if buf.is_empty() {
            start_line = line_no;
            buf.push_str(line);
        } else {
            // Continuation lines are joined without their leading indentation.
            buf.push_str(line.trim_start());
        }
        if buf.ends_with('\\') {
            buf.pop();
            if !buf.chars().last().is_some_and(char::is_whitespace) {
                buf.push(' ');
            }
        } else {
            out.push((start_line, std::mem::take(&mut buf)));
        }
    }
    if !buf.is_empty() {
        out.push((start_line, buf));
    }
    out
}

/// Parse a systemd time span such as `42s`, `100ms`, `1min`, `0`, `1s 500ms`.
pub fn parse_timespan(input: &str) -> Result<Duration, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("empty time span".to_string());
    }
    // A bare integer means seconds.
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Ok(Duration::from_secs(secs));
    }
    let mut total = Duration::ZERO;
    let mut chars = trimmed.chars().peekable();
    let mut saw_any = false;
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut num = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                num.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if num.is_empty() {
            return Err(format!("invalid time span '{input}'"));
        }
        let mut unit = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            unit.push(c);
            chars.next();
        }
        let value: u64 = num
            .parse()
            .map_err(|_| format!("invalid time span '{input}'"))?;
        let scaled = |factor: u64| -> Result<Duration, String> {
            value
                .checked_mul(factor)
                .map(Duration::from_secs)
                .ok_or_else(|| format!("time span overflow '{input}'"))
        };
        let part = match unit.as_str() {
            "" | "s" | "sec" | "second" | "seconds" => Duration::from_secs(value),
            "ms" | "msec" | "millisecond" | "milliseconds" => Duration::from_millis(value),
            "us" | "usec" | "microsecond" | "microseconds" => Duration::from_micros(value),
            "m" | "min" | "minute" | "minutes" => scaled(60)?,
            "h" | "hr" | "hour" | "hours" => scaled(3600)?,
            "d" | "day" | "days" => scaled(86_400)?,
            other => return Err(format!("unknown time unit '{other}' in '{input}'")),
        };
        total = total
            .checked_add(part)
            .ok_or_else(|| format!("time span overflow '{input}'"))?;
        saw_any = true;
    }
    if !saw_any {
        return Err(format!("invalid time span '{input}'"));
    }
    Ok(total)
}

/// Intermediate representation filled while scanning lines, then compiled
/// into a [`Unit`] once the complete environment is known.
struct RawUnit {
    name: String,
    description: Option<String>,
    after: Vec<String>,
    before: Vec<String>,
    requires: Vec<String>,
    wants: Vec<String>,
    condition_path_exists: Vec<String>,
    condition_path_is_directory: Vec<String>,
    start_limit_burst: Option<usize>,
    start_limit_interval: Option<Duration>,
    service_type: ServiceType,
    remain_after_exit: bool,
    is_dbus: bool,
    raw_exec_start: Vec<(usize, String)>,
    raw_exec_start_pre: Vec<(usize, String)>,
    raw_exec_stop: Vec<(usize, String)>,
    raw_exec_stop_post: Vec<(usize, String)>,
    raw_exec_reload: Vec<(usize, String)>,
    restart: RestartPolicy,
    restart_sec: Duration,
    timeout_start: Option<Duration>,
    timeout_stop: Option<Duration>,
    user: Option<String>,
    group: Option<String>,
    working_directory: Option<String>,
    runtime_directory: Vec<String>,
    runtime_directory_mode: Option<u32>,
    state_directory: Vec<String>,
    state_directory_mode: Option<u32>,
    cache_directory: Vec<String>,
    cache_directory_mode: Option<u32>,
    logs_directory: Vec<String>,
    logs_directory_mode: Option<u32>,
    umask: Option<u32>,
    pid_file: Option<String>,
    standard_input: StandardInput,
    standard_output: StandardOutput,
    standard_error: StandardOutput,
    tty_path: Option<String>,
    no_new_privileges: bool,
    private_tmp: bool,
    protect_system: ProtectSystem,
    protect_home: ProtectHome,
    private_devices: bool,
    raw_read_write_paths: Vec<String>,
    capability_bounding_set: Option<u64>,
    raw_environment: Vec<(usize, Option<String>)>,
    raw_environment_files: Vec<(usize, String)>,
    saw_socket_section: bool,
    socket: SocketSection,
    saw_timer_section: bool,
    timer: TimerSection,
    wanted_by: Vec<String>,
    also: Vec<String>,
    warnings: Vec<String>,
}

impl RawUnit {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            description: None,
            after: Vec::new(),
            before: Vec::new(),
            requires: Vec::new(),
            wants: Vec::new(),
            condition_path_exists: Vec::new(),
            condition_path_is_directory: Vec::new(),
            start_limit_burst: None,
            start_limit_interval: None,
            service_type: ServiceType::Simple,
            remain_after_exit: false,
            is_dbus: false,
            raw_exec_start: Vec::new(),
            raw_exec_start_pre: Vec::new(),
            raw_exec_stop: Vec::new(),
            raw_exec_stop_post: Vec::new(),
            raw_exec_reload: Vec::new(),
            restart: RestartPolicy::No,
            restart_sec: DEFAULT_RESTART_SEC,
            timeout_start: None,
            timeout_stop: None,
            user: None,
            group: None,
            working_directory: None,
            runtime_directory: Vec::new(),
            runtime_directory_mode: None,
            state_directory: Vec::new(),
            state_directory_mode: None,
            cache_directory: Vec::new(),
            cache_directory_mode: None,
            logs_directory: Vec::new(),
            logs_directory_mode: None,
            umask: None,
            pid_file: None,
            standard_input: StandardInput::Null,
            standard_output: StandardOutput::Capture,
            standard_error: StandardOutput::Capture,
            tty_path: None,
            no_new_privileges: false,
            private_tmp: false,
            protect_system: ProtectSystem::Off,
            protect_home: ProtectHome::Off,
            private_devices: false,
            raw_read_write_paths: Vec::new(),
            capability_bounding_set: None,
            raw_environment: Vec::new(),
            raw_environment_files: Vec::new(),
            saw_socket_section: false,
            socket: SocketSection::default(),
            saw_timer_section: false,
            timer: TimerSection::default(),
            wanted_by: Vec::new(),
            also: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn parse_unit_key(&mut self, key: &str, value: &str, line: usize) -> Result<(), ParseError> {
        match key {
            "Description" => {
                self.description = if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
            }
            "After" => apply_list(&mut self.after, value),
            "Before" => apply_list(&mut self.before, value),
            "Requires" => apply_list(&mut self.requires, value),
            "Wants" => apply_list(&mut self.wants, value),
            "ConditionPathExists" => {
                if value.is_empty() {
                    self.condition_path_exists.clear();
                } else {
                    self.condition_path_exists.push(value.to_string());
                }
            }
            "ConditionPathIsDirectory" => {
                if value.is_empty() {
                    self.condition_path_is_directory.clear();
                } else {
                    self.condition_path_is_directory.push(value.to_string());
                }
            }
            "StartLimitBurst" => {
                if value.is_empty() {
                    self.start_limit_burst = None;
                } else {
                    let parsed: usize =
                        value.parse().map_err(|_| ParseError::InvalidStartLimit {
                            line,
                            key: "StartLimitBurst",
                            value: value.to_string(),
                        })?;
                    if parsed == 0 {
                        return Err(ParseError::InvalidStartLimit {
                            line,
                            key: "StartLimitBurst",
                            value: value.to_string(),
                        });
                    }
                    self.start_limit_burst = Some(parsed);
                }
            }
            "StartLimitIntervalSec" => {
                if value.is_empty() {
                    self.start_limit_interval = None;
                } else {
                    let parsed =
                        parse_timespan(value).map_err(|_| ParseError::InvalidStartLimit {
                            line,
                            key: "StartLimitIntervalSec",
                            value: value.to_string(),
                        })?;
                    self.start_limit_interval = Some(parsed);
                }
            }
            other => self
                .warnings
                .push(format!("ignored directive [Unit] {other}")),
        }
        Ok(())
    }

    fn parse_service_key(&mut self, key: &str, value: &str, line: usize) -> Result<(), ParseError> {
        match key {
            "Type" => {
                if value.is_empty() {
                    self.service_type = ServiceType::Simple;
                    self.is_dbus = false;
                } else {
                    let (kind, warning) = match value {
                        "simple" => (ServiceType::Simple, None),
                        "oneshot" => (ServiceType::Oneshot, None),
                        "forking" => (ServiceType::Forking, None),
                        "notify" => (ServiceType::Notify, None),
                        "idle" => (
                            ServiceType::Simple,
                            Some("Type=idle mapped to simple".to_string()),
                        ),
                        "exec" => (
                            ServiceType::Simple,
                            Some("Type=exec mapped to simple".to_string()),
                        ),
                        "notify-reload" => (
                            ServiceType::Notify,
                            Some("Type=notify-reload mapped to notify".to_string()),
                        ),
                        "dbus" => (
                            ServiceType::Simple,
                            Some("Type=dbus mapped to simple".to_string()),
                        ),
                        other => {
                            return Err(ParseError::InvalidServiceType {
                                line,
                                value: other.to_string(),
                            });
                        }
                    };
                    self.service_type = kind;
                    self.is_dbus = value == "dbus";
                    if let Some(w) = warning {
                        self.warnings.push(w);
                    }
                }
            }
            "ExecStart" => apply_exec(&mut self.raw_exec_start, value, line),
            "ExecStartPre" => apply_exec(&mut self.raw_exec_start_pre, value, line),
            "ExecStop" => apply_exec(&mut self.raw_exec_stop, value, line),
            "ExecStopPost" => apply_exec(&mut self.raw_exec_stop_post, value, line),
            "ExecReload" => apply_exec(&mut self.raw_exec_reload, value, line),
            "RemainAfterExit" => {
                if let Some(b) = parse_bool(value) {
                    self.remain_after_exit = b;
                } else {
                    self.warnings
                        .push(format!("invalid RemainAfterExit={value} ignored"));
                }
            }
            "Restart" => {
                self.restart = match value {
                    "" | "no" => RestartPolicy::No,
                    "always" => RestartPolicy::Always,
                    "on-failure" => RestartPolicy::OnFailure,
                    other => {
                        return Err(ParseError::InvalidRestartPolicy {
                            line,
                            value: other.to_string(),
                        });
                    }
                };
            }
            "RestartSec" => {
                self.restart_sec = if value.is_empty() {
                    DEFAULT_RESTART_SEC
                } else {
                    parse_timespan(value).map_err(|_| ParseError::InvalidTimeSpan {
                        line,
                        value: value.to_string(),
                    })?
                };
            }
            "TimeoutStartSec" => {
                self.timeout_start = if value.is_empty() {
                    None
                } else if value.eq_ignore_ascii_case("infinity") {
                    Some(Duration::ZERO)
                } else {
                    Some(
                        parse_timespan(value).map_err(|_| ParseError::InvalidTimeout {
                            line,
                            key: "TimeoutStartSec",
                            value: value.to_string(),
                        })?,
                    )
                };
            }
            "TimeoutStopSec" => {
                self.timeout_stop = if value.is_empty() {
                    None
                } else if value.eq_ignore_ascii_case("infinity") {
                    Some(Duration::ZERO)
                } else {
                    Some(
                        parse_timespan(value).map_err(|_| ParseError::InvalidTimeout {
                            line,
                            key: "TimeoutStopSec",
                            value: value.to_string(),
                        })?,
                    )
                };
            }
            "User" => self.user = non_empty(value),
            "Group" => self.group = non_empty(value),
            "WorkingDirectory" => self.working_directory = non_empty(value),
            "RuntimeDirectory" => apply_list(&mut self.runtime_directory, value),
            "StateDirectory" => apply_list(&mut self.state_directory, value),
            "CacheDirectory" => apply_list(&mut self.cache_directory, value),
            "LogsDirectory" => apply_list(&mut self.logs_directory, value),
            "RuntimeDirectoryMode" => {
                self.runtime_directory_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "StateDirectoryMode" => {
                self.state_directory_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "CacheDirectoryMode" => {
                self.cache_directory_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "LogsDirectoryMode" => {
                self.logs_directory_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "UMask" => {
                self.umask = parse_optional_mode(key, value, &mut self.warnings);
            }
            "PIDFile" => self.pid_file = non_empty(value),
            "StandardInput" => match value {
                "" | "null" => self.standard_input = StandardInput::Null,
                "tty" | "tty-force" | "tty-fail" => self.standard_input = StandardInput::Tty,
                "inherit" => self.standard_input = StandardInput::Inherit,
                other => self
                    .warnings
                    .push(format!("unsupported StandardInput={other} ignored")),
            },
            "StandardOutput" => match parse_output_target(value) {
                Some(target) => self.standard_output = target,
                None => self
                    .warnings
                    .push(format!("unsupported StandardOutput={value} ignored")),
            },
            "StandardError" => match parse_output_target(value) {
                Some(target) => self.standard_error = target,
                None => self
                    .warnings
                    .push(format!("unsupported StandardError={value} ignored")),
            },
            "TTYPath" => self.tty_path = non_empty(value),
            "NoNewPrivileges" => {
                if let Some(b) = parse_bool(value) {
                    self.no_new_privileges = b;
                } else {
                    self.warnings
                        .push(format!("invalid NoNewPrivileges={value} ignored"));
                }
            }
            "PrivateTmp" => {
                if let Some(b) = parse_bool(value) {
                    self.private_tmp = b;
                } else {
                    self.warnings
                        .push(format!("invalid PrivateTmp={value} ignored"));
                }
            }
            "ProtectSystem" => match value.to_ascii_lowercase().as_str() {
                "" | "no" | "false" | "off" | "0" => self.protect_system = ProtectSystem::Off,
                "yes" | "true" | "on" | "1" => self.protect_system = ProtectSystem::Yes,
                "full" => self.protect_system = ProtectSystem::Full,
                "strict" => self.protect_system = ProtectSystem::Strict,
                other => self
                    .warnings
                    .push(format!("unsupported ProtectSystem={other} ignored")),
            },
            "ProtectHome" => match value.to_ascii_lowercase().as_str() {
                "" | "no" | "false" | "off" | "0" => self.protect_home = ProtectHome::Off,
                "yes" | "true" | "on" | "1" => self.protect_home = ProtectHome::Yes,
                "read-only" => self.protect_home = ProtectHome::ReadOnly,
                "tmpfs" => self.protect_home = ProtectHome::Tmpfs,
                other => self
                    .warnings
                    .push(format!("unsupported ProtectHome={other} ignored")),
            },
            "PrivateDevices" => match parse_bool(value) {
                Some(b) => self.private_devices = b,
                None => self
                    .warnings
                    .push(format!("invalid PrivateDevices={value} ignored")),
            },
            "ReadWritePaths" => {
                if value.is_empty() {
                    self.raw_read_write_paths.clear();
                } else {
                    for item in value.split_whitespace() {
                        self.raw_read_write_paths.push(item.to_string());
                    }
                }
            }
            "CapabilityBoundingSet" => {
                if value.is_empty() {
                    self.capability_bounding_set = None;
                } else {
                    let (invert, rest) = match value.strip_prefix('~') {
                        Some(rest) => (true, rest),
                        None => (false, value),
                    };
                    let mut mask = match self.capability_bounding_set {
                        Some(existing) => existing,
                        None if invert => u64::MAX,
                        None => 0,
                    };
                    for token in rest.split_whitespace() {
                        if let Some(bit) = capability_bit(token) {
                            if invert {
                                mask &= !(1u64 << bit);
                            } else {
                                mask |= 1u64 << bit;
                            }
                        } else {
                            self.warnings.push(format!(
                                "unknown capability '{token}' in CapabilityBoundingSet ignored"
                            ));
                        }
                    }
                    self.capability_bounding_set = Some(mask);
                }
            }
            "Environment" => {
                if value.is_empty() {
                    self.raw_environment.push((line, None));
                } else {
                    self.raw_environment.push((line, Some(value.to_string())));
                }
            }
            "EnvironmentFile" => {
                if value.is_empty() {
                    self.raw_environment_files.clear();
                } else {
                    self.raw_environment_files.push((line, value.to_string()));
                }
            }
            other => self
                .warnings
                .push(format!("ignored directive [Service] {other}")),
        }
        Ok(())
    }

    fn parse_socket_key(&mut self, key: &str, value: &str, _line: usize) -> Result<(), ParseError> {
        match key {
            "ListenStream" => {
                if value.is_empty() {
                    self.socket.listen_stream.clear();
                } else {
                    self.socket.listen_stream.push(value.to_string());
                }
            }
            "ListenDatagram" => {
                if value.is_empty() {
                    self.socket.listen_datagram.clear();
                } else {
                    self.socket.listen_datagram.push(value.to_string());
                }
            }
            "Accept" => match value.to_ascii_lowercase().as_str() {
                "" | "no" | "false" | "0" | "off" => self.socket.accept = false,
                "yes" | "true" | "1" | "on" => {
                    self.socket.accept = false;
                    self.warnings
                        .push("Accept=yes is not supported; treating as Accept=no".to_string());
                }
                other => self
                    .warnings
                    .push(format!("unsupported Accept={other} ignored")),
            },
            "Service" => self.socket.service = non_empty(value),
            "SocketMode" => {
                self.socket.socket_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "DirectoryMode" => {
                self.socket.directory_mode = parse_optional_mode(key, value, &mut self.warnings);
            }
            "Backlog" => {
                if value.is_empty() {
                    self.socket.backlog = None;
                } else {
                    match value.parse::<i32>() {
                        Ok(n) if n > 0 => self.socket.backlog = Some(n),
                        _ => self
                            .warnings
                            .push(format!("invalid Backlog={value} ignored")),
                    }
                }
            }
            "FileDescriptorName" => self.socket.file_descriptor_name = non_empty(value),
            "SocketUser" => self.socket.socket_user = non_empty(value),
            "SocketGroup" => self.socket.socket_group = non_empty(value),
            other => self
                .warnings
                .push(format!("ignored directive [Socket] {other}")),
        }
        Ok(())
    }

    fn parse_timer_key(&mut self, key: &str, value: &str, line: usize) -> Result<(), ParseError> {
        match key {
            "OnBootSec" => {
                self.timer.on_boot_sec = parse_optional_timer_span(value, line)?;
            }
            "OnStartupSec" => {
                self.timer.on_startup_sec = parse_optional_timer_span(value, line)?;
            }
            "OnUnitActiveSec" => {
                let parsed = parse_optional_timer_span(value, line)?;
                if parsed.is_some_and(|d| d.is_zero()) {
                    self.warnings.push(
                        "OnUnitActiveSec=0 ignored to prevent busy-looping epoll".to_string(),
                    );
                    self.timer.on_unit_active_sec = None;
                } else {
                    self.timer.on_unit_active_sec = parsed;
                }
            }
            "Unit" => self.timer.unit = non_empty(value),
            "OnCalendar" => self.warnings.push(
                "OnCalendar= is not supported in minimal monotonic .timer units (I-003); ignored"
                    .to_string(),
            ),
            other => self
                .warnings
                .push(format!("ignored directive [Timer] {other}")),
        }
        Ok(())
    }

    fn parse_install_key(
        &mut self,
        key: &str,
        value: &str,
        _line: usize,
    ) -> Result<(), ParseError> {
        match key {
            "WantedBy" => apply_list(&mut self.wanted_by, value),
            "Also" => apply_list(&mut self.also, value),
            other => self
                .warnings
                .push(format!("ignored directive [Install] {other}")),
        }
        Ok(())
    }

    fn compile(
        self,
        specs: Specifiers,
        read_env_file: &mut dyn FnMut(&str) -> Option<String>,
    ) -> Result<Unit, ParseError> {
        // 1. Environment= assignments in order (empty resets the list).
        let mut environment: BTreeMap<String, String> = BTreeMap::new();
        for (line, raw) in &self.raw_environment {
            match raw {
                None => environment.clear(),
                Some(raw) => {
                    let pairs = parse_environment_line(raw, &specs).map_err(|message| {
                        ParseError::InvalidEnvironment {
                            line: *line,
                            message,
                        }
                    })?;
                    for (key, value) in pairs {
                        environment.insert(key, value);
                    }
                }
            }
        }

        // 2. EnvironmentFile= entries, in order, overriding Environment=.
        let mut environment_files = Vec::new();
        for (line, raw_line) in &self.raw_environment_files {
            let tokens =
                exec::tokenize(raw_line).map_err(|message| ParseError::InvalidEnvironment {
                    line: *line,
                    message,
                })?;
            for token in tokens {
                let expanded = specs.expand(&token.text);
                let (optional, path) = match expanded.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, expanded.as_str()),
                };
                if path.is_empty() {
                    return Err(ParseError::InvalidEnvironment {
                        line: *line,
                        message: "empty EnvironmentFile path".to_string(),
                    });
                }
                match read_env_file(path) {
                    Some(content) => {
                        let pairs = parse_env_file(&content).map_err(|message| {
                            ParseError::InvalidEnvironment {
                                line: *line,
                                message: format!("{path}: {message}"),
                            }
                        })?;
                        for (key, value) in pairs {
                            environment.insert(key, value);
                        }
                    }
                    None => {
                        if !optional {
                            return Err(ParseError::MissingEnvironmentFile {
                                path: path.to_string(),
                            });
                        }
                    }
                }
                environment_files.push(EnvironmentFile {
                    path: path.to_string(),
                    optional,
                });
            }
        }

        // 3. Compile exec lines with the final environment.
        let compile_exec = |raw: &[(usize, String)]| -> Result<Vec<ExecCommand>, ParseError> {
            raw.iter()
                .map(|(line, value)| {
                    parse_exec_line(value, &specs, &environment).map_err(|message| {
                        ParseError::InvalidExecCommand {
                            line: *line,
                            message,
                        }
                    })
                })
                .collect()
        };
        let exec_start = compile_exec(&self.raw_exec_start)?;
        let exec_start_pre = compile_exec(&self.raw_exec_start_pre)?;
        let exec_stop = compile_exec(&self.raw_exec_stop)?;
        let exec_stop_post = compile_exec(&self.raw_exec_stop_post)?;
        let exec_reload = compile_exec(&self.raw_exec_reload)?;

        // 4. Expand specifiers / normalise names in the remaining fields.
        let mut warnings = self.warnings;
        let description = self.description.map(|v| specs.expand(&v));
        let after = compile_unit_list(&self.after, &specs)?;
        let before = compile_unit_list(&self.before, &specs)?;
        let requires = compile_unit_list(&self.requires, &specs)?;
        let wants = compile_unit_list(&self.wants, &specs)?;
        let wanted_by = compile_unit_list(&self.wanted_by, &specs)?;
        let also = compile_unit_list(&self.also, &specs)?;
        let condition_path_exists = compile_path_conditions(&self.condition_path_exists, &specs);
        let condition_path_is_directory =
            compile_path_conditions(&self.condition_path_is_directory, &specs);
        let socket = if self.saw_socket_section || self.name.ends_with(".socket") {
            let mut s = self.socket;
            s.listen_stream = s
                .listen_stream
                .into_iter()
                .map(|v| specs.expand(&v))
                .collect();
            s.listen_datagram = s
                .listen_datagram
                .into_iter()
                .map(|v| specs.expand(&v))
                .collect();
            s.service = s.service.map(|v| specs.expand(&v));
            s.socket_user = s.socket_user.map(|v| specs.expand(&v));
            s.socket_group = s.socket_group.map(|v| specs.expand(&v));
            s.file_descriptor_name = s.file_descriptor_name.map(|v| specs.expand(&v));
            Some(s)
        } else {
            None
        };
        let timer = if self.saw_timer_section || self.name.ends_with(".timer") {
            let mut t = self.timer;
            if let Some(u) = t.unit.take() {
                let expanded = normalize_unit_name(&specs.expand(&u));
                if !valid_unit_name(&expanded) {
                    return Err(ParseError::InvalidUnitName(expanded));
                }
                t.unit = Some(expanded);
            }
            let target = t.target_unit(&self.name);
            if !valid_unit_name(&target) {
                return Err(ParseError::InvalidUnitName(target));
            }
            Some(t)
        } else {
            None
        };

        if specs.instance().is_some_and(str::is_empty) {
            warnings.push(format!(
                "{} is a template unit with no instance; load it as prefix@instance.service",
                self.name
            ));
        }

        Ok(Unit {
            name: self.name,
            unit: UnitSection {
                description,
                after,
                before,
                requires,
                wants,
                condition_path_exists,
                condition_path_is_directory,
                start_limit_burst: self.start_limit_burst,
                start_limit_interval: self.start_limit_interval,
            },
            service: ServiceSection {
                service_type: self.service_type,
                remain_after_exit: self.remain_after_exit,
                is_dbus: self.is_dbus,
                exec_start,
                exec_start_pre,
                exec_stop,
                exec_stop_post,
                exec_reload,
                restart: self.restart,
                restart_sec: self.restart_sec,
                timeout_start: self.timeout_start,
                timeout_stop: self.timeout_stop,
                user: self.user.map(|v| specs.expand(&v)),
                group: self.group.map(|v| specs.expand(&v)),
                working_directory: self.working_directory.map(|v| specs.expand(&v)),
                runtime_directory: expand_string_list(&self.runtime_directory, &specs),
                runtime_directory_mode: self.runtime_directory_mode,
                state_directory: expand_string_list(&self.state_directory, &specs),
                state_directory_mode: self.state_directory_mode,
                cache_directory: expand_string_list(&self.cache_directory, &specs),
                cache_directory_mode: self.cache_directory_mode,
                logs_directory: expand_string_list(&self.logs_directory, &specs),
                logs_directory_mode: self.logs_directory_mode,
                umask: self.umask,
                environment,
                environment_files,
                pid_file: self.pid_file.map(|v| specs.expand(&v)),
                standard_input: self.standard_input,
                standard_output: self.standard_output,
                standard_error: self.standard_error,
                tty_path: self.tty_path.map(|v| specs.expand(&v)),
                no_new_privileges: self.no_new_privileges,
                private_tmp: self.private_tmp,
                protect_system: self.protect_system,
                protect_home: self.protect_home,
                private_devices: self.private_devices,
                read_write_paths: self
                    .raw_read_write_paths
                    .into_iter()
                    .filter_map(|raw| {
                        let expanded = specs.expand(&raw);
                        let trimmed = expanded.trim();
                        let (optional, path) = match trimmed.strip_prefix('-') {
                            Some(rest) => (true, rest),
                            None => (false, trimmed),
                        };
                        if path.is_empty() {
                            None
                        } else {
                            Some(ReadWritePath {
                                path: path.to_string(),
                                optional,
                            })
                        }
                    })
                    .collect(),
                capability_bounding_set: self.capability_bounding_set,
            },
            socket,
            timer,
            install: InstallSection { wanted_by, also },
            warnings,
        })
    }
}

fn compile_path_conditions(raw_list: &[String], specs: &Specifiers) -> Vec<PathCondition> {
    raw_list
        .iter()
        .filter_map(|raw| {
            let expanded = specs.expand(raw);
            let trimmed = expanded.trim();
            let (trigger, rest) = match trimmed.strip_prefix('|') {
                Some(rest) => (true, rest.trim()),
                None => (false, trimmed),
            };
            let (negated, path) = match rest.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, rest),
            };
            if path.is_empty() {
                None
            } else {
                Some(PathCondition {
                    path: path.to_string(),
                    negated,
                    trigger,
                })
            }
        })
        .collect()
}

fn expand_string_list(items: &[String], specs: &Specifiers) -> Vec<String> {
    items.iter().map(|item| specs.expand(item)).collect()
}

fn parse_optional_mode(key: &str, value: &str, warnings: &mut Vec<String>) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    match u32::from_str_radix(value, 8) {
        Ok(mode) if mode <= 0o7777 => Some(mode),
        _ => {
            warnings.push(format!("invalid octal {key}={value} ignored"));
            None
        }
    }
}

fn parse_optional_timer_span(value: &str, line: usize) -> Result<Option<Duration>, ParseError> {
    if value.is_empty() {
        return Ok(None);
    }
    parse_timespan(value)
        .map(Some)
        .map_err(|_| ParseError::InvalidTimeSpan {
            line,
            value: value.to_string(),
        })
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "" | "no" | "false" | "off" | "0" => Some(false),
        "yes" | "true" | "on" | "1" => Some(true),
        _ => None,
    }
}

/// Map Linux capability names (`CAP_CHOWN`..`CAP_CHECKPOINT_RESTORE`) to bit positions.
fn capability_bit(name: &str) -> Option<u32> {
    match name {
        "CAP_CHOWN" => Some(0),
        "CAP_DAC_OVERRIDE" => Some(1),
        "CAP_DAC_READ_SEARCH" => Some(2),
        "CAP_FOWNER" => Some(3),
        "CAP_FSETID" => Some(4),
        "CAP_KILL" => Some(5),
        "CAP_SETGID" => Some(6),
        "CAP_SETUID" => Some(7),
        "CAP_SETPCAP" => Some(8),
        "CAP_LINUX_IMMUTABLE" => Some(9),
        "CAP_NET_BIND_SERVICE" => Some(10),
        "CAP_NET_BROADCAST" => Some(11),
        "CAP_NET_ADMIN" => Some(12),
        "CAP_NET_RAW" => Some(13),
        "CAP_IPC_LOCK" => Some(14),
        "CAP_IPC_OWNER" => Some(15),
        "CAP_SYS_MODULE" => Some(16),
        "CAP_SYS_RAWIO" => Some(17),
        "CAP_SYS_CHROOT" => Some(18),
        "CAP_SYS_PTRACE" => Some(19),
        "CAP_SYS_PACCT" => Some(20),
        "CAP_SYS_ADMIN" => Some(21),
        "CAP_SYS_BOOT" => Some(22),
        "CAP_SYS_NICE" => Some(23),
        "CAP_SYS_RESOURCE" => Some(24),
        "CAP_SYS_TIME" => Some(25),
        "CAP_SYS_TTY_CONFIG" => Some(26),
        "CAP_MKNOD" => Some(27),
        "CAP_LEASE" => Some(28),
        "CAP_AUDIT_WRITE" => Some(29),
        "CAP_AUDIT_CONTROL" => Some(30),
        "CAP_SETFCAP" => Some(31),
        "CAP_MAC_OVERRIDE" => Some(32),
        "CAP_MAC_ADMIN" => Some(33),
        "CAP_SYSLOG" => Some(34),
        "CAP_WAKE_ALARM" => Some(35),
        "CAP_BLOCK_SUSPEND" => Some(36),
        "CAP_AUDIT_READ" => Some(37),
        "CAP_PERFMON" => Some(38),
        "CAP_BPF" => Some(39),
        "CAP_CHECKPOINT_RESTORE" => Some(40),
        _ => None,
    }
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn parse_output_target(value: &str) -> Option<StandardOutput> {
    match value {
        // runix has no binary journal; the captured console log is its
        // equivalent sink, so systemd's journal/kmsg destinations map there.
        "" | "journal" | "journal+console" | "kmsg" | "kmsg+console" => {
            Some(StandardOutput::Capture)
        }
        "null" => Some(StandardOutput::Null),
        "tty" => Some(StandardOutput::Tty),
        "inherit" => Some(StandardOutput::Inherit),
        _ => None,
    }
}

fn apply_exec(list: &mut Vec<(usize, String)>, value: &str, line: usize) {
    if value.is_empty() {
        list.clear();
    } else {
        list.push((line, value.to_string()));
    }
}

fn apply_list(list: &mut Vec<String>, value: &str) {
    if value.trim().is_empty() {
        list.clear();
        return;
    }
    for item in value.split_whitespace() {
        if !list.iter().any(|existing| existing == item) {
            list.push(item.to_string());
        }
    }
}

fn compile_unit_list(items: &[String], specs: &Specifiers) -> Result<Vec<String>, ParseError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let expanded = normalize_unit_name(&specs.expand(item));
        if !valid_unit_name(&expanded) {
            return Err(ParseError::InvalidUnitName(expanded));
        }
        if !out.contains(&expanded) {
            out.push(expanded);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[Unit]
Description=Test service

[Service]
ExecStart=/bin/true
"#;

    #[test]
    fn minimal_defaults() {
        let unit = parse_unit("test.service", MINIMAL).unwrap();
        assert_eq!(unit.name, "test.service");
        assert_eq!(unit.unit.description.as_deref(), Some("Test service"));
        assert_eq!(unit.service.service_type, ServiceType::Simple);
        assert_eq!(unit.service.restart, RestartPolicy::No);
        assert_eq!(unit.service.restart_sec, DEFAULT_RESTART_SEC);
        assert_eq!(unit.service.exec_start.len(), 1);
        assert_eq!(unit.service.exec_start[0].argv, vec!["/bin/true"]);
        assert!(unit.warnings.is_empty());
    }

    #[test]
    fn name_is_normalized() {
        let unit = parse_unit("sshd", MINIMAL).unwrap();
        assert_eq!(unit.name, "sshd.service");
        let unit = parse_unit("getty@tty1.service", MINIMAL).unwrap();
        assert_eq!(unit.name, "getty@tty1.service");
    }

    #[test]
    fn unit_names_must_be_single_basenames() {
        for good in [
            "sshd.service",
            "getty@ttyS0.service",
            "foo-bar_baz.service",
            "foo@1.2.socket",
            "foo\\x2fbar.service",
        ] {
            assert!(valid_unit_name(good), "{good}");
            assert!(parse_unit(good, MINIMAL).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape.service",
            "dir/escape.service",
            "a b.service",
            "a\nb.service",
            "a\0b.service",
            &format!("{}.service", "a".repeat(250)),
        ] {
            assert!(!valid_unit_name(bad), "{bad:?}");
            assert!(matches!(
                parse_unit(bad, MINIMAL),
                Err(ParseError::InvalidUnitName(_))
            ));
        }
    }

    #[test]
    fn dependencies_cannot_escape_unit_directories() {
        for directive in [
            "After=../../outside.service",
            "Before=foo/bar.service",
            "Requires=../x.service",
            "Wants=..",
        ] {
            let text = format!("[Unit]\n{directive}\n[Service]\nExecStart=/bin/true\n");
            assert!(
                matches!(
                    parse_unit("svc.service", &text),
                    Err(ParseError::InvalidUnitName(_))
                ),
                "{directive}"
            );
        }
        for install in ["Also=../escape.service", "WantedBy=../escape.target"] {
            let text =
                format!("[Unit]\nAfter=%n\n[Install]\n{install}\n[Service]\nExecStart=/bin/true\n");
            assert!(matches!(
                parse_unit("svc.service", &text),
                Err(ParseError::InvalidUnitName(_))
            ));
        }
    }

    #[test]
    fn full_mvp_directives() {
        let text = r#"
[Unit]
Description=Full service %n
After=network.target foo
Before=bar.service bar.target
Requires=req.service req
Wants=wants.service

[Service]
Type=notify
ExecStartPre=/bin/echo pre
ExecStart=/usr/bin/app --flag "a b"
ExecReload=/bin/kill -HUP $MAINPID
ExecStop=/bin/echo stop
Restart=on-failure
RestartSec=5s
User=nobody
Group=nogroup
WorkingDirectory=/var/lib/app
Environment="A=1" B="two words"
EnvironmentFile=/etc/default/app
PIDFile=/run/app.pid

[Install]
WantedBy=multi-user.target
"#;
        let unit = parse_unit_with_env_file_reader("full.service", text, &mut |path| {
            assert_eq!(path, "/etc/default/app");
            Some("A=from-file\nC=3\n".to_string())
        })
        .unwrap();
        assert_eq!(
            unit.unit.description.as_deref(),
            Some("Full service full.service")
        );
        assert_eq!(unit.unit.after, vec!["network.target", "foo.service"]);
        assert_eq!(unit.unit.before, vec!["bar.service", "bar.target"]);
        assert_eq!(unit.unit.requires, vec!["req.service"]);
        assert_eq!(unit.unit.wants, vec!["wants.service"]);
        assert_eq!(unit.service.service_type, ServiceType::Notify);
        assert_eq!(unit.service.exec_start_pre.len(), 1);
        assert_eq!(
            unit.service.exec_start[0].argv,
            vec!["/usr/bin/app", "--flag", "a b"]
        );
        assert_eq!(
            unit.service.exec_reload[0].argv,
            vec!["/bin/kill", "-HUP", "$MAINPID"]
        );
        assert_eq!(unit.service.exec_stop.len(), 1);
        assert_eq!(unit.service.restart, RestartPolicy::OnFailure);
        assert_eq!(unit.service.restart_sec, Duration::from_secs(5));
        assert_eq!(unit.service.user.as_deref(), Some("nobody"));
        assert_eq!(unit.service.group.as_deref(), Some("nogroup"));
        assert_eq!(
            unit.service.working_directory.as_deref(),
            Some("/var/lib/app")
        );
        // EnvironmentFile overrides Environment=
        assert_eq!(
            unit.service.environment.get("A").map(String::as_str),
            Some("from-file")
        );
        assert_eq!(
            unit.service.environment.get("B").map(String::as_str),
            Some("two words")
        );
        assert_eq!(
            unit.service.environment.get("C").map(String::as_str),
            Some("3")
        );
        assert_eq!(
            unit.service.environment_files,
            vec![EnvironmentFile {
                path: "/etc/default/app".to_string(),
                optional: false,
            }]
        );
        assert_eq!(unit.service.pid_file.as_deref(), Some("/run/app.pid"));
        assert_eq!(unit.install.wanted_by, vec!["multi-user.target"]);
        assert!(unit.is_wanted_by("multi-user.target"));
        assert!(!unit.is_wanted_by("graphical.target"));
    }

    #[test]
    fn unknown_directives_become_warnings_not_errors() {
        let text = r#"
[Unit]
Description=Warn
Documentation=man:foo(8)
Conflicts=other.service

[Service]
ExecStart=/bin/true
ProtectSystem=strict
CapabilityBoundingSet=~CAP_SYS_ADMIN
KillMode=process

[Install]
Alias=foo.service
WantedBy=multi-user.target

[UnknownSection]
Whatever=yes
"#;
        let unit = parse_unit("warn.service", text).unwrap();
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("ignored section [UnknownSection]"))
        );
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("[Unit] Documentation"))
        );
        assert!(unit.warnings.iter().any(|w| w.contains("[Unit] Conflicts")));
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("[Service] KillMode"))
        );
        assert_eq!(unit.service.protect_system, ProtectSystem::Strict);
        assert!(unit.service.capability_bounding_set.is_some());
        assert!(unit.warnings.iter().any(|w| w.contains("[Install] Alias")));
        assert!(
            !unit.warnings.iter().any(|w| w.contains("Whatever")),
            "keys inside ignored sections must not spam warnings"
        );
    }

    #[test]
    fn type_mapping_and_errors() {
        for (raw, expected) in [
            ("simple", ServiceType::Simple),
            ("oneshot", ServiceType::Oneshot),
            ("forking", ServiceType::Forking),
            ("notify", ServiceType::Notify),
            ("idle", ServiceType::Simple),
            ("exec", ServiceType::Simple),
            ("notify-reload", ServiceType::Notify),
            ("dbus", ServiceType::Simple),
        ] {
            let text = format!("[Service]\nType={raw}\nExecStart=/bin/true\n");
            let unit = parse_unit("t.service", &text).unwrap();
            assert_eq!(unit.service.service_type, expected, "Type={raw}");
            if raw == "idle" {
                assert!(
                    unit.warnings
                        .iter()
                        .any(|w| w.contains("Type=idle mapped to simple"))
                );
            }
            if raw == "dbus" {
                assert!(
                    unit.warnings
                        .iter()
                        .any(|w| w.contains("Type=dbus mapped to simple"))
                );
            }
        }
        let err = parse_unit("t.service", "[Service]\nType=weird\n").unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidServiceType {
                line: 2,
                value: "weird".to_string()
            }
        );
    }

    #[test]
    fn restart_policy_errors() {
        let err = parse_unit("t.service", "[Service]\nRestart=sometimes\n").unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidRestartPolicy {
                line: 2,
                value: "sometimes".to_string()
            }
        );
        let err = parse_unit("t.service", "[Service]\nRestartSec=soon\n").unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidTimeSpan {
                line: 2,
                value: "soon".to_string()
            }
        );
    }

    #[test]
    fn line_and_section_errors() {
        let err = parse_unit("t.service", "[Service]\nnot a directive\n").unwrap_err();
        assert_eq!(
            err,
            ParseError::MissingEquals {
                line: 2,
                content: "not a directive".to_string()
            }
        );
        let err = parse_unit("t.service", "[Service]\n=value\n").unwrap_err();
        assert_eq!(err, ParseError::MissingKey { line: 2 });
    }

    #[test]
    fn comments_blank_lines_and_continuations() {
        let text = r#"
# comment
; other comment
[Unit]
Description=Continued \
    description

[Service]
ExecStart=/usr/bin/app \
    --one \
    --two
"#;
        let unit = parse_unit("cont.service", text).unwrap();
        assert_eq!(
            unit.unit.description.as_deref(),
            Some("Continued description")
        );
        assert_eq!(
            unit.service.exec_start[0].argv,
            vec!["/usr/bin/app", "--one", "--two"]
        );
    }

    #[test]
    fn empty_value_resets_lists() {
        let text = r#"
[Unit]
After=a.service b.service
After=
Requires=x.service
Requires=

[Service]
ExecStart=/bin/true
ExecStart=
Environment=A=1
Environment=
EnvironmentFile=/tmp/a
EnvironmentFile=

[Install]
WantedBy=multi-user.target
WantedBy=
"#;
        let unit = parse_unit("reset.service", text).unwrap();
        assert!(unit.unit.after.is_empty());
        assert!(unit.unit.requires.is_empty());
        assert!(unit.service.exec_start.is_empty());
        assert!(unit.service.environment.is_empty());
        assert!(unit.service.environment_files.is_empty());
        assert!(unit.install.wanted_by.is_empty());
    }

    #[test]
    fn optional_and_required_environment_files() {
        let text = r#"
[Service]
ExecStart=/bin/true
EnvironmentFile=-/etc/optional.conf
"#;
        let unit = parse_unit("opt.service", text).unwrap();
        assert_eq!(unit.service.environment_files.len(), 1);
        assert!(unit.service.environment_files[0].optional);

        let text = r#"
[Service]
ExecStart=/bin/true
EnvironmentFile=/etc/required.conf
"#;
        let err = parse_unit("req.service", text).unwrap_err();
        assert_eq!(
            err,
            ParseError::MissingEnvironmentFile {
                path: "/etc/required.conf".to_string()
            }
        );
        // With a reader providing content it parses.
        let unit = parse_unit_with_env_file_reader("req.service", text, &mut |path| {
            (path == "/etc/required.conf").then(|| "FOO=bar\n".to_string())
        })
        .unwrap();
        assert_eq!(
            unit.service.environment.get("FOO").map(String::as_str),
            Some("bar")
        );
    }

    #[test]
    fn template_unit_gets_instance_warning_when_uninstantiated() {
        let unit = parse_unit("getty@.service", MINIMAL).unwrap();
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("template unit with no instance"))
        );
    }

    #[test]
    fn start_limit_directives() {
        let text = r#"
[Unit]
StartLimitBurst=3
StartLimitIntervalSec=250ms
[Service]
ExecStart=/bin/true
"#;
        let unit = parse_unit("limit.service", text).unwrap();
        assert_eq!(unit.unit.start_limit_burst, Some(3));
        assert_eq!(
            unit.unit.start_limit_interval,
            Some(Duration::from_millis(250))
        );

        // Empty resets to defaults (None)
        let reset = "[Unit]\nStartLimitBurst=3\nStartLimitIntervalSec=250ms\nStartLimitBurst=\nStartLimitIntervalSec=\n[Service]\nExecStart=/bin/true\n";
        let unit = parse_unit("limit.service", reset).unwrap();
        assert_eq!(unit.unit.start_limit_burst, None);
        assert_eq!(unit.unit.start_limit_interval, None);

        // Zero interval disables the limit and is accepted
        let text = "[Unit]\nStartLimitIntervalSec=0\n[Service]\nExecStart=/bin/true\n";
        let unit = parse_unit("limit.service", text).unwrap();
        assert_eq!(unit.unit.start_limit_interval, Some(Duration::ZERO));

        // Invalid values are errors with line numbers
        let err = parse_unit(
            "limit.service",
            "[Unit]\nStartLimitBurst=0\n[Service]\nExecStart=/bin/true\n",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidStartLimit {
                line: 2,
                key: "StartLimitBurst",
                value: "0".to_string()
            }
        );
        let err = parse_unit(
            "limit.service",
            "[Unit]\nStartLimitIntervalSec=soon\n[Service]\nExecStart=/bin/true\n",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidStartLimit {
                line: 2,
                key: "StartLimitIntervalSec",
                value: "soon".to_string()
            }
        );
    }

    #[test]
    fn timeout_directives() {
        let text = r#"
[Service]
ExecStart=/bin/true
TimeoutStartSec=250ms
TimeoutStopSec=2s
"#;
        let unit = parse_unit("timeout.service", text).unwrap();
        assert_eq!(unit.service.timeout_start, Some(Duration::from_millis(250)));
        assert_eq!(unit.service.timeout_stop, Some(Duration::from_secs(2)));

        // Empty resets to None (defaults apply)
        let text = "[Service]\nExecStart=/bin/true\nTimeoutStartSec=1s\nTimeoutStopSec=1s\nTimeoutStartSec=\nTimeoutStopSec=\n";
        let unit = parse_unit("timeout.service", text).unwrap();
        assert_eq!(unit.service.timeout_start, None);
        assert_eq!(unit.service.timeout_stop, None);

        let err = parse_unit(
            "timeout.service",
            "[Service]\nTimeoutStartSec=soon\nExecStart=/bin/true\n",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidTimeout {
                line: 2,
                key: "TimeoutStartSec",
                value: "soon".to_string()
            }
        );
        let err = parse_unit(
            "timeout.service",
            "[Service]\nTimeoutStopSec=later\nExecStart=/bin/true\n",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidTimeout {
                line: 2,
                key: "TimeoutStopSec",
                value: "later".to_string()
            }
        );
    }

    #[test]
    fn standard_stream_directives() {
        let text = r#"
[Service]
ExecStart=/bin/true
StandardInput=tty
StandardOutput=tty
StandardError=null
TTYPath=/dev/tty1
"#;
        let unit = parse_unit("getty.service", text).unwrap();
        assert_eq!(unit.service.standard_input, StandardInput::Tty);
        assert_eq!(unit.service.standard_output, StandardOutput::Tty);
        assert_eq!(unit.service.standard_error, StandardOutput::Null);
        assert_eq!(unit.service.tty_path.as_deref(), Some("/dev/tty1"));
        assert!(unit.warnings.is_empty());

        // systemd journal/kmsg destinations map to runix's captured console log
        let unit = parse_unit(
            "app.service",
            "[Service]\nExecStart=/bin/true\nStandardOutput=journal\nStandardError=kmsg\n",
        )
        .unwrap();
        assert_eq!(unit.service.standard_output, StandardOutput::Capture);
        assert_eq!(unit.service.standard_error, StandardOutput::Capture);

        let unit = parse_unit(
            "getty.service",
            "[Service]\nExecStart=/bin/true\nStandardInput=tty-force\nStandardOutput=inherit\n",
        )
        .unwrap();
        assert_eq!(unit.service.standard_input, StandardInput::Tty);
        assert_eq!(unit.service.standard_output, StandardOutput::Inherit);

        // Unsupported values warn and leave the defaults intact
        let unit = parse_unit(
            "app.service",
            "[Service]\nExecStart=/bin/true\nStandardInput=file:/tmp/in\nStandardOutput=file:/tmp/out\n",
        )
        .unwrap();
        assert_eq!(unit.service.standard_input, StandardInput::Null);
        assert_eq!(unit.service.standard_output, StandardOutput::Capture);
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("unsupported StandardInput=file:/tmp/in"))
        );
        assert!(
            unit.warnings
                .iter()
                .any(|w| w.contains("unsupported StandardOutput=file:/tmp/out"))
        );
    }

    #[test]
    fn parse_timespans() {
        assert_eq!(parse_timespan("0").unwrap(), Duration::ZERO);
        assert_eq!(parse_timespan("5").unwrap(), Duration::from_secs(5));
        assert_eq!(parse_timespan("42s").unwrap(), Duration::from_secs(42));
        assert_eq!(parse_timespan("100ms").unwrap(), Duration::from_millis(100));
        assert_eq!(parse_timespan("1min").unwrap(), Duration::from_secs(60));
        assert_eq!(parse_timespan("1m").unwrap(), Duration::from_secs(60));
        assert_eq!(
            parse_timespan("1s 500ms").unwrap(),
            Duration::from_millis(1500)
        );
        assert_eq!(parse_timespan("2h").unwrap(), Duration::from_secs(7200));
        assert!(parse_timespan("18446744073709551615m").is_err());
        assert!(parse_timespan("18446744073709551615h").is_err());
        assert!(parse_timespan("18446744073709551615d").is_err());
        assert!(parse_timespan("18446744073709551615s 1s").is_err());
        assert!(parse_timespan("").is_err());
        assert!(parse_timespan("abc").is_err());
        assert!(parse_timespan("5lightyears").is_err());
    }

    #[test]
    fn condition_directories_umask_and_socket_directives() {
        let svc = parse_unit(
            "svc.service",
            r#"
[Unit]
ConditionPathExists=/etc/present
ConditionPathExists=!/etc/absent
ConditionPathExists=|!/etc/key1
ConditionPathExists=|!/etc/key2

[Service]
RuntimeDirectory=svc run-sub
RuntimeDirectoryMode=0750
StateDirectory=svc-state
StateDirectoryMode=0700
CacheDirectory=svc-cache
LogsDirectory=svc-logs
UMask=0077
ExecStart=/bin/true
"#,
        )
        .unwrap();
        assert_eq!(svc.unit.condition_path_exists.len(), 4);
        assert_eq!(svc.unit.condition_path_exists[0].path, "/etc/present");
        assert!(!svc.unit.condition_path_exists[0].negated);
        assert!(!svc.unit.condition_path_exists[0].trigger);
        assert_eq!(svc.unit.condition_path_exists[1].path, "/etc/absent");
        assert!(svc.unit.condition_path_exists[1].negated);
        assert!(!svc.unit.condition_path_exists[1].trigger);
        assert_eq!(svc.unit.condition_path_exists[2].path, "/etc/key1");
        assert!(svc.unit.condition_path_exists[2].negated);
        assert!(svc.unit.condition_path_exists[2].trigger);
        assert_eq!(svc.unit.condition_path_exists[3].path, "/etc/key2");
        assert!(svc.unit.condition_path_exists[3].negated);
        assert!(svc.unit.condition_path_exists[3].trigger);
        assert_eq!(svc.service.runtime_directory, vec!["svc", "run-sub"]);
        assert_eq!(svc.service.runtime_directory_mode, Some(0o750));
        assert_eq!(svc.service.state_directory, vec!["svc-state"]);
        assert_eq!(svc.service.state_directory_mode, Some(0o700));
        assert_eq!(svc.service.cache_directory, vec!["svc-cache"]);
        assert_eq!(svc.service.logs_directory, vec!["svc-logs"]);
        assert_eq!(svc.service.umask, Some(0o077));
        assert!(svc.socket.is_none());
        assert!(!svc.is_socket());
        assert!(svc.warnings.is_empty(), "{:?}", svc.warnings);

        let sock = parse_unit(
            "demo.socket",
            r#"
[Unit]
Description=Demo socket

[Socket]
ListenStream=/run/demo.sock
ListenDatagram=127.0.0.1:9999
SocketMode=0660
DirectoryMode=0750
Backlog=64
FileDescriptorName=demo-fd
Accept=yes
"#,
        )
        .unwrap();
        assert!(sock.is_socket());
        let s = sock.socket.as_ref().unwrap();
        assert_eq!(s.listen_stream, vec!["/run/demo.sock"]);
        assert_eq!(s.listen_datagram, vec!["127.0.0.1:9999"]);
        assert_eq!(s.socket_mode, Some(0o660));
        assert_eq!(s.directory_mode, Some(0o750));
        assert_eq!(s.backlog, Some(64));
        assert_eq!(s.file_descriptor_name.as_deref(), Some("demo-fd"));
        assert!(!s.accept);
        assert_eq!(s.target_service("demo.socket"), "demo.service");
        assert!(
            sock.warnings
                .iter()
                .any(|w| w.contains("Accept=yes is not supported"))
        );
    }

    #[test]
    fn install_also_parses_expands_and_resets() {
        let unit = parse_unit(
            "demo@foo.service",
            "[Service]\nExecStart=/bin/true\n[Install]\nAlso=old.socket\nAlso=\nAlso=demo@%i.socket helper.service\n",
        )
        .unwrap();
        assert_eq!(unit.install.also, vec!["demo@foo.socket", "helper.service"]);
        assert!(unit.warnings.is_empty(), "{:?}", unit.warnings);
    }

    #[test]
    fn upstream_docker_bluetooth_directives_parse() {
        let sock = parse_unit(
            "docker.socket",
            "[Socket]\nListenStream=/run/docker.sock\nSocketMode=0660\nSocketUser=root\nSocketGroup=docker\n",
        )
        .unwrap();
        let s = sock.socket.as_ref().unwrap();
        assert_eq!(s.socket_user.as_deref(), Some("root"));
        assert_eq!(s.socket_group.as_deref(), Some("docker"));
        assert_eq!(s.socket_mode, Some(0o660));
        assert!(sock.warnings.is_empty(), "{:?}", sock.warnings);

        let svc = parse_unit(
            "docker.service",
            "[Unit]\nConditionPathIsDirectory=/sys/class/bluetooth\n[Service]\nTimeoutStartSec=0\nTimeoutStopSec=infinity\nExecStart=/bin/true\n",
        )
        .unwrap();
        assert_eq!(svc.unit.condition_path_is_directory.len(), 1);
        assert_eq!(
            svc.unit.condition_path_is_directory[0].path,
            "/sys/class/bluetooth"
        );
        assert_eq!(svc.service.timeout_start, Some(Duration::ZERO));
        assert_eq!(svc.service.timeout_stop, Some(Duration::ZERO));
        assert!(svc.warnings.is_empty(), "{:?}", svc.warnings);
    }

    #[test]
    fn timer_unit_parses_monotonic_directives_and_guards() {
        let timer = parse_unit(
            "cleanup.timer",
            "[Unit]\nDescription=Cleanup\n[Timer]\nOnBootSec=10s\nOnStartupSec=500ms\nOnUnitActiveSec=5min\nOnCalendar=daily\nUnit=worker.service\n",
        )
        .unwrap();
        assert!(timer.is_timer());
        let t = timer.timer.as_ref().unwrap();
        assert_eq!(t.on_boot_sec, Some(Duration::from_secs(10)));
        assert_eq!(t.on_startup_sec, Some(Duration::from_millis(500)));
        assert_eq!(t.on_unit_active_sec, Some(Duration::from_secs(300)));
        assert_eq!(t.target_unit("cleanup.timer"), "worker.service");
        assert!(
            timer
                .warnings
                .iter()
                .any(|w| w.contains("OnCalendar= is not supported")),
            "{:?}",
            timer.warnings
        );

        let default_target = parse_unit("backup.timer", "[Timer]\nOnUnitActiveSec=0\n").unwrap();
        let dt = default_target.timer.as_ref().unwrap();
        assert_eq!(dt.target_unit("backup.timer"), "backup.service");
        assert_eq!(dt.on_unit_active_sec, None);
        assert!(
            default_target
                .warnings
                .iter()
                .any(|w| w.contains("OnUnitActiveSec=0 ignored")),
            "{:?}",
            default_target.warnings
        );

        assert!(matches!(
            parse_unit("bad.timer", "[Timer]\nUnit=../escape.service\n"),
            Err(ParseError::InvalidUnitName(_))
        ));
        assert!(matches!(
            parse_unit("bad-span.timer", "[Timer]\nOnStartupSec=nope\n"),
            Err(ParseError::InvalidTimeSpan { .. })
        ));
    }

    #[test]
    fn sandbox_directives_parse_invert_and_reset() {
        let unit = parse_unit(
            "hardened.service",
            "[Service]\nExecStart=/bin/true\nNoNewPrivileges=yes\nPrivateTmp=true\nProtectSystem=strict\nReadWritePaths=/var/lib/app -/var/log/app\nCapabilityBoundingSet=~CAP_SYS_ADMIN CAP_NET_RAW\nCapabilityBoundingSet=~CAP_MKNOD\n",
        )
        .unwrap();
        assert!(unit.service.no_new_privileges);
        assert!(unit.service.private_tmp);
        assert_eq!(unit.service.protect_system, ProtectSystem::Strict);
        assert_eq!(unit.service.read_write_paths.len(), 2);
        assert_eq!(unit.service.read_write_paths[0].path, "/var/lib/app");
        assert!(!unit.service.read_write_paths[0].optional);
        assert_eq!(unit.service.read_write_paths[1].path, "/var/log/app");
        assert!(unit.service.read_write_paths[1].optional);
        let mask = unit.service.capability_bounding_set.unwrap();
        assert_eq!(mask & (1u64 << capability_bit("CAP_SYS_ADMIN").unwrap()), 0);
        assert_eq!(mask & (1u64 << capability_bit("CAP_NET_RAW").unwrap()), 0);
        assert_eq!(mask & (1u64 << capability_bit("CAP_MKNOD").unwrap()), 0);
        assert_ne!(
            mask & (1u64 << capability_bit("CAP_NET_BIND_SERVICE").unwrap()),
            0
        );
        assert!(unit.warnings.is_empty(), "{:?}", unit.warnings);

        let reset = parse_unit(
            "reset.service",
            "[Service]\nExecStart=/bin/true\nNoNewPrivileges=yes\nNoNewPrivileges=no\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=\nReadWritePaths=/tmp/x\nReadWritePaths=\n",
        )
        .unwrap();
        assert!(!reset.service.no_new_privileges);
        assert_eq!(reset.service.capability_bounding_set, None);
        assert!(reset.service.read_write_paths.is_empty());
        assert!(reset.warnings.is_empty(), "{:?}", reset.warnings);
    }

    #[test]
    fn protect_home_and_private_devices_parse() {
        let u = parse_unit(
            "home.service",
            "[Service]\nExecStart=/bin/true\nProtectHome=read-only\nPrivateDevices=yes\n",
        )
        .unwrap();
        assert_eq!(u.service.protect_home, ProtectHome::ReadOnly);
        assert!(u.service.private_devices);
        assert!(u.warnings.is_empty(), "{:?}", u.warnings);

        let u2 = parse_unit(
            "home2.service",
            "[Service]\nExecStart=/bin/true\nProtectHome=tmpfs\nPrivateDevices=no\n",
        )
        .unwrap();
        assert_eq!(u2.service.protect_home, ProtectHome::Tmpfs);
        assert!(!u2.service.private_devices);

        let u3 = parse_unit(
            "home3.service",
            "[Service]\nExecStart=/bin/true\nProtectHome=bogus\n",
        )
        .unwrap();
        assert_eq!(u3.service.protect_home, ProtectHome::Off);
        assert!(u3.warnings.iter().any(|w| w.contains("ProtectHome")));
    }

    #[test]
    fn exec_stop_post_parses_and_resets() {
        let u = parse_unit(
            "persist.service",
            "[Service]\nExecStart=/usr/bin/app\nExecStopPost=/bin/rm -rf /run/app\nExecStopPost=-/bin/true\n",
        )
        .unwrap();
        assert_eq!(u.service.exec_stop_post.len(), 2);
        assert_eq!(
            u.service.exec_stop_post[0].argv,
            vec!["/bin/rm", "-rf", "/run/app"]
        );
        assert!(!u.service.exec_stop_post[0].flags.ignore_failure);
        assert!(u.service.exec_stop_post[1].flags.ignore_failure);

        let reset = parse_unit(
            "reset.service",
            "[Service]\nExecStart=/usr/bin/app\nExecStopPost=/bin/rm -rf /run/app\nExecStopPost=\nExecStopPost=/bin/echo done\n",
        )
        .unwrap();
        assert_eq!(reset.service.exec_stop_post.len(), 1);
        assert_eq!(
            reset.service.exec_stop_post[0].argv,
            vec!["/bin/echo", "done"]
        );
    }

    #[test]
    fn remain_after_exit_parses_and_resets() {
        let on = parse_unit(
            "setup.service",
            "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\n",
        )
        .unwrap();
        assert!(on.service.remain_after_exit);

        let off = parse_unit(
            "setup.service",
            "[Service]\nType=oneshot\nRemainAfterExit=yes\nRemainAfterExit=no\nExecStart=/bin/true\n",
        )
        .unwrap();
        assert!(!off.service.remain_after_exit);
    }
}
