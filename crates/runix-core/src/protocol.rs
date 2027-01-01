//! Line protocol between `runixctl` and the `runix` control socket.
//!
//! One request per connection:
//! * client sends a single line: `STATUS`, `STATUS <unit>`, `BLAME`, `WHY`,
//!   `WHY <unit>`, `WATCH`, `START <unit>`, `STOP <unit>`, `RESTART <unit>`, `RELOAD <unit>`,
//!   `ENABLE <unit>`, `DISABLE <unit>`, `CAT <unit>`, `OVERRIDE <unit>`,
//!   `POWEROFF` or `REBOOT` followed by `\n`,
//! * server replies with `OK\n` optionally followed by payload lines, or
//!   `ERR <message>\n`, then closes the connection (EOF frames the response).

use std::fmt;

/// Max length of a request line accepted by the server.
pub const MAX_REQUEST_LEN: usize = 4096;

/// Version tag identifying a structured `STATUS <unit>` payload (`I-096`).
pub const STATUS_UNIT_HEADER: &str = "RUNIX-STATUS/1";

/// Structured payload for `STATUS <unit>` responses (I-096, D-070).
///
/// Carried inside `Response::Ok(lines)` as tagged, escaped records so
/// arbitrary service log lines (including newlines, tabs, backslashes, or
/// strings resembling headings) can never desync framing or inject fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitStatusReport {
    pub header: String,
    /// Canonical lowercase state token (`running`, `starting`, `stopping`,
    /// `stopped`, `failed`).
    pub state: String,
    pub state_summary: String,
    pub unit_line: String,
    pub process: Vec<String>,
    pub deps: Vec<(String, String)>,
    pub recent: Vec<String>,
}

impl UnitStatusReport {
    /// Encode this report into tagged wire lines.
    pub fn encode(&self) -> Vec<String> {
        let mut out =
            Vec::with_capacity(5 + self.process.len() + self.deps.len() + self.recent.len());
        out.push(STATUS_UNIT_HEADER.to_string());
        out.push(format!("header {}", escape_field(&self.header)));
        out.push(format!("state {}", escape_field(&self.state)));
        out.push(format!(
            "state_summary {}",
            escape_field(&self.state_summary)
        ));
        out.push(format!("unit_line {}", escape_field(&self.unit_line)));
        for line in &self.process {
            out.push(format!("process {}", escape_field(line)));
        }
        for (label, value) in &self.deps {
            out.push(format!(
                "dep {} {}",
                escape_field(label),
                escape_field(value)
            ));
        }
        for line in &self.recent {
            out.push(format!("log {}", escape_field(line)));
        }
        out
    }

    /// Decode tagged wire lines into a `UnitStatusReport`.
    /// Returns `None` if `lines` does not start with [`STATUS_UNIT_HEADER`].
    pub fn decode(lines: &[String]) -> Option<Self> {
        if lines.first().map(String::as_str) != Some(STATUS_UNIT_HEADER) {
            return None;
        }
        let mut report = Self::default();
        for line in &lines[1..] {
            if let Some(v) = line.strip_prefix("header ") {
                report.header = unescape_field(v);
            } else if let Some(v) = line.strip_prefix("state ") {
                report.state = unescape_field(v);
            } else if let Some(v) = line.strip_prefix("state_summary ") {
                report.state_summary = unescape_field(v);
            } else if let Some(v) = line.strip_prefix("unit_line ") {
                report.unit_line = unescape_field(v);
            } else if let Some(v) = line.strip_prefix("process ") {
                report.process.push(unescape_field(v));
            } else if let Some(rest) = line.strip_prefix("dep ") {
                if let Some((label, value)) = rest.split_once(' ') {
                    report
                        .deps
                        .push((unescape_field(label), unescape_field(value)));
                }
            } else if let Some(v) = line.strip_prefix("log ") {
                report.recent.push(unescape_field(v));
            }
        }
        Some(report)
    }
}

fn escape_field(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            ' ' => out.push_str("\\s"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_field(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('0') => out.push('\0'),
                Some('s') => out.push(' '),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Default control socket path (PID 1).
pub const DEFAULT_SOCKET: &str = crate::paths::CONTROL_SOCKET;

/// A control request from `runixctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Status,
    StatusUnit(String),
    Blame,
    Why(Option<String>),
    Watch,
    Start(String),
    Stop(String),
    Restart(String),
    Reload(String),
    Enable(String),
    Disable(String),
    Cat(String),
    Override(String),
    PowerOff,
    Reboot,
}

impl Request {
    /// Parse one request line (trailing newline optional).
    pub fn parse(line: &str) -> Result<Self, String> {
        let line = line.trim();
        if line.is_empty() {
            return Err("empty request".to_string());
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            return Err("empty request".to_string());
        };
        let command = first.to_ascii_uppercase();
        let rest: Vec<&str> = parts.collect();
        let single_unit = |rest: &[&str]| -> Result<String, String> {
            match rest {
                [unit] => Ok((*unit).to_string()),
                [] => Err(format!("{command} requires a unit name")),
                _ => Err(format!("{command} accepts exactly one unit name")),
            }
        };
        match command.as_str() {
            "STATUS" => match rest.as_slice() {
                [] => Ok(Request::Status),
                [unit] => Ok(Request::StatusUnit((*unit).to_string())),
                _ => Err("STATUS accepts at most one unit name".to_string()),
            },
            "BLAME" => {
                if rest.is_empty() {
                    Ok(Request::Blame)
                } else {
                    Err("BLAME takes no arguments".to_string())
                }
            }
            "WHY" => match rest.as_slice() {
                [] => Ok(Request::Why(None)),
                [unit] => Ok(Request::Why(Some((*unit).to_string()))),
                _ => Err("WHY accepts at most one unit name".to_string()),
            },
            "WATCH" => {
                if rest.is_empty() {
                    Ok(Request::Watch)
                } else {
                    Err("WATCH takes no arguments".to_string())
                }
            }
            "POWEROFF" => {
                if rest.is_empty() {
                    Ok(Request::PowerOff)
                } else {
                    Err("POWEROFF takes no arguments".to_string())
                }
            }
            "REBOOT" => {
                if rest.is_empty() {
                    Ok(Request::Reboot)
                } else {
                    Err("REBOOT takes no arguments".to_string())
                }
            }
            "START" => Ok(Request::Start(single_unit(&rest)?)),
            "STOP" => Ok(Request::Stop(single_unit(&rest)?)),
            "RESTART" => Ok(Request::Restart(single_unit(&rest)?)),
            "RELOAD" => Ok(Request::Reload(single_unit(&rest)?)),
            "ENABLE" => Ok(Request::Enable(single_unit(&rest)?)),
            "DISABLE" => Ok(Request::Disable(single_unit(&rest)?)),
            "CAT" => Ok(Request::Cat(single_unit(&rest)?)),
            "OVERRIDE" => Ok(Request::Override(single_unit(&rest)?)),
            other => Err(format!("unknown command: {other}")),
        }
    }

    /// Serialize to the wire format (without the trailing newline).
    pub fn to_wire(&self) -> String {
        match self {
            Request::Status => "STATUS".to_string(),
            Request::StatusUnit(unit) => format!("STATUS {unit}"),
            Request::Blame => "BLAME".to_string(),
            Request::Why(None) => "WHY".to_string(),
            Request::Why(Some(unit)) => format!("WHY {unit}"),
            Request::Watch => "WATCH".to_string(),
            Request::Start(unit) => format!("START {unit}"),
            Request::Stop(unit) => format!("STOP {unit}"),
            Request::Restart(unit) => format!("RESTART {unit}"),
            Request::Reload(unit) => format!("RELOAD {unit}"),
            Request::Enable(unit) => format!("ENABLE {unit}"),
            Request::Disable(unit) => format!("DISABLE {unit}"),
            Request::Cat(unit) => format!("CAT {unit}"),
            Request::Override(unit) => format!("OVERRIDE {unit}"),
            Request::PowerOff => "POWEROFF".to_string(),
            Request::Reboot => "REBOOT".to_string(),
        }
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_wire())
    }
}

/// A control response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// Success with zero or more payload lines.
    Ok(Vec<String>),
    /// Failure with a human-readable message.
    Err(String),
}

impl Response {
    pub fn ok() -> Self {
        Response::Ok(Vec::new())
    }

    /// Serialize to the wire format, ending with a newline.
    pub fn to_wire(&self) -> String {
        match self {
            Response::Ok(lines) => {
                let mut out = String::from("OK\n");
                for line in lines {
                    out.push_str(line);
                    out.push('\n');
                }
                out
            }
            Response::Err(message) => format!("ERR {message}\n"),
        }
    }

    /// Parse a complete response (all bytes read until EOF).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        let Some(first) = lines.next() else {
            return Err("empty response".to_string());
        };
        if first == "OK" {
            Ok(Response::Ok(lines.map(str::to_string).collect()))
        } else if let Some(message) = first.strip_prefix("ERR ") {
            Ok(Response::Err(message.to_string()))
        } else if first == "ERR" {
            Ok(Response::Err(String::new()))
        } else {
            Err(format!("malformed response: {first}"))
        }
    }
}

impl fmt::Display for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Response::Ok(lines) => {
                if lines.is_empty() {
                    f.write_str("OK")
                } else {
                    f.write_str(&lines.join("\n"))
                }
            }
            Response::Err(message) => write!(f, "ERR {message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        for request in [
            Request::Status,
            Request::StatusUnit("sshd.service".into()),
            Request::Blame,
            Request::Start("sshd.service".into()),
            Request::Stop("sshd.service".into()),
            Request::Restart("getty@ttyS0.service".into()),
            Request::Reload("nginx.service".into()),
            Request::Enable("ssh.service".into()),
            Request::Disable("ssh.service".into()),
            Request::Cat("sshd.service".into()),
            Request::Override("sshd.service".into()),
            Request::PowerOff,
            Request::Reboot,
        ] {
            let wire = request.to_wire();
            assert_eq!(Request::parse(&wire).unwrap(), request);
            assert_eq!(Request::parse(&format!("{wire}\n")).unwrap(), request);
            assert_eq!(request.to_string(), wire);
        }
    }

    #[test]
    fn request_parsing_is_case_insensitive_and_tolerant() {
        assert_eq!(Request::parse("status").unwrap(), Request::Status);
        assert_eq!(
            Request::parse("status keyd").unwrap(),
            Request::StatusUnit("keyd".into())
        );
        assert_eq!(
            Request::parse("  start   demo.service  ").unwrap(),
            Request::Start("demo.service".into())
        );
        assert_eq!(
            Request::parse("STOP getty@ttyS0.service").unwrap(),
            Request::Stop("getty@ttyS0.service".into())
        );
    }

    #[test]
    fn request_parse_errors() {
        assert_eq!(Request::parse("").unwrap_err(), "empty request");
        assert_eq!(Request::parse("   ").unwrap_err(), "empty request");
        assert_eq!(
            Request::parse("START").unwrap_err(),
            "START requires a unit name"
        );
        assert_eq!(
            Request::parse("START a.service b.service").unwrap_err(),
            "START accepts exactly one unit name"
        );
        assert_eq!(
            Request::parse("STATUS extra more").unwrap_err(),
            "STATUS accepts at most one unit name"
        );
        assert_eq!(
            Request::parse("FROB a").unwrap_err(),
            "unknown command: FROB"
        );
        assert_eq!(
            Request::parse("POWEROFF extra").unwrap_err(),
            "POWEROFF takes no arguments"
        );
        assert_eq!(
            Request::parse("REBOOT extra").unwrap_err(),
            "REBOOT takes no arguments"
        );
    }

    #[test]
    fn response_roundtrip() {
        let ok = Response::Ok(vec![
            "a.service state=running pid=12".into(),
            "b.service state=stopped pid=-".into(),
        ]);
        let wire = ok.to_wire();
        assert_eq!(
            wire,
            "OK\na.service state=running pid=12\nb.service state=stopped pid=-\n"
        );
        assert_eq!(Response::parse(&wire).unwrap(), ok);

        let empty = Response::ok();
        assert_eq!(empty.to_wire(), "OK\n");
        assert_eq!(Response::parse("OK\n").unwrap(), empty);

        let err = Response::Err("unit not found: nope.service".into());
        assert_eq!(err.to_wire(), "ERR unit not found: nope.service\n");
        assert_eq!(Response::parse(&err.to_wire()).unwrap(), err);
    }

    #[test]
    fn response_parse_errors() {
        assert!(Response::parse("").is_err());
        assert!(Response::parse("WHAT\n").is_err());
        assert_eq!(
            Response::parse("ERR\n").unwrap(),
            Response::Err(String::new())
        );
    }

    #[test]
    fn display_formats() {
        assert_eq!(Response::Ok(vec!["x".into()]).to_string(), "x");
        assert_eq!(Response::Ok(vec![]).to_string(), "OK");
        assert_eq!(Response::Err("bad".into()).to_string(), "ERR bad");
    }

    #[test]
    fn unit_status_report_roundtrip_escapes_delimiters_and_newlines() {
        let report = UnitStatusReport {
            header: "● demo.service — Line\\1\nLine 2".into(),
            state: "running".into(),
            state_summary: "running (PID 42) · up 1m 2s".into(),
            unit_line: "Unit: /etc/runix/system/demo.service (enabled)".into(),
            process: vec![
                "Type: simple · User: root:root".into(),
                "Exec: /bin/sh -c 'echo \"  Dependencies\"'".into(),
            ],
            deps: vec![
                ("Requires".into(), "-".into()),
                ("Wants".into(), "a.service b.service".into()),
            ],
            recent: vec![
                "  Process".into(),
                "    │ fake\r\nline\0end\\tail".into(),
                String::new(),
            ],
        };
        let encoded = report.encode();
        assert_eq!(encoded[0], STATUS_UNIT_HEADER);
        assert!(encoded.iter().all(|line| !line.contains('\n')));
        assert_eq!(UnitStatusReport::decode(&encoded), Some(report));
        assert_eq!(UnitStatusReport::decode(&["plain line".into()]), None);
    }

    #[test]
    fn why_request_roundtrip_and_errors() {
        assert_eq!(Request::parse("WHY").unwrap(), Request::Why(None));
        assert_eq!(Request::Why(None).to_wire(), "WHY");
        assert_eq!(
            Request::parse("why sshd.service").unwrap(),
            Request::Why(Some("sshd.service".into()))
        );
        assert_eq!(
            Request::Why(Some("sshd.service".into())).to_wire(),
            "WHY sshd.service"
        );
        assert!(Request::parse("WHY a b").is_err());
    }

    #[test]
    fn watch_request_roundtrip_and_errors() {
        assert_eq!(Request::parse("WATCH").unwrap(), Request::Watch);
        assert_eq!(Request::parse("watch").unwrap(), Request::Watch);
        assert_eq!(Request::Watch.to_wire(), "WATCH");
        assert!(Request::parse("WATCH foo").is_err());
    }
}
