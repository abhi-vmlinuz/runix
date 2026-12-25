//! Unix domain control socket server for `runixctl`.
//!
//! One request per connection: the client writes one line, the server replies
//! with the line-protocol response and closes the connection. The listener is
//! non-blocking and registered in the epoll loop.

use runix_core::protocol::{MAX_REQUEST_LEN, Request, Response};
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::log;
use crate::supervisor::{Runtime, Supervisor};

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Non-blocking control socket listener.
pub struct ControlServer {
    listener: UnixListener,
    path: PathBuf,
}

impl ControlServer {
    /// Bind the control socket at `path`, replacing a stale socket file.
    pub fn bind(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Accept one pending connection, or `None` if none is queued.
    pub fn accept(&self) -> std::io::Result<Option<UnixStream>> {
        match self.listener.accept() {
            Ok((stream, _)) => Ok(Some(stream)),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.raw_os_error() == Some(libc::EINTR) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    /// Remove the socket file from disk.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl AsFd for ControlServer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.listener.as_fd()
    }
}

/// Read one request from `stream`, execute it and write the response.
pub fn handle_connection(
    mut stream: UnixStream,
    supervisor: &mut Supervisor,
    rt: &mut Runtime,
    now: std::time::Instant,
) {
    let _ = stream.set_read_timeout(Some(CONNECTION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONNECTION_TIMEOUT));

    let request = match read_request(&stream) {
        Ok(request) => request,
        Err(err) => {
            let response = Response::Err(err);
            log::info(format_args!("control request rejected: {response}"));
            let _ = stream.write_all(response.to_wire().as_bytes());
            let _ = stream.flush();
            return;
        }
    };

    let response = supervisor.handle_request(&request, rt, now);
    match &response {
        Response::Ok(lines) => {
            log::info(format_args!(
                "control request {request} -> OK ({} line(s))",
                lines.len()
            ));
        }
        Response::Err(message) => {
            log::info(format_args!("control request {request} -> ERR {message}"));
        }
    }
    let _ = stream.write_all(response.to_wire().as_bytes());
    let _ = stream.flush();
}

/// Read up to one newline-terminated request line, bounded by
/// [`MAX_REQUEST_LEN`].
fn read_request(stream: &UnixStream) -> Result<Request, String> {
    let mut limited = stream.take((MAX_REQUEST_LEN + 1) as u64);
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match limited.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
                if buf.len() > MAX_REQUEST_LEN {
                    return Err("request too long".to_string());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed: {err}")),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    Request::parse(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdUnixListener;

    #[test]
    fn bind_replaces_stale_socket_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("runix-control-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("control.sock");
        let server = ControlServer::bind(&path).unwrap();
        assert!(path.exists());
        assert_eq!(server.path(), path.as_path());
        // No pending connection yet.
        assert!(server.accept().unwrap().is_none());
        server.cleanup();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_request_enforces_length_limit() {
        let dir =
            std::env::temp_dir().join(format!("runix-control-len-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("len.sock");
        let listener = StdUnixListener::bind(&path).unwrap();
        let client = std::thread::spawn({
            let path = path.clone();
            move || {
                let mut stream = UnixStream::connect(&path).unwrap();
                let long = "A".repeat(MAX_REQUEST_LEN + 10);
                let _ = stream.write_all(long.as_bytes());
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let err = read_request(&stream).unwrap_err();
        assert_eq!(err, "request too long");
        client.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
