//! Command line parsing for the `runix` binary.
//!
//! Kept in `runix-core` (no syscalls) so it can be unit tested directly.

use std::fmt;
use std::path::PathBuf;

use crate::paths;

/// Text printed for `runix --help`.
pub const HELP: &str = "\
runix - minimal Linux init system and service supervisor

USAGE:
    runix [OPTIONS] [UNIT...]
    runix [OPTIONS] -- COMMAND [ARGS...]

OPTIONS:
    -h, --help              Show this help and exit
    -V, --version           Show version and exit
        --no-mounts         Skip early mounts even when running as PID 1
        --tick-ms <N>       Event loop timerfd period in milliseconds (default 1000)
        --stop-grace-ms <N> Time to wait after SIGTERM before cgroup.kill (default 2000)
        --unit-dir <DIR>    Unit search directory (repeatable, highest priority first);
                             defaults to /etc/runix/system, /run/runix/system,
                             /usr/lib/runix/system, /etc/systemd/system,
                             /run/systemd/system, /usr/lib/systemd/system
        --enabled-dir <DIR> Directory holding enabled-unit symlinks
                             (default /etc/runix/enabled in PID 1,
                             $TMPDIR/runix-enabled-<pid> otherwise)
        --control-socket <PATH>
                             Control socket path (default /run/runix/control.sock in
                             PID 1, $TMPDIR/runix-<pid>/control.sock otherwise;
                             PID 1 socket is 0666 with SO_PEERCRED checks,
                             subreaper directory/socket are 0700/0600)
        -- COMMAND ...      Spawn COMMAND under supervision (development/test helper)

ARGS:
    UNIT...                  Unit names to start (e.g. sshd.service, getty@ttyS0.service).
                             Without UNIT arguments, units in the enabled directory are
                             loaded; if it is empty, all concrete *.service files found in
                             the unit directories are loaded and started in graph order.

ENVIRONMENT:
    RUNIX_LOG_LEVEL          Console log level: debug|info|warn|error|quiet (default info)
    RUNIX_LOG_TICKS          When set, log every event-loop timer tick
    runix.log_level=<level>  Kernel cmdline option overriding RUNIX_LOG_LEVEL (last wins)
    runix.log_file=<path>    Kernel cmdline option overriding RUNIX_LOG_FILE (none/off disables)
    runix.on_fatal=<policy>  PID 1 fatal policy: emergency (default), park, reboot, poweroff
    runix.boot_test=1        Kernel cmdline option: spawn /etc/runix/boot-test.sh

NOTES:
    When started as PID 1, runix mounts /proc, /sys, /dev, /run and
    /sys/fs/cgroup, places each service in /sys/fs/cgroup/runix/<unit>, reaps
    orphaned children and powers off or reboots on SIGTERM/SIGINT. When not
    PID 1 it enables PR_SET_CHILD_SUBREAPER and uses the delegated cgroup of
    the current process (falling back to no cgroups if not writable), then
    exits cleanly on the same signals.
";

/// Errors produced while parsing arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    UnknownOption(String),
    MissingValue(&'static str),
    InvalidValue { option: &'static str, value: String },
    EmptyExec,
    DuplicateExec,
    ExecAndUnits,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::UnknownOption(opt) => write!(f, "unknown option: {opt}"),
            ConfigError::MissingValue(opt) => write!(f, "option {opt} requires a value"),
            ConfigError::InvalidValue { option, value } => {
                write!(f, "invalid value for {option}: {value}")
            }
            ConfigError::EmptyExec => write!(f, "`--` must be followed by a command"),
            ConfigError::DuplicateExec => write!(f, "only one command may follow `--`"),
            ConfigError::ExecAndUnits => {
                write!(f, "cannot combine UNIT arguments with `-- COMMAND`")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Parsed command line configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Command (program + arguments) to spawn under supervision.
    pub exec: Option<Vec<String>>,
    /// Period of the timerfd tick in milliseconds.
    pub tick_ms: u64,
    /// Grace period after SIGTERM before cgroup.kill, in milliseconds.
    pub stop_grace_ms: u64,
    /// Skip early mounts even in PID 1 mode.
    pub no_mounts: bool,
    /// Unit search directories in priority order (`--unit-dir`).
    pub unit_dirs: Vec<PathBuf>,
    /// Directory holding enabled-unit symlinks (`--enabled-dir`).
    pub enabled_dir: Option<PathBuf>,
    /// Control socket path (`--control-socket`).
    pub control_socket: Option<PathBuf>,
    /// Units requested to start (positional arguments).
    pub units: Vec<String>,
    /// `--help` / `-h` was requested.
    pub help: bool,
    /// `--version` / `-V` was requested.
    pub version: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            exec: None,
            tick_ms: paths::DEFAULT_TICK_MS,
            stop_grace_ms: paths::DEFAULT_STOP_GRACE_MS,
            no_mounts: false,
            unit_dirs: Vec::new(),
            enabled_dir: None,
            control_socket: None,
            units: Vec::new(),
            help: false,
            version: false,
        }
    }
}

impl Config {
    /// Parse arguments (excluding argv[0]).
    pub fn parse<I>(args: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = String>,
    {
        let mut cfg = Config::default();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "-h" | "--help" => cfg.help = true,
                "-V" | "--version" => cfg.version = true,
                "--no-mounts" => cfg.no_mounts = true,
                "--tick-ms" => {
                    let value = it.next().ok_or(ConfigError::MissingValue("--tick-ms"))?;
                    cfg.tick_ms = parse_positive(&value, "--tick-ms")?;
                }
                "--stop-grace-ms" => {
                    let value = it
                        .next()
                        .ok_or(ConfigError::MissingValue("--stop-grace-ms"))?;
                    cfg.stop_grace_ms = parse_positive(&value, "--stop-grace-ms")?;
                }
                "--unit-dir" => {
                    let value = it.next().ok_or(ConfigError::MissingValue("--unit-dir"))?;
                    if value.is_empty() {
                        return Err(ConfigError::InvalidValue {
                            option: "--unit-dir",
                            value,
                        });
                    }
                    cfg.unit_dirs.push(PathBuf::from(value));
                }
                "--enabled-dir" => {
                    let value = it
                        .next()
                        .ok_or(ConfigError::MissingValue("--enabled-dir"))?;
                    if value.is_empty() {
                        return Err(ConfigError::InvalidValue {
                            option: "--enabled-dir",
                            value,
                        });
                    }
                    cfg.enabled_dir = Some(PathBuf::from(value));
                }
                "--control-socket" => {
                    let value = it
                        .next()
                        .ok_or(ConfigError::MissingValue("--control-socket"))?;
                    if value.is_empty() {
                        return Err(ConfigError::InvalidValue {
                            option: "--control-socket",
                            value,
                        });
                    }
                    cfg.control_socket = Some(PathBuf::from(value));
                }
                "--" => {
                    if cfg.exec.is_some() {
                        return Err(ConfigError::DuplicateExec);
                    }
                    if !cfg.units.is_empty() {
                        return Err(ConfigError::ExecAndUnits);
                    }
                    let cmd: Vec<String> = it.by_ref().collect();
                    if cmd.is_empty() {
                        return Err(ConfigError::EmptyExec);
                    }
                    cfg.exec = Some(cmd);
                    break;
                }
                other if other.starts_with('-') => {
                    return Err(ConfigError::UnknownOption(arg));
                }
                other => {
                    if cfg.exec.is_some() {
                        return Err(ConfigError::ExecAndUnits);
                    }
                    cfg.units.push(other.to_string());
                }
            }
        }
        Ok(cfg)
    }

    /// Parse arguments when running as PID 1.
    ///
    /// The Linux kernel passes unrecognized bare command-line words (such as
    /// `splash`, `rhgb`, or `single`) directly to PID 1 as `argv[1..]`. Unlike
    /// subreaper mode, PID 1 never treats arbitrary positional arguments as
    /// service units and never fails boot because of an unknown flag or value.
    /// Returns `(config, ignored_args)` so PID 1 can log warnings once the log
    /// sink is initialized.
    pub fn parse_pid1<I>(args: I) -> (Self, Vec<String>)
    where
        I: IntoIterator<Item = String>,
    {
        let mut cfg = Config::default();
        let mut ignored = Vec::new();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "-h" | "--help" => cfg.help = true,
                "-V" | "--version" => cfg.version = true,
                "--no-mounts" => cfg.no_mounts = true,
                "--tick-ms" => match it.next() {
                    Some(value) => match parse_positive(&value, "--tick-ms") {
                        Ok(ms) => cfg.tick_ms = ms,
                        Err(_) => ignored.push(format!("--tick-ms {value}")),
                    },
                    None => ignored.push(arg),
                },
                "--stop-grace-ms" => match it.next() {
                    Some(value) => match parse_positive(&value, "--stop-grace-ms") {
                        Ok(ms) => cfg.stop_grace_ms = ms,
                        Err(_) => ignored.push(format!("--stop-grace-ms {value}")),
                    },
                    None => ignored.push(arg),
                },
                "--unit-dir" => match it.next() {
                    Some(value) if !value.is_empty() => cfg.unit_dirs.push(PathBuf::from(value)),
                    Some(value) => ignored.push(format!("--unit-dir {value}")),
                    None => ignored.push(arg),
                },
                "--enabled-dir" => match it.next() {
                    Some(value) if !value.is_empty() => {
                        cfg.enabled_dir = Some(PathBuf::from(value))
                    }
                    Some(value) => ignored.push(format!("--enabled-dir {value}")),
                    None => ignored.push(arg),
                },
                "--control-socket" => match it.next() {
                    Some(value) if !value.is_empty() => {
                        cfg.control_socket = Some(PathBuf::from(value));
                    }
                    Some(value) => ignored.push(format!("--control-socket {value}")),
                    None => ignored.push(arg),
                },
                "--" => {
                    let cmd: Vec<String> = it.by_ref().collect();
                    if cmd.is_empty() {
                        ignored.push(arg);
                    } else {
                        cfg.exec = Some(cmd);
                    }
                    break;
                }
                other if other.starts_with("runix.") => {
                    // Namespaced kernel parameters are read from /proc/cmdline
                    // by their owning modules; ignore if forwarded via argv.
                }
                _ => {
                    // Unknown kernel cmdline words (e.g. splash, rhgb, single)
                    // or unrecognized flags must never become unit names or
                    // abort PID 1 boot.
                    ignored.push(arg);
                }
            }
        }
        (cfg, ignored)
    }
}

fn parse_positive(value: &str, option: &'static str) -> Result<u64, ConfigError> {
    let parsed: u64 = value.parse().unwrap_or(0);
    if parsed == 0 {
        return Err(ConfigError::InvalidValue {
            option,
            value: value.to_string(),
        });
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults() {
        let cfg = Config::parse(args(&[])).unwrap();
        assert_eq!(cfg, Config::default());
        assert_eq!(cfg.tick_ms, paths::DEFAULT_TICK_MS);
        assert_eq!(cfg.stop_grace_ms, paths::DEFAULT_STOP_GRACE_MS);
        assert!(cfg.exec.is_none());
        assert!(cfg.units.is_empty());
        assert!(cfg.unit_dirs.is_empty());
        assert!(cfg.enabled_dir.is_none());
        assert!(cfg.control_socket.is_none());
    }

    #[test]
    fn parses_flags() {
        let cfg = Config::parse(args(&[
            "--no-mounts",
            "--tick-ms",
            "250",
            "--stop-grace-ms",
            "1500",
        ]))
        .unwrap();
        assert!(cfg.no_mounts);
        assert_eq!(cfg.tick_ms, 250);
        assert_eq!(cfg.stop_grace_ms, 1500);
    }

    #[test]
    fn parses_help_and_version() {
        assert!(Config::parse(args(&["-h"])).unwrap().help);
        assert!(Config::parse(args(&["--help"])).unwrap().help);
        assert!(Config::parse(args(&["-V"])).unwrap().version);
        assert!(Config::parse(args(&["--version"])).unwrap().version);
    }

    #[test]
    fn parses_exec_command() {
        let cfg = Config::parse(args(&["--", "/bin/sh", "-c", "echo hi"])).unwrap();
        assert_eq!(cfg.exec, Some(args(&["/bin/sh", "-c", "echo hi"])));
    }

    #[test]
    fn parses_units_and_unit_dirs() {
        let cfg = Config::parse(args(&[
            "--unit-dir",
            "/etc/runix/units",
            "--unit-dir",
            "units",
            "sshd.service",
            "getty@ttyS0.service",
        ]))
        .unwrap();
        assert_eq!(
            cfg.unit_dirs,
            vec![PathBuf::from("/etc/runix/units"), PathBuf::from("units")]
        );
        assert_eq!(cfg.units, vec!["sshd.service", "getty@ttyS0.service"]);
        assert!(cfg.exec.is_none());
    }

    #[test]
    fn parses_enabled_dir_and_control_socket() {
        let cfg = Config::parse(args(&[
            "--enabled-dir",
            "/tmp/enabled",
            "--control-socket",
            "/tmp/runix.sock",
            "a.service",
        ]))
        .unwrap();
        assert_eq!(cfg.enabled_dir, Some(PathBuf::from("/tmp/enabled")));
        assert_eq!(cfg.control_socket, Some(PathBuf::from("/tmp/runix.sock")));
        assert_eq!(cfg.units, vec!["a.service"]);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            Config::parse(args(&["--nope"])).unwrap_err(),
            ConfigError::UnknownOption("--nope".into())
        );
        assert_eq!(
            Config::parse(args(&["--tick-ms"])).unwrap_err(),
            ConfigError::MissingValue("--tick-ms")
        );
        assert_eq!(
            Config::parse(args(&["--stop-grace-ms"])).unwrap_err(),
            ConfigError::MissingValue("--stop-grace-ms")
        );
        assert_eq!(
            Config::parse(args(&["--unit-dir"])).unwrap_err(),
            ConfigError::MissingValue("--unit-dir")
        );
        assert_eq!(
            Config::parse(args(&["--unit-dir", ""])).unwrap_err(),
            ConfigError::InvalidValue {
                option: "--unit-dir",
                value: "".into()
            }
        );
        assert_eq!(
            Config::parse(args(&["--tick-ms", "abc"])).unwrap_err(),
            ConfigError::InvalidValue {
                option: "--tick-ms",
                value: "abc".into()
            }
        );
        assert_eq!(
            Config::parse(args(&["--tick-ms", "0"])).unwrap_err(),
            ConfigError::InvalidValue {
                option: "--tick-ms",
                value: "0".into()
            }
        );
        assert_eq!(
            Config::parse(args(&["--stop-grace-ms", "0"])).unwrap_err(),
            ConfigError::InvalidValue {
                option: "--stop-grace-ms",
                value: "0".into()
            }
        );
        assert_eq!(
            Config::parse(args(&["--"])).unwrap_err(),
            ConfigError::EmptyExec
        );
    }

    #[test]
    fn rejects_combining_exec_and_units() {
        assert_eq!(
            Config::parse(args(&["sshd.service", "--", "/bin/true"])).unwrap_err(),
            ConfigError::ExecAndUnits
        );
    }

    #[test]
    fn everything_after_double_dash_belongs_to_the_command() {
        let cfg = Config::parse(args(&["--", "a", "--", "b"])).unwrap();
        assert_eq!(cfg.exec, Some(args(&["a", "--", "b"])));
    }

    #[test]
    fn pid1_ignores_bare_kernel_cmdline_args_and_unknown_flags() {
        let (cfg, ignored) = Config::parse_pid1(args(&[
            "splash",
            "rhgb",
            "single",
            "--unknown-flag",
            "runix.log_level=quiet",
            "--tick-ms",
            "250",
            "--tick-ms",
            "0",
            "--unit-dir",
            "/etc/runix/system",
        ]));
        assert!(cfg.units.is_empty());
        assert_eq!(cfg.tick_ms, 250);
        assert_eq!(cfg.unit_dirs, vec![PathBuf::from("/etc/runix/system")]);
        assert_eq!(
            ignored,
            vec!["splash", "rhgb", "single", "--unknown-flag", "--tick-ms 0"]
        );
    }

    #[test]
    fn pid1_ignores_trailing_missing_flag_value() {
        let (cfg, ignored) = Config::parse_pid1(args(&["--unit-dir"]));
        assert!(cfg.unit_dirs.is_empty());
        assert_eq!(ignored, vec!["--unit-dir"]);
    }
}
