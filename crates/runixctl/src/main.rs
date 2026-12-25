//! `runixctl`: control client for the `runix` init system and service
//! supervisor.
//!
//! Talks to `runix` over a Unix domain socket using the line protocol in
//! `runix_core::protocol`. One request per connection; the server closes the
//! connection when the response is complete.

use runix_core::paths;
use runix_core::protocol::{Request, Response};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
runixctl - control client for the runix init system and service supervisor

USAGE:
    runixctl [--socket <PATH>] <COMMAND> [UNIT]

COMMANDS:
    status [UNIT]     Show all units, or detailed status for one unit
    start <UNIT>       Start a unit (loads an installed unit on demand)
    stop <UNIT>        Stop a unit (ExecStop, SIGTERM, grace, then cgroup.kill)
    restart <UNIT>     Stop then start a unit
    enable <UNIT>      Enable a unit (symlink in the enabled directory)
    disable <UNIT>     Disable a unit (remove the enabled symlink)
    cat <UNIT>         Print the resolved unit text (base + drop-ins)
    override <UNIT>    Copy the resolved unit into the native override directory
    poweroff            Power off the machine (PID 1) or exit the supervisor (subreaper)
    reboot              Reboot the machine (PID 1) or exit the supervisor (subreaper)
    -h, --help          Show this help and exit
    -V, --version       Show version and exit

OPTIONS:
    --socket <PATH>    Control socket path (default /run/runix/control.sock)
";

/// Parsed command line for `runixctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub socket: PathBuf,
    pub request: Option<Request>,
    pub help: bool,
    pub version: bool,
}

impl Cli {
    pub fn parse<I>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = String>,
    {
        let mut socket = PathBuf::from(paths::CONTROL_SOCKET);
        let mut help = false;
        let mut version = false;
        let mut positionals: Vec<String> = Vec::new();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "-h" | "--help" => help = true,
                "-V" | "--version" => version = true,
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
                help,
                version,
            });
        }
        if positionals.is_empty() {
            return Err("missing command".to_string());
        }
        let command = positionals.remove(0).to_ascii_uppercase();
        let request = match command.as_str() {
            "STATUS" => match positionals.len() {
                0 => Request::Status,
                1 => Request::StatusUnit(positionals[0].clone()),
                _ => return Err("STATUS accepts at most one unit name".to_string()),
            },
            "POWEROFF" | "REBOOT" => {
                if !positionals.is_empty() {
                    return Err(format!("{command} takes no arguments"));
                }
                Request::parse(&command)?
            }
            "START" | "STOP" | "RESTART" | "ENABLE" | "DISABLE" | "CAT" | "OVERRIDE" => {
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
            help: false,
            version: false,
        })
    }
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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match Cli::parse(args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("runixctl: {err}");
            eprint!("{USAGE}");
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
    let Some(request) = &cli.request else {
        eprintln!("runixctl: missing command");
        return ExitCode::from(2);
    };
    match send_request(&cli.socket, request) {
        Ok(Response::Ok(lines)) => {
            for line in lines {
                println!("{line}");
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

        let cli = Cli::parse(args(&["enable", "demo.service"])).unwrap();
        assert_eq!(cli.request, Some(Request::Enable("demo.service".into())));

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
    fn send_request_connection_error() {
        let err = send_request(
            Path::new("/nonexistent/runix/control.sock"),
            &Request::Status,
        )
        .unwrap_err();
        assert!(err.contains("cannot connect to"), "{err}");
    }
}
