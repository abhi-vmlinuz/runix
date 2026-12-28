//! Line protocol between `runixctl` and the `runix` control socket.
//!
//! One request per connection:
//! * client sends a single line: `STATUS`, `STATUS <unit>`, `BLAME`,
//!   `START <unit>`, `STOP <unit>`, `RESTART <unit>`, `RELOAD <unit>`,
//!   `ENABLE <unit>`, `DISABLE <unit>`, `CAT <unit>`, `OVERRIDE <unit>`,
//!   `POWEROFF` or `REBOOT` followed by `\n`,
//! * server replies with `OK\n` optionally followed by payload lines, or
//!   `ERR <message>\n`, then closes the connection (EOF frames the response).

use std::fmt;

/// Max length of a request line accepted by the server.
pub const MAX_REQUEST_LEN: usize = 4096;

/// Default control socket path (PID 1).
pub const DEFAULT_SOCKET: &str = crate::paths::CONTROL_SOCKET;

/// A control request from `runixctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Status,
    StatusUnit(String),
    Blame,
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
        let command = parts.next().unwrap().to_ascii_uppercase();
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
}
