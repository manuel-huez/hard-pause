//! Framed messages over the Unix sockets of the service. Each message is a u32
//! little-endian length and that many JSON bytes (at most 1 MiB).
//!
//! Only root can make the folder of the sockets. Each side also checks the user of the
//! other, and the service checks the program.

use std::fs::{self, Permissions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hard_pause_engine::ipc;

use crate::call_error::CallError;
use crate::names::CALL_TIMEOUT;

const MAXIMUM_CONNECTIONS: usize = 16;

fn failed(error: std::io::Error) -> CallError {
    CallError::Io(error.to_string())
}

/// A connection whose reads and writes together end at one deadline.
struct Connection {
    stream: UnixStream,
    deadline: Instant,
    timeout: Duration,
}

impl Connection {
    fn new(stream: UnixStream, timeout: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + timeout,
            timeout,
        }
    }

    fn remaining(&self) -> Result<Duration, CallError> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or(CallError::TimedOut(self.timeout))
    }

    fn failure(&self, error: std::io::Error) -> CallError {
        match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => CallError::TimedOut(self.timeout),
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => CallError::Closed,
            _ => failed(error),
        }
    }

    fn read_frame(&mut self) -> Result<Vec<u8>, CallError> {
        let mut header = [0; 4];
        self.read_exact(&mut header)?;
        let length = ipc::frame_length(header).map_err(|_| CallError::TooLarge)?;
        let mut body = vec![0; length];
        self.read_exact(&mut body)?;
        Ok(body)
    }

    fn read_exact(&mut self, mut buffer: &mut [u8]) -> Result<(), CallError> {
        while !buffer.is_empty() {
            let remaining = self.remaining()?;
            self.stream
                .set_read_timeout(Some(remaining))
                .map_err(failed)?;
            match self.stream.read(buffer) {
                Ok(0) => return Err(CallError::Closed),
                Ok(count) => buffer = &mut buffer[count..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(self.failure(error)),
            }
        }
        Ok(())
    }

    fn write_frame(&mut self, payload: &[u8]) -> Result<(), CallError> {
        let framed = ipc::frame(payload).map_err(|_| CallError::TooLarge)?;
        let mut rest = framed.as_slice();
        while !rest.is_empty() {
            let remaining = self.remaining()?;
            self.stream
                .set_write_timeout(Some(remaining))
                .map_err(failed)?;
            match self.stream.write(rest) {
                Ok(count) => rest = &rest[count..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(self.failure(error)),
            }
        }
        Ok(())
    }
}

/// The process on the other end when it connected or started to listen.
fn peer(stream: &UnixStream) -> std::io::Result<libc::ucred> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: an open socket; the out pointers and the size are valid.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    if status == 0 {
        Ok(peer)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Sends one request and returns the reply bytes. Verifies that root answers.
pub fn call(endpoint: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, CallError> {
    let stream = UnixStream::connect(endpoint).map_err(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            CallError::Unavailable("The Hard Pause service is not running.".to_owned())
        }
        _ => failed(error),
    })?;
    if peer(&stream).map_err(failed)?.uid != 0 {
        return Err(CallError::Untrusted);
    }
    exchange(stream, request, timeout)
}

fn exchange(stream: UnixStream, request: &[u8], timeout: Duration) -> Result<Vec<u8>, CallError> {
    let mut connection = Connection::new(stream, timeout);
    connection
        .write_frame(request)
        .and_then(|()| connection.read_frame())
        .map_err(|error| match error {
            CallError::Closed => CallError::Unavailable(
                "The Hard Pause service does not accept requests from this program.".to_owned(),
            ),
            error => error,
        })
}

/// Who may use an endpoint.
pub struct Peers {
    pub uid: u32,
    /// Full paths of the accepted programs.
    pub programs: &'static [&'static str],
}

impl Peers {
    fn check(&self, stream: &UnixStream) -> Result<(), String> {
        let peer = peer(stream).map_err(|error| error.to_string())?;
        if peer.uid != self.uid {
            return Err(format!("user {} may not use this endpoint", peer.uid));
        }
        let program = fs::read_link(format!("/proc/{}/exe", peer.pid))
            .map_err(|error| format!("the client program is unknown: {error}"))?;
        if self
            .programs
            .iter()
            .any(|allowed| program == Path::new(allowed))
        {
            Ok(())
        } else {
            Err(format!("{} is not an approved program", program.display()))
        }
    }
}

/// Serves `endpoint` on threads of its own until the process ends.
pub fn serve(
    endpoint: &str,
    peers: Peers,
    handler: impl Fn(&[u8]) -> Vec<u8> + Send + Sync + 'static,
) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{endpoint}: {error}");
    match fs::remove_file(endpoint) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let listener = UnixListener::bind(endpoint).map_err(failed)?;
    // Every user can connect. `Peers` decides who gets an answer.
    fs::set_permissions(endpoint, Permissions::from_mode(0o666)).map_err(failed)?;
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        let active = Arc::new(AtomicUsize::new(0));
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // Too many open files: wait for a connection to end.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if let Err(reason) = peers.check(&stream) {
                eprintln!("rejected client: {reason}");
                continue;
            }
            if active.fetch_add(1, Ordering::AcqRel) >= MAXIMUM_CONNECTIONS {
                active.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let (active, handler) = (active.clone(), handler.clone());
            std::thread::spawn(move || {
                answer(stream, handler.as_ref());
                active.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
    Ok(())
}

fn answer(stream: UnixStream, handler: &dyn Fn(&[u8]) -> Vec<u8>) {
    let mut connection = Connection::new(stream, CALL_TIMEOUT);
    let Ok(request) = connection.read_frame() else {
        return;
    };
    let reply = handler(&request);
    // The request can take long, so the reply has its own time limit.
    connection.deadline = Instant::now() + CALL_TIMEOUT;
    // A client that went away gets no reply.
    let _ = connection.write_frame(&reply);
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(20);

    fn pair(handler: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> UnixStream {
        let (client, server) = UnixStream::pair().unwrap();
        std::thread::spawn(move || answer(server, &handler));
        client
    }

    #[test]
    fn exchanges_messages() {
        let client = pair(|request| [request, b" reply"].concat());
        assert_eq!(
            exchange(client, b"request", TIMEOUT).unwrap(),
            b"request reply"
        );
    }

    #[test]
    fn refuses_other_users_and_programs() {
        let (client, server) = UnixStream::pair().unwrap();
        // SAFETY: plain call without arguments.
        let uid = unsafe { libc::geteuid() };
        let other_user = Peers {
            uid: uid + 1,
            programs: &[],
        };
        assert!(other_user.check(&server).unwrap_err().contains("user"));
        let other_program = Peers {
            uid,
            programs: &["/usr/bin/hard-pause"],
        };
        assert!(other_program
            .check(&server)
            .unwrap_err()
            .contains("not an approved program"));
        drop(server);
        assert!(matches!(
            exchange(client, b"request", TIMEOUT),
            Err(CallError::Unavailable(_))
        ));
    }
}
