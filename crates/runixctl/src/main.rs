//! `runixctl`: control client for the `runix` init system and service
//! supervisor.
//!
//! Talks to `runix` over a Unix domain socket using the line protocol in
//! `runix_core::protocol`. One request per connection; the server closes the
//! connection when the response is complete.

mod offline;

use offline::OfflineCmd;
use runix_core::paths;
use runix_core::protocol::{Request, Response};
use std::ffi::OsStr;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
runixctl - control client for the runix init system and service supervisor

USAGE:
    runixctl [--socket <PATH>] <COMMAND> [UNIT]

COMMANDS:
    status [--all] [UNIT]  Show all units, or detailed status for one unit
    blame              Show unit activation times, slowest first
    why [--failed] [--json] [UNIT] Explain why units started, failed, skipped, or are blocked
    watch [--json]     Stream live unit state transitions (NDJSON with --json)
    check [OPTS]       Validate enabled units, binaries, and graph offline (--json)
    graph [OPTS] [UNIT] Export dependency graph (ascii, dot, mermaid, json)
    start <UNIT>       Start a unit (loads an installed unit on demand)
    stop <UNIT>        Stop a unit (ExecStop, SIGTERM, grace, then cgroup.kill)
    restart <UNIT>     Stop then start a unit
    reload <UNIT>      Run ExecReload= for a running unit (expands $MAINPID)
    enable [--now] <UNIT> Enable a unit (symlink in enabled dir); --now also starts it
    disable <UNIT>     Disable a unit (remove the enabled symlink)
    cat <UNIT>         Print the resolved unit text (base + drop-ins)
    override <UNIT>    Copy the resolved unit into the native override directory
    poweroff            Power off the machine (PID 1) or exit the supervisor (subreaper)
    reboot              Reboot the machine (PID 1) or exit the supervisor (subreaper)
    halt                Alias for poweroff (multi-call applet)
    shutdown [OPTS]     Immediate shutdown (-h/-P/-H poweroff, -r reboot; now/+0)
    notify [OPTS] [K=V] Send sd_notify datagram to $NOTIFY_SOCKET
    -h, --help          Show this help and exit
    -V, --version       Show version and exit

NOTIFY OPTIONS:
    --ready             Send READY=1
    --reloading         Send RELOADING=1
    --stopping          Send STOPPING=1
    --status=<TEXT>     Send STATUS=<TEXT>
    --mainpid=<PID>     Send MAINPID=<PID>

OPTIONS:
    --all               Show empty dependency keys in 'status <UNIT>'
    --socket <PATH>    Control socket path (default /run/runix/control.sock)
";

/// Parsed command line for `runixctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub socket: PathBuf,
    pub request: Option<Request>,
    pub notify: Option<Vec<String>>,
    pub offline: Option<OfflineCmd>,
    pub help: bool,
    pub version: bool,
    /// Show empty dependency fields in `status <UNIT>`.
    pub all: bool,
    /// Start the unit immediately after `enable`.
    pub now: bool,
    /// Filter `why` output to failed, blocked, or skipped units.
    pub failed: bool,
    /// Emit JSON output for `why`.
    pub json: bool,
}

impl Cli {
    pub fn parse<I>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = String>,
    {
        Self::parse_with_argv0("runixctl", args)
    }

    pub fn parse_with_argv0<I>(argv0: &str, args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = String>,
    {
        let applet = Path::new(argv0)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or(argv0);
        match applet {
            "poweroff" | "reboot" | "halt" | "shutdown" => {
                return parse_power_applet(applet, args);
            }
            _ => {}
        }
        let mut socket = PathBuf::from(paths::CONTROL_SOCKET);
        let mut help = false;
        let mut version = false;
        let mut all = false;
        let mut now = false;
        let mut failed = false;
        let mut json = false;
        let mut positionals: Vec<String> = Vec::new();
        let mut it = args.into_iter().peekable();
        while let Some(arg) = it.next() {
            if positionals.is_empty() && arg.eq_ignore_ascii_case("shutdown") {
                return parse_power_applet("shutdown", it).map(|mut cli| {
                    if socket != Path::new(paths::CONTROL_SOCKET) {
                        cli.socket = socket;
                    }
                    cli
                });
            }
            if positionals.is_empty() && arg.eq_ignore_ascii_case("check") {
                return match offline::parse_check(it)? {
                    Some(cmd) => Ok(Cli {
                        socket,
                        request: None,
                        notify: None,
                        offline: Some(cmd),
                        help: false,
                        version: false,
                        all: false,
                        now: false,
                        failed: false,
                        json: false,
                    }),
                    None => Ok(Cli {
                        socket,
                        request: None,
                        notify: None,
                        offline: None,
                        help: true,
                        version: false,
                        all: false,
                        now: false,
                        failed: false,
                        json: false,
                    }),
                };
            }
            if positionals.is_empty() && arg.eq_ignore_ascii_case("graph") {
                return match offline::parse_graph(it)? {
                    Some(cmd) => Ok(Cli {
                        socket,
                        request: None,
                        notify: None,
                        offline: Some(cmd),
                        help: false,
                        version: false,
                        all: false,
                        now: false,
                        failed: false,
                        json: false,
                    }),
                    None => Ok(Cli {
                        socket,
                        request: None,
                        notify: None,
                        offline: None,
                        help: true,
                        version: false,
                        all: false,
                        now: false,
                        failed: false,
                        json: false,
                    }),
                };
            }
            if positionals.is_empty() && arg.eq_ignore_ascii_case("notify") {
                let mut pairs = Vec::new();
                for narg in it {
                    match narg.as_str() {
                        "-h" | "--help" => {
                            return Ok(Cli {
                                socket,
                                request: None,
                                notify: None,
                                offline: None,
                                help: true,
                                version: false,
                                all: false,
                                now: false,
                                failed: false,
                                json: false,
                            });
                        }
                        "--ready" => pairs.push("READY=1".to_string()),
                        "--reloading" => pairs.push("RELOADING=1".to_string()),
                        "--stopping" => pairs.push("STOPPING=1".to_string()),
                        other => {
                            if let Some(val) = other.strip_prefix("--status=") {
                                pairs.push(format!("STATUS={val}"));
                            } else if let Some(val) = other.strip_prefix("--mainpid=") {
                                pairs.push(format!("MAINPID={val}"));
                            } else if other.contains('=') && !other.starts_with('-') {
                                pairs.push(other.to_string());
                            } else {
                                return Err(format!("unknown notify argument: {other}"));
                            }
                        }
                    }
                }
                if pairs.is_empty() {
                    return Err("notify requires at least one flag or KEY=VALUE pair".to_string());
                }
                return Ok(Cli {
                    socket,
                    request: None,
                    notify: Some(pairs),
                    offline: None,
                    help: false,
                    version: false,
                    all: false,
                    now: false,
                    failed: false,
                    json: false,
                });
            }
            match arg.as_str() {
                "-h" | "--help" => help = true,
                "-V" | "--version" => version = true,
                "--all" => all = true,
                "--now" => now = true,
                "--failed" => failed = true,
                "--json" => json = true,
                "--socket" => {
                    let value = it.next().ok_or("--socket requires a path")?;
                    if value.is_empty() {
                        return Err("--socket requires a non-empty path".to_string());
                    }
                    socket = PathBuf::from(value);
                }
                other if other.starts_with('-') => {
                    return Err(format!("unknown option: {other}"));
                }
                other => positionals.push(other.to_string()),
            }
        }
        if help || version {
            return Ok(Cli {
                socket,
                request: None,
                notify: None,
                offline: None,
                help,
                version,
                all,
                now,
                failed: false,
                json: false,
            });
        }
        if positionals.is_empty() {
            return Err("missing command".to_string());
        }
        let command = positionals.remove(0).to_ascii_uppercase();
        if all && command != "STATUS" {
            return Err("--all is only valid with status".to_string());
        }
        if now && command != "ENABLE" {
            return Err("--now is only valid with enable".to_string());
        }
        if failed && command != "WHY" {
            return Err("--failed is only valid with why".to_string());
        }
        if json && command != "WHY" && command != "WATCH" {
            return Err("--json is only valid with why, watch, or check".to_string());
        }
        let request = match command.as_str() {
            "STATUS" => match positionals.len() {
                0 => Request::Status,
                1 => Request::StatusUnit(positionals[0].clone()),
                _ => return Err("STATUS accepts at most one unit name".to_string()),
            },
            "BLAME" => {
                if !positionals.is_empty() {
                    return Err("BLAME takes no arguments".to_string());
                }
                Request::Blame
            }
            "WHY" => match positionals.len() {
                0 => Request::Why(None),
                1 => Request::Why(Some(positionals[0].clone())),
                _ => return Err("WHY accepts at most one unit name".to_string()),
            },
            "WATCH" => {
                if !positionals.is_empty() {
                    return Err("WATCH takes no arguments".to_string());
                }
                Request::Watch
            }
            "POWEROFF" | "REBOOT" | "HALT" => {
                if !positionals.is_empty() {
                    return Err(format!("{command} takes no arguments"));
                }
                let wire = if command == "HALT" {
                    "POWEROFF"
                } else {
                    command.as_str()
                };
                Request::parse(wire)?
            }
            "START" | "STOP" | "RESTART" | "RELOAD" | "ENABLE" | "DISABLE" | "CAT" | "OVERRIDE" => {
                if positionals.len() != 1 {
                    return Err(format!("{command} requires exactly one unit name"));
                }
                Request::parse(&format!("{command} {}", positionals[0]))?
            }
            other => return Err(format!("unknown command: {other}")),
        };
        Ok(Cli {
            socket,
            request: Some(request),
            notify: None,
            offline: None,
            help: false,
            version: false,
            all,
            now,
            failed,
            json,
        })
    }
}

/// Send an `sd_notify` datagram to `socket_addr` (filesystem path or
/// `@abstract` Unix socket name).
pub fn send_notify(socket_addr: &str, pairs: &[String]) -> Result<(), String> {
    use std::os::unix::net::UnixDatagram;
    if socket_addr.is_empty() {
        return Err("NOTIFY_SOCKET is empty".to_string());
    }
    let payload = format!("{}\n", pairs.join("\n"));
    let sock =
        UnixDatagram::unbound().map_err(|e| format!("cannot create datagram socket: {e}"))?;
    if let Some(abstract_name) = socket_addr.strip_prefix('@') {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::SocketAddr;
        let addr = SocketAddr::from_abstract_name(abstract_name.as_bytes())
            .map_err(|e| format!("invalid abstract NOTIFY_SOCKET {socket_addr}: {e}"))?;
        sock.send_to_addr(payload.as_bytes(), &addr)
            .map_err(|e| format!("send to {socket_addr} failed: {e}"))?;
        return Ok(());
    }
    sock.send_to(payload.as_bytes(), socket_addr)
        .map_err(|e| format!("send to {socket_addr} failed: {e}"))?;
    Ok(())
}

/// Send one request to `runix` and parse the response.
pub fn send_request(socket: &Path, request: &Request) -> Result<Response, String> {
    let mut stream = UnixStream::connect(socket)
        .map_err(|err| format!("cannot connect to {}: {err}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let wire = format!("{}\n", request.to_wire());
    stream
        .write_all(wire.as_bytes())
        .map_err(|err| format!("write to {} failed: {err}", socket.display()))?;
    stream
        .flush()
        .map_err(|err| format!("flush failed: {err}"))?;

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|err| format!("read from {} failed: {err}", socket.display()))?;
    Response::parse(&response)
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn state_color(state: &str) -> &'static str {
    match state {
        "running" => "\x1b[92m",
        "starting" | "stopping" => "\x1b[93m",
        "stopped" => "\x1b[2m",
        "failed" => "\x1b[91m",
        _ => "",
    }
}

fn style_header_with_color(line: &str, color_code: &str) -> String {
    let mut parts = line.splitn(2, ' ');
    let glyph = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    let mut rest_parts = rest.splitn(2, ' ');
    let unit = rest_parts.next().unwrap_or("");
    let tail = rest_parts
        .next()
        .map(|t| format!(" {t}"))
        .unwrap_or_default();
    format!("{color_code}{glyph}\x1b[0m \x1b[1m{unit}\x1b[0m{tail}")
}

/// Render a detailed `STATUS <unit>` response from the structured
/// `RUNIX-STATUS/1` payload (I-096, D-070).
///
/// Falls back to plain passthrough if the server sends unstructured lines.
/// When `color` is false (stdout is not a TTY), no ANSI escapes are produced
/// and any pre-existing ANSI in server lines is stripped. Empty dependency
/// fields are hidden unless `all` is true.
pub fn render_status_unit(lines: &[String], all: bool, color: bool) -> Vec<String> {
    let Some(report) = runix_core::protocol::UnitStatusReport::decode(lines) else {
        return lines
            .iter()
            .map(|line| {
                if color {
                    line.clone()
                } else {
                    strip_ansi(line)
                }
            })
            .collect();
    };
    let mut out: Vec<String> = Vec::new();
    let color_code = state_color(&report.state);
    if !report.header.is_empty() {
        out.push(if color {
            style_header_with_color(
                &report.header,
                if color_code.is_empty() {
                    "\x1b[0m"
                } else {
                    color_code
                },
            )
        } else {
            strip_ansi(&report.header)
        });
    }
    if !report.state_summary.is_empty() {
        out.push(if color {
            report.state_summary
        } else {
            strip_ansi(&report.state_summary)
        });
    }
    if !report.unit_line.is_empty() {
        out.push(if color {
            report.unit_line
        } else {
            strip_ansi(&report.unit_line)
        });
    }
    if !report.process.is_empty() {
        out.push(String::new());
        out.push(if color {
            "\x1b[1m  Process\x1b[0m".to_string()
        } else {
            "  Process".to_string()
        });
        for item in report.process {
            let line = format!("    {item}");
            out.push(if color { line } else { strip_ansi(&line) });
        }
    }
    let visible_deps: Vec<(String, String)> = if all {
        report.deps
    } else {
        report
            .deps
            .into_iter()
            .filter(|(_, value)| value != "-")
            .collect()
    };
    if !visible_deps.is_empty() {
        out.push(String::new());
        out.push(if color {
            "\x1b[1m  Dependencies\x1b[0m".to_string()
        } else {
            "  Dependencies".to_string()
        });
        for (label, value) in visible_deps {
            let line = format!("    {label}: {value}");
            out.push(if color { line } else { strip_ansi(&line) });
        }
    }
    if !report.recent.is_empty() {
        out.push(String::new());
        out.push(if color {
            "\x1b[1m  Recent Output\x1b[0m".to_string()
        } else {
            "  Recent Output".to_string()
        });
        for item in report.recent {
            if color {
                out.push(format!("    \x1b[2m│\x1b[0m {item}"));
            } else {
                out.push(format!("    │ {}", strip_ansi(&item)));
            }
        }
    }
    out
}

fn state_glyph(state: &str) -> &'static str {
    match state {
        "running" | "starting" => "●",
        "stopping" => "◐",
        "stopped" => "○",
        "failed" => "✗",
        _ => " ",
    }
}

fn format_overview_summary(summary_line: &str) -> String {
    let body = summary_line
        .strip_prefix("Summary: ")
        .unwrap_or(summary_line);
    let mut parts = body.split(" · ");
    let first = parts.next().unwrap_or("");
    let meta: Vec<&str> = parts.collect();

    let count_segment = if let (Some(open), Some(close)) = (first.find('('), first.rfind(')'))
        && close > open
    {
        let inner = &first[open + 1..close];
        let styled: Vec<String> = inner
            .split(", ")
            .map(|item| {
                let state = item.split_whitespace().nth(1).unwrap_or("");
                let color = state_color(state);
                if color.is_empty() {
                    item.to_string()
                } else {
                    format!("{color}{item}\x1b[0m")
                }
            })
            .collect();
        styled.join(" \x1b[2m·\x1b[0m ")
    } else {
        first.to_string()
    };

    if meta.is_empty() {
        count_segment
    } else {
        let meta_text: Vec<String> = meta
            .into_iter()
            .map(|m| {
                if let Some((label, value)) = m.split_once(' ') {
                    format!("\x1b[2m{label}\x1b[0m {value}")
                } else {
                    m.to_string()
                }
            })
            .collect();
        format!("{count_segment}   {}", meta_text.join("   "))
    }
}

fn is_section_header(line: &str) -> bool {
    line == "SYSTEM" || line == "USER" || (line.starts_with("USER (") && line.ends_with(')'))
}

fn style_overview_row(
    line: &str,
    state_start: usize,
    col_ends: [usize; 3],
    desc_start: usize,
) -> String {
    let [pid_end, up_end, mem_end] = col_ends;
    let slice = |start: usize, end: usize| -> &str {
        if start >= line.len() {
            ""
        } else {
            &line[start..end.min(line.len())]
        }
    };
    let unit_col = slice(0, state_start);
    let pid_region = slice(state_start, pid_end);
    let pid_trimmed = pid_region.trim_end();
    let pid_split = pid_trimmed.rfind(' ').map(|i| i + 1).unwrap_or(0);
    let state_col = &pid_region[..pid_split];
    let pid_col = &pid_region[pid_split..];
    let up_col = slice(pid_end, up_end);
    let mem_col = slice(up_end, mem_end);
    let sep_before_desc = slice(mem_end, desc_start);
    let desc_col = slice(desc_start, line.len());

    let state = state_col.trim();
    let color = state_color(state);
    let glyph = state_glyph(state);
    let glyph_prefix = if color.is_empty() {
        format!("{glyph} ")
    } else {
        format!("{color}{glyph}\x1b[0m ")
    };
    let styled_state = if color.is_empty() {
        state_col.to_string()
    } else {
        format!("{color}{state_col}\x1b[0m")
    };
    let dim_dash = |s: &str| {
        if s.trim() == "-" {
            format!("\x1b[2m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };
    let styled_desc = if desc_col.is_empty() {
        String::new()
    } else if state == "failed" {
        format!("\x1b[91m{desc_col}\x1b[0m")
    } else {
        format!("\x1b[2m{desc_col}\x1b[0m")
    };

    format!(
        "{glyph_prefix}{unit_col}{styled_state}{}{}{}{sep_before_desc}{styled_desc}",
        dim_dash(pid_col),
        dim_dash(up_col),
        dim_dash(mem_col),
    )
}

/// Render a `STATUS` overview response.
///
/// When `color` is false (piped or `NO_COLOR`), keeps unit names at column 0
/// with plain text and no ANSI escapes. On interactive TTYs, moves the summary
/// to the top (without a `runix running` banner), adds semantic state glyphs
/// and colors, and bolds column/section headers.
pub fn render_status_overview(lines: &[String], color: bool) -> Vec<String> {
    if !color {
        return lines.iter().map(|line| strip_ansi(line)).collect();
    }
    let Some(header) = lines.first() else {
        return Vec::new();
    };
    let (Some(state_start), Some(pid_idx), Some(up_idx), Some(mem_idx), Some(desc_start)) = (
        header.find("STATE"),
        header.find("PID"),
        header.find("UPTIME"),
        header.find("MEM"),
        header.find("DESCRIPTION"),
    ) else {
        return lines.to_vec();
    };
    let col_ends = [
        pid_idx + "PID".len(),
        up_idx + "UPTIME".len(),
        mem_idx + "MEM".len(),
    ];
    let rule = "─".repeat(header.len().clamp(40, 78));
    let mut out = Vec::new();
    if let Some(summary) = lines.iter().find(|l| l.starts_with("Summary: ")) {
        out.push(format_overview_summary(summary));
        out.push(String::new());
    }
    out.push(format!("\x1b[1m  {header}\x1b[0m"));
    out.push(format!("\x1b[2m  {rule}\x1b[0m"));
    for line in &lines[1..] {
        if line.starts_with("Summary: ") || line.starts_with("Failed: ") {
            continue;
        }
        if line.is_empty() {
            out.push(format!("\x1b[2m  {rule}\x1b[0m"));
        } else if is_section_header(line) {
            out.push(format!("\x1b[1m{line}\x1b[0m"));
        } else {
            out.push(style_overview_row(line, state_start, col_ends, desc_start));
        }
    }
    out
}

fn blame_duration_color(text: &str) -> &'static str {
    if text.contains('m') && !text.ends_with("ms") {
        return "\x1b[91m";
    }
    if let Some(secs) = text.strip_suffix('s') {
        if let Some(ms_str) = secs.strip_suffix('m') {
            if let Ok(ms) = ms_str.parse::<f64>() {
                if ms >= 250.0 {
                    return "\x1b[93m";
                } else if ms < 20.0 {
                    return "\x1b[2m";
                }
            }
            return "";
        }
        if secs.parse::<f64>().is_ok_and(|s| s >= 1.0) {
            return "\x1b[91m";
        }
    }
    ""
}

/// Render a `BLAME` response.
///
/// Piped / `NO_COLOR` output stays plain and right-aligned. On interactive
/// TTYs, bolds the header, draws a thin rule underneath, and colorizes slow
/// activation durations (red >= 1s, yellow >= 250ms, dim < 20ms).
pub fn render_blame(lines: &[String], color: bool) -> Vec<String> {
    if !color {
        return lines.iter().map(|line| strip_ansi(line)).collect();
    }
    let Some(header) = lines.first() else {
        return Vec::new();
    };
    let Some(unit_start) = header.find("UNIT") else {
        return lines.to_vec();
    };
    let max_w = lines
        .iter()
        .map(|l| l.len())
        .max()
        .unwrap_or(header.len())
        .clamp(24, 78);
    let rule = "─".repeat(max_w);
    let mut out = Vec::with_capacity(lines.len() + 1);
    out.push(format!("\x1b[1m{header}\x1b[0m"));
    out.push(format!("\x1b[2m{rule}\x1b[0m"));
    for line in &lines[1..] {
        let split = unit_start.min(line.len());
        let time_col = &line[..split];
        let unit_col = &line[split..];
        let c = blame_duration_color(time_col.trim());
        if c.is_empty() {
            out.push(line.clone());
        } else {
            out.push(format!("{c}{time_col}\x1b[0m{unit_col}"));
        }
    }
    out
}

fn should_use_color(is_tty: bool, no_color: Option<&OsStr>) -> bool {
    is_tty && no_color.is_none_or(|v| v.is_empty())
}

fn parse_power_applet<I>(applet: &str, args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = String>,
{
    let mut socket = PathBuf::from(paths::CONTROL_SOCKET);
    let mut request = match applet {
        "reboot" => Request::Reboot,
        _ => Request::PowerOff,
    };
    let mut help = false;
    let mut version = false;
    let mut time_seen = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--socket" => {
                let value = it.next().ok_or("--socket requires a path")?;
                if value.is_empty() {
                    return Err("--socket requires a non-empty path".to_string());
                }
                socket = PathBuf::from(value);
            }
            "--help" => help = true,
            "-V" | "--version" => version = true,
            "--no-wall" | "-f" | "--force" | "-n" => {}
            "-r" | "--reboot" if applet == "shutdown" => request = Request::Reboot,
            "-h" | "-P" | "--poweroff" | "-H" | "--halt" if applet == "shutdown" => {
                request = Request::PowerOff;
            }
            "-h" => help = true,
            "-c" if applet == "shutdown" => {
                return Err("cancelling a scheduled shutdown is not supported".to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option for {applet}: {other}"));
            }
            other if applet == "shutdown" => {
                if !time_seen {
                    time_seen = true;
                    if other != "now" && other != "+0" {
                        return Err(format!(
                            "delayed shutdown '{other}' is not supported; use 'now' or '+0'"
                        ));
                    }
                }
                // Trailing arguments after the time spec are wall messages; ignored.
            }
            other => {
                return Err(format!("{applet} takes no arguments (got '{other}')"));
            }
        }
    }
    Ok(Cli {
        socket,
        request: if help || version { None } else { Some(request) },
        notify: None,
        offline: None,
        help,
        version,
        all: false,
        now: false,
        failed: false,
        json: false,
    })
}

fn render_why(
    lines: &[String],
    single: bool,
    failed_only: bool,
    json: bool,
    color: bool,
) -> Vec<String> {
    let rows: Vec<(&str, &str, &str)> = lines
        .iter()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            Some((parts.next()?, parts.next()?, parts.next().unwrap_or("")))
        })
        .filter(|(_, state, reason)| {
            if !failed_only {
                return true;
            }
            *state == "failed" || reason.starts_with("blocked") || reason.starts_with("skipped")
        })
        .collect();

    if json {
        let mut out = String::from("[");
        for (i, (unit, state, reason)) in rows.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"unit\":");
            offline::push_json_string(&mut out, unit);
            out.push_str(",\"state\":");
            offline::push_json_string(&mut out, state);
            out.push_str(",\"reason\":");
            offline::push_json_string(&mut out, reason);
            out.push('}');
        }
        out.push(']');
        return vec![out];
    }

    if single {
        let Some((unit, state, reason)) = rows.first() else {
            return Vec::new();
        };
        if color {
            let sc = match *state {
                "running" => "\x1b[92m",
                "failed" => "\x1b[91m",
                "starting" | "stopping" => "\x1b[33m",
                _ => "\x1b[2m",
            };
            return vec![
                format!("\x1b[1m{unit}\x1b[0m — {sc}{state}\x1b[0m"),
                format!("  reason: {reason}"),
            ];
        }
        return vec![format!("{unit} — {state}"), format!("  reason: {reason}")];
    }

    if rows.is_empty() {
        return vec![if failed_only {
            "no failed, blocked, or skipped units".to_string()
        } else {
            "no units loaded".to_string()
        }];
    }
    let unit_w = rows
        .iter()
        .map(|(u, _, _)| u.len())
        .max()
        .unwrap_or(4)
        .max(4);
    let state_w = rows
        .iter()
        .map(|(_, s, _)| s.len())
        .max()
        .unwrap_or(5)
        .max(5);
    let mut out = vec![if color {
        format!(
            "\x1b[1m{:<unit_w$}  {:<state_w$}  REASON\x1b[0m",
            "UNIT", "STATE"
        )
    } else {
        format!("{:<unit_w$}  {:<state_w$}  REASON", "UNIT", "STATE")
    }];
    for (unit, state, reason) in rows {
        out.push(format!("{unit:<unit_w$}  {state:<state_w$}  {reason}"));
    }
    out
}

fn run_watch(socket: &Path, json: bool) -> ExitCode {
    use std::io::{BufRead, BufReader};
    let mut stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("runixctl: cannot connect to {}: {err}", socket.display());
            return ExitCode::from(1);
        }
    };
    if let Err(err) = stream.write_all(b"WATCH\n") {
        eprintln!("runixctl: write failed: {err}");
        return ExitCode::from(1);
    }
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    match reader.read_line(&mut first) {
        Ok(0) => {
            eprintln!("runixctl: server closed connection");
            return ExitCode::from(1);
        }
        Ok(_) => {
            let trimmed = first.trim_end_matches(['\r', '\n']);
            if let Some(msg) = trimmed.strip_prefix("ERR ") {
                eprintln!("runixctl: {msg}");
                return ExitCode::from(1);
            }
            if trimmed != "OK" {
                eprintln!("runixctl: unexpected response: {trimmed}");
                return ExitCode::from(1);
            }
        }
        Err(err) => {
            eprintln!("runixctl: read failed: {err}");
            return ExitCode::from(1);
        }
    }
    let mut out = std::io::stdout().lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return ExitCode::SUCCESS,
            Ok(_) => {
                let text = line.trim_end_matches(['\r', '\n']);
                if text.is_empty() {
                    continue;
                }
                let formatted = if json {
                    text.to_string()
                } else {
                    format_watch_line(text)
                };
                if let Err(err) = writeln!(out, "{formatted}").and_then(|()| out.flush()) {
                    if err.kind() == std::io::ErrorKind::BrokenPipe {
                        return ExitCode::SUCCESS;
                    }
                    eprintln!("runixctl: write error: {err}");
                    return ExitCode::from(1);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                eprintln!("runixctl: read failed: {err}");
                return ExitCode::from(1);
            }
        }
    }
}

fn format_watch_line(ndjson: &str) -> String {
    let field = |key: &str| -> Option<String> {
        let needle = format!("\"{key}\":\"");
        let start = ndjson.find(&needle)? + needle.len();
        let rest = &ndjson[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => break,
                }
            } else if ch == '"' {
                return Some(out);
            } else {
                out.push(ch);
            }
        }
        None
    };
    if field("event").as_deref() == Some("dropped") {
        return ndjson.to_string();
    }
    match (field("unit"), field("from"), field("to")) {
        (Some(unit), Some(from), Some(to)) => match field("reason") {
            Some(reason) => format!("{unit}: {from} -> {to} ({reason})"),
            None => format!("{unit}: {from} -> {to}"),
        },
        _ => ndjson.to_string(),
    }
}

fn write_lines(lines: &[String]) -> ExitCode {
    let mut out = std::io::stdout().lock();
    for line in lines {
        if let Err(err) = writeln!(out, "{line}") {
            if err.kind() == std::io::ErrorKind::BrokenPipe {
                return ExitCode::SUCCESS;
            }
            eprintln!("runixctl: write error: {err}");
            return ExitCode::from(1);
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut raw_args = std::env::args();
    let argv0 = raw_args.next().unwrap_or_else(|| "runixctl".to_string());
    let applet = Path::new(&argv0)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("runixctl")
        .to_string();
    let args: Vec<String> = raw_args.collect();
    let cli = match Cli::parse_with_argv0(&argv0, args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("{applet}: {err}");
            if applet == "runixctl" {
                eprint!("{USAGE}");
            }
            return ExitCode::from(2);
        }
    };
    if cli.help {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if cli.version {
        println!("runixctl {}", runix_core::VERSION);
        return ExitCode::SUCCESS;
    }
    if let Some(cmd) = &cli.offline {
        return match cmd {
            OfflineCmd::Check {
                root,
                unit_dirs,
                enabled_dir,
                json,
            } => {
                let (lines, ok) =
                    offline::run_check(root.as_deref(), unit_dirs, enabled_dir, *json);
                let write_code = write_lines(&lines);
                if write_code != ExitCode::SUCCESS {
                    return write_code;
                }
                if ok {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            }
            OfflineCmd::Graph {
                unit_dirs,
                enabled_dir,
                format,
                root,
            } => match offline::run_graph(unit_dirs, enabled_dir, *format, root.as_deref()) {
                Ok(lines) => write_lines(&lines),
                Err(err) => {
                    eprintln!("runixctl: {err}");
                    ExitCode::from(1)
                }
            },
        };
    }
    if let Some(pairs) = &cli.notify {
        let addr = match std::env::var("NOTIFY_SOCKET") {
            Ok(v) if !v.is_empty() => v,
            _ => {
                eprintln!("runixctl: NOTIFY_SOCKET is not set");
                return ExitCode::from(1);
            }
        };
        return match send_notify(&addr, pairs) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("runixctl: {err}");
                ExitCode::from(1)
            }
        };
    }
    let Some(request) = &cli.request else {
        eprintln!("runixctl: missing command");
        return ExitCode::from(2);
    };
    if matches!(request, Request::Watch) {
        return run_watch(&cli.socket, cli.json);
    }
    match send_request(&cli.socket, request) {
        Ok(Response::Ok(lines)) => {
            let color = should_use_color(
                std::io::stdout().is_terminal(),
                std::env::var_os("NO_COLOR").as_deref(),
            );
            let lines = match request {
                Request::Status => render_status_overview(&lines, color),
                Request::StatusUnit(_) => render_status_unit(&lines, cli.all, color),
                Request::Blame => render_blame(&lines, color),
                Request::Why(unit) => {
                    render_why(&lines, unit.is_some(), cli.failed, cli.json, color)
                }
                _ if color => lines,
                _ => lines.into_iter().map(|line| strip_ansi(&line)).collect(),
            };
            let write_code = write_lines(&lines);
            if write_code != ExitCode::SUCCESS {
                return write_code;
            }
            if cli.now
                && let Request::Enable(unit) = request
            {
                let start_req = Request::Start(unit.clone());
                return match send_request(&cli.socket, &start_req) {
                    Ok(Response::Ok(start_lines)) => {
                        let out_lines: Vec<String> = if color {
                            start_lines
                        } else {
                            start_lines.into_iter().map(|l| strip_ansi(&l)).collect()
                        };
                        write_lines(&out_lines)
                    }
                    Ok(Response::Err(message)) => {
                        eprintln!("runixctl: {message}");
                        ExitCode::from(1)
                    }
                    Err(err) => {
                        eprintln!("runixctl: {err}");
                        ExitCode::from(1)
                    }
                };
            }
            ExitCode::SUCCESS
        }
        Ok(Response::Err(message)) => {
            eprintln!("runixctl: {message}");
            ExitCode::from(1)
        }
        Err(err) => {
            eprintln!("runixctl: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_commands() {
        let cli = Cli::parse(args(&["status"])).unwrap();
        assert_eq!(cli.socket, PathBuf::from(paths::CONTROL_SOCKET));
        assert_eq!(cli.request, Some(Request::Status));

        let cli = Cli::parse(args(&["status", "keyd"])).unwrap();
        assert_eq!(cli.request, Some(Request::StatusUnit("keyd".into())));

        let cli = Cli::parse(args(&["start", "sshd.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Start("sshd.service".into())));

        let cli = Cli::parse(args(&["stop", "getty@ttyS0.service"])).unwrap();
        assert_eq!(
            cli.request,
            Some(Request::Stop("getty@ttyS0.service".into()))
        );

        let cli = Cli::parse(args(&["restart", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Restart("demo.service".into())));

        let cli = Cli::parse(args(&["reload", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Reload("demo.service".into())));

        let cli = Cli::parse(args(&["enable", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Enable("demo.service".into())));
        assert!(!cli.now);

        let cli = Cli::parse(args(&["enable", "--now", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Enable("demo.service".into())));
        assert!(cli.now);

        let cli = Cli::parse(args(&["enable", "demo.service", "--now"])).unwrap();
        assert_eq!(cli.request, Some(Request::Enable("demo.service".into())));
        assert!(cli.now);

        assert!(Cli::parse(args(&["start", "--now", "demo.service"])).is_err());

        let cli = Cli::parse(args(&["disable", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Disable("demo.service".into())));

        let cli = Cli::parse(args(&["cat", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Cat("demo.service".into())));

        let cli = Cli::parse(args(&["override", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Override("demo.service".into())));

        let cli = Cli::parse(args(&["poweroff"])).unwrap();
        assert_eq!(cli.request, Some(Request::PowerOff));

        let cli = Cli::parse(args(&["reboot"])).unwrap();
        assert_eq!(cli.request, Some(Request::Reboot));
    }

    #[test]
    fn parses_socket_and_help() {
        let cli = Cli::parse(args(&["--socket", "/tmp/k.sock", "status"])).unwrap();
        assert_eq!(cli.socket, PathBuf::from("/tmp/k.sock"));
        assert_eq!(cli.request, Some(Request::Status));

        assert!(Cli::parse(args(&["--help"])).unwrap().help);
        assert!(Cli::parse(args(&["-h"])).unwrap().help);
        assert!(Cli::parse(args(&["--version"])).unwrap().version);
        assert!(Cli::parse(args(&["-V"])).unwrap().version);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(Cli::parse(args(&[])).unwrap_err(), "missing command");
        assert_eq!(
            Cli::parse(args(&["--socket"])).unwrap_err(),
            "--socket requires a path"
        );
        assert_eq!(
            Cli::parse(args(&["--nope"])).unwrap_err(),
            "unknown option: --nope"
        );
        assert_eq!(
            Cli::parse(args(&["frob"])).unwrap_err(),
            "unknown command: FROB"
        );
        assert_eq!(
            Cli::parse(args(&["start"])).unwrap_err(),
            "START requires exactly one unit name"
        );
        assert_eq!(
            Cli::parse(args(&["status", "extra", "more"])).unwrap_err(),
            "STATUS accepts at most one unit name"
        );
        assert_eq!(
            Cli::parse(args(&["poweroff", "extra"])).unwrap_err(),
            "POWEROFF takes no arguments"
        );
    }

    #[test]
    fn send_request_roundtrip_with_fake_server() {
        let path = std::env::temp_dir().join(format!(
            "runixctl-fake-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let listener = UnixListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
            assert_eq!(line.trim_end(), "STATUS");
            let mut stream = stream;
            stream
                .write_all(b"OK\ndemo.service state=running pid=42\n")
                .unwrap();
            stream.flush().unwrap();
        });
        let response = send_request(&path, &Request::Status).unwrap();
        assert_eq!(
            response,
            Response::Ok(vec!["demo.service state=running pid=42".to_string()])
        );
        handle.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parses_all_flag_for_status() {
        let cli = Cli::parse(args(&["status", "--all", "keyd"])).unwrap();
        assert_eq!(cli.request, Some(Request::StatusUnit("keyd".into())));
        assert!(cli.all);
        assert_eq!(
            Cli::parse(args(&["start", "--all", "keyd"])).unwrap_err(),
            "--all is only valid with status"
        );
    }

    #[test]
    fn renders_status_unit_for_tty_and_plain() {
        let lines = runix_core::protocol::UnitStatusReport {
            header: "● sshd.service — OpenSSH Daemon".to_string(),
            state: "running".to_string(),
            state_summary: "running (PID 336) · up 12m 34s".to_string(),
            unit_line: "Unit: /usr/lib/systemd/system/sshd.service (enabled)".to_string(),
            process: vec![
                "Type: notify · User: root:root".to_string(),
                "Memory: 1.5 MiB · Processes: 2 active".to_string(),
            ],
            deps: vec![
                ("Requires".to_string(), "-".to_string()),
                ("Wants".to_string(), "sshdgenkeys.service".to_string()),
                ("After".to_string(), "-".to_string()),
                ("Before".to_string(), "-".to_string()),
            ],
            recent: vec!["first line".to_string(), "second line".to_string()],
        }
        .encode();
        let plain = render_status_unit(&lines, false, false);
        assert_eq!(plain[0], "● sshd.service — OpenSSH Daemon");
        assert!(plain.contains(&"    Wants: sshdgenkeys.service".to_string()));
        assert!(!plain.contains(&"    Requires: -".to_string()));
        assert!(plain.contains(&"    │ first line".to_string()));
        assert!(plain.iter().all(|line| !line.contains('\x1b')));

        let with_all = render_status_unit(&lines, true, false);
        assert!(with_all.contains(&"    Requires: -".to_string()));
        assert!(with_all.contains(&"    Before: -".to_string()));

        let colored = render_status_unit(&lines, false, true);
        assert!(
            colored[0].starts_with("\x1b[92m●\x1b[0m \x1b[1msshd.service\x1b[0m"),
            "{:?}",
            colored[0]
        );
        assert!(
            colored
                .iter()
                .any(|line| line == "    \x1b[2m│\x1b[0m first line"),
            "{colored:?}"
        );
        let stripped: Vec<String> = colored.iter().map(|line| strip_ansi(line)).collect();
        assert_eq!(stripped, plain);
    }

    #[test]
    fn status_glyphs_use_semantic_colors() {
        let base = |glyph: &str, state_name: &str, summary: &str| {
            runix_core::protocol::UnitStatusReport {
                header: format!("{glyph} test.service — Test"),
                state: state_name.to_string(),
                state_summary: summary.to_string(),
                ..Default::default()
            }
            .encode()
        };
        for (glyph, state_name, summary, expected) in [
            ("●", "running", "running (PID 1) · up 1s", "\x1b[92m●"),
            ("●", "starting", "starting (PID 1) · up 1s", "\x1b[93m●"),
            ("◐", "stopping", "stopping · up 1s", "\x1b[93m◐"),
            ("○", "stopped", "stopped", "\x1b[2m○"),
            (
                "✗",
                "failed",
                "failed (exit code 255) · 42s ago",
                "\x1b[91m✗",
            ),
        ] {
            let rendered = render_status_unit(&base(glyph, state_name, summary), false, true);
            assert!(rendered[0].starts_with(expected), "{rendered:?}");
        }
    }

    #[test]
    fn respects_no_color_and_tty() {
        assert!(should_use_color(true, None));
        assert!(should_use_color(true, Some(OsStr::new(""))));
        assert!(!should_use_color(true, Some(OsStr::new("1"))));
        assert!(!should_use_color(false, None));
        assert!(!should_use_color(false, Some(OsStr::new(""))));
    }

    #[test]
    fn strips_ansi_sequences() {
        assert_eq!(strip_ansi("\x1b[92m●\x1b[0m sshd"), "● sshd");
        assert_eq!(strip_ansi("plain text"), "plain text");
        assert_eq!(strip_ansi("\x1b]3008;start=x\x1b\\hi"), "hi");
    }

    #[test]
    fn send_request_connection_error() {
        let err = send_request(
            Path::new("/nonexistent/runix/control.sock"),
            &Request::Status,
        )
        .unwrap_err();
        assert!(err.contains("cannot connect to"), "{err}");
    }

    #[test]
    fn parses_notify_and_sends_datagram() {
        let cli = Cli::parse(args(&[
            "notify",
            "--ready",
            "--status=up and running",
            "--mainpid=42",
            "CUSTOM=yes",
        ]))
        .unwrap();
        assert_eq!(
            cli.notify,
            Some(vec![
                "READY=1".to_string(),
                "STATUS=up and running".to_string(),
                "MAINPID=42".to_string(),
                "CUSTOM=yes".to_string(),
            ])
        );
        assert!(Cli::parse(args(&["notify"])).is_err());

        let path = std::env::temp_dir().join(format!(
            "runixctl-notify-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let server = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        send_notify(path.to_str().unwrap(), cli.notify.as_ref().unwrap()).unwrap();
        let mut buf = [0u8; 256];
        let n = server.recv(&mut buf).unwrap();
        let msg = String::from_utf8_lossy(&buf[..n]);
        assert_eq!(
            msg,
            "READY=1\nSTATUS=up and running\nMAINPID=42\nCUSTOM=yes\n"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn renders_status_overview_tty_and_plain() {
        let lines = vec![
            "UNIT             STATE       PID  UPTIME  MEM       DESCRIPTION".to_string(),
            "SYSTEM".to_string(),
            "elogind.service  running   12345  8m 04s  2.7 MiB   User login management".to_string(),
            "docker.service   failed        -       -        -   exit 1 (2m ago)".to_string(),
            String::new(),
            "USER (arch)".to_string(),
            "niri.service     running     412  8m 01s  42.3 MiB  Niri compositor".to_string(),
            "Summary: 3 units (2 running, 1 failed) · up 8m 05s · mem 820 KiB".to_string(),
            "Failed: docker.service: exited with code 1".to_string(),
        ];
        let plain = render_status_overview(&lines, false);
        assert_eq!(plain, lines);
        assert!(plain.iter().all(|l| !l.contains('\x1b')));
        assert!(plain[2].starts_with("elogind.service"));

        let tty = render_status_overview(&lines, true);
        let stripped: Vec<String> = tty.iter().map(|l| strip_ansi(l)).collect();
        // Summary moves to top without any "runix running" status banner.
        assert_eq!(
            stripped[0],
            "2 running · 1 failed   up 8m 05s   mem 820 KiB"
        );
        assert!(!stripped[0].contains("runix"));
        assert!(stripped[1].is_empty());
        assert!(stripped[2].starts_with("  UNIT"));
        assert!(stripped[3].starts_with("  ──"));
        assert_eq!(stripped[4], "SYSTEM");
        assert!(stripped[5].starts_with("● elogind.service"));
        assert!(stripped[6].starts_with("✗ docker.service"));
        assert!(stripped[6].contains("exit 1 (2m ago)"));
        assert!(stripped[7].starts_with("  ──"));
        assert_eq!(stripped[8], "USER (arch)");
        assert!(stripped[9].starts_with("● niri.service"));
        assert!(tty[5].contains("\x1b[92mrunning"));
        assert!(!tty[5].contains("\x1b[92mrunning   12345"));
        assert!(tty[6].contains("\x1b[91mfailed"));
        assert!(!stripped.iter().any(|l| l.starts_with("Summary: ")));
        assert!(!stripped.iter().any(|l| l.starts_with("Failed: ")));
        // Exact column preservation after stripping ANSI.
        assert_eq!(stripped[5], format!("● {}", lines[2]));
        assert_eq!(stripped[6], format!("✗ {}", lines[3]));
    }

    #[test]
    fn parses_and_renders_why_plain_failed_and_json() {
        let cli = Cli::parse(args(&["why", "--failed", "--json"])).unwrap();
        assert_eq!(cli.request, Some(Request::Why(None)));
        assert!(cli.failed && cli.json);
        assert!(Cli::parse(args(&["status", "--failed"])).is_err());

        let raw = vec![
            "sshd.service\trunning\trunning".to_string(),
            "seatd.service\tfailed\texited with code 1".to_string(),
            "greetd.service\tstopped\tblocked by failed required unit seatd.service (exited with code 1)".to_string(),
        ];
        let failed = render_why(&raw, false, true, false, false);
        assert_eq!(failed.len(), 3, "{failed:?}");
        assert!(failed[1].contains("seatd.service") && failed[2].contains("greetd.service"));

        let json = render_why(&raw, false, true, true, false);
        assert!(
            json[0].contains("\"unit\":\"seatd.service\"") && !json[0].contains("sshd.service"),
            "{json:?}"
        );

        let single = render_why(&raw[1..2], true, false, false, false);
        assert_eq!(
            single,
            vec!["seatd.service — failed", "  reason: exited with code 1"]
        );
    }

    #[test]
    fn parses_and_formats_watch() {
        let cli = Cli::parse(args(&["watch", "--json"])).unwrap();
        assert_eq!(cli.request, Some(Request::Watch));
        assert!(cli.json);
        assert!(Cli::parse(args(&["watch", "--failed"])).is_err());
        assert!(Cli::parse(args(&["watch", "extra"])).is_err());
        assert_eq!(
            format_watch_line(
                "{\"v\":1,\"seq\":1,\"ts_ms\":10,\"unit\":\"sshd.service\",\"from\":\"starting\",\"to\":\"running\",\"reason\":\"started at boot\"}"
            ),
            "sshd.service: starting -> running (started at boot)"
        );
        assert_eq!(
            format_watch_line("{\"v\":1,\"event\":\"dropped\",\"count\":3}"),
            "{\"v\":1,\"event\":\"dropped\",\"count\":3}"
        );
    }

    #[test]
    fn multicall_power_applets() {
        assert_eq!(
            Cli::parse_with_argv0("/sbin/poweroff", args(&[]))
                .unwrap()
                .request,
            Some(Request::PowerOff)
        );
        assert_eq!(
            Cli::parse_with_argv0("/usr/bin/reboot", args(&["-f"]))
                .unwrap()
                .request,
            Some(Request::Reboot)
        );
        assert_eq!(
            Cli::parse_with_argv0("halt", args(&[])).unwrap().request,
            Some(Request::PowerOff)
        );
        assert_eq!(
            Cli::parse_with_argv0("/sbin/shutdown", args(&["-h", "now"]))
                .unwrap()
                .request,
            Some(Request::PowerOff)
        );
        assert_eq!(
            Cli::parse_with_argv0("shutdown", args(&["-r", "+0", "maintenance"]))
                .unwrap()
                .request,
            Some(Request::Reboot)
        );
        assert_eq!(
            Cli::parse_with_argv0("shutdown", args(&["--no-wall", "-P", "now"]))
                .unwrap()
                .request,
            Some(Request::PowerOff)
        );
        assert!(Cli::parse_with_argv0("shutdown", args(&["+5"])).is_err());
        assert!(Cli::parse_with_argv0("shutdown", args(&["-c"])).is_err());
        assert!(Cli::parse_with_argv0("reboot", args(&["unexpected"])).is_err());
        assert_eq!(
            Cli::parse(args(&["halt"])).unwrap().request,
            Some(Request::PowerOff)
        );
        assert_eq!(
            Cli::parse(args(&["shutdown", "-r", "now"]))
                .unwrap()
                .request,
            Some(Request::Reboot)
        );
        let sock_cli =
            Cli::parse_with_argv0("reboot", args(&["--socket", "/tmp/test.sock"])).unwrap();
        assert_eq!(sock_cli.socket, PathBuf::from("/tmp/test.sock"));
        assert_eq!(sock_cli.request, Some(Request::Reboot));
    }

    #[test]
    fn renders_blame_tty_and_plain() {
        assert_eq!(
            Cli::parse(args(&["blame"])).unwrap().request,
            Some(Request::Blame)
        );
        assert!(Cli::parse(args(&["blame", "extra"])).is_err());

        let lines = vec![
            "   TIME  UNIT".to_string(),
            "  1.42s  udev-trigger.service".to_string(),
            "318.4ms  docker.service".to_string(),
            " 42.1ms  elogind.service".to_string(),
            "  0.8ms  docker.socket".to_string(),
        ];
        let plain = render_blame(&lines, false);
        assert_eq!(plain, lines);
        assert!(plain.iter().all(|l| !l.contains('\x1b')));

        let tty = render_blame(&lines, true);
        let stripped: Vec<String> = tty.iter().map(|l| strip_ansi(l)).collect();
        assert_eq!(stripped[0], lines[0]);
        assert!(stripped[1].starts_with("──"));
        assert_eq!(stripped[2], lines[1]);
        assert!(tty[2].contains("\x1b[91m"));
        assert!(tty[3].contains("\x1b[93m"));
        assert!(tty[5].contains("\x1b[2m"));

        let empty = vec!["no activation timings recorded yet".to_string()];
        assert_eq!(render_blame(&empty, true), empty);
    }
}
