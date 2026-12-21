//! Loopback server for the bundled pause page. It serves only an exact list of embedded
//! files, never reads paths from disk, and never records requests or blocked URLs.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_REQUEST: usize = 8_192;
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CONNECTIONS: usize = 16;
const PAGE_PATH: &str = "/BlockedPage/index.html";
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
font-src 'self'; connect-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

struct Asset {
    path: &'static str,
    content_type: &'static str,
    data: &'static [u8],
}

macro_rules! repo_file {
    ($path:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../", $path))
    };
}

static ASSETS: &[Asset] = &[
    Asset {
        path: PAGE_PATH,
        content_type: "text/html; charset=utf-8",
        data: repo_file!("macos/Resources/BlockedPage/index.html"),
    },
    Asset {
        path: "/BlockedPage/blocked.css",
        content_type: "text/css; charset=utf-8",
        data: repo_file!("macos/Resources/BlockedPage/blocked.css"),
    },
    Asset {
        path: "/BlockedPage/blocked.js",
        content_type: "text/javascript; charset=utf-8",
        data: repo_file!("macos/Resources/BlockedPage/blocked.js"),
    },
    Asset {
        path: "/mascot/mascot.css",
        content_type: "text/css; charset=utf-8",
        data: repo_file!("web/mascot/mascot.css"),
    },
    Asset {
        path: "/mascot/mascot.js",
        content_type: "text/javascript; charset=utf-8",
        data: repo_file!("web/mascot/mascot.js"),
    },
    Asset {
        path: "/Recursive.ttf",
        content_type: "font/ttf",
        data: repo_file!("web/fonts/Recursive.ttf"),
    },
];

/// A running pause page server. Dropping it stops the listener.
pub struct PauseServer {
    port: u16,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PauseServer {
    /// Binds `127.0.0.1` on a random port and starts serving.
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stopped);
        let thread = thread::Builder::new()
            .name("hard-pause-pause-page".into())
            .spawn(move || accept(listener, port, &flag))?;
        Ok(Self {
            port,
            stopped,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `http://127.0.0.1:<port>/BlockedPage/index.html`
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{PAGE_PATH}", self.port)
    }
}

impl Drop for PauseServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Wake the blocking accept so the thread sees the flag.
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)),
            Duration::from_secs(1),
        );
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept(listener: TcpListener, port: u16, stopped: &AtomicBool) {
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else { continue };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let counter = Arc::clone(&active);
        let spawned = thread::Builder::new()
            .name("hard-pause-pause-page-connection".into())
            .spawn(move || {
                serve(stream, port);
                counter.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn serve(mut stream: TcpStream, port: u16) {
    let deadline = Instant::now() + CONNECTION_TIMEOUT;
    let mut request = Vec::with_capacity(1_024);
    let mut buffer = [0u8; 2_048];
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return;
        }
        let count = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(count) => count,
        };
        request.extend_from_slice(&buffer[..count]);
        if request.len() > MAX_REQUEST {
            return;
        }
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let reply = response(&request, port);
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return;
    };
    if remaining.is_zero() || stream.set_write_timeout(Some(remaining)).is_err() {
        return;
    }
    let _ = stream.write_all(&reply);
    let _ = stream.shutdown(Shutdown::Both);
}

/// Builds the full HTTP reply for one request head.
pub(crate) fn response(request: &[u8], port: u16) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(request) else {
        return reply("400 Bad Request", None, false);
    };
    let mut lines = text.split("\r\n");
    let parts: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let [method, path, version] = parts[..] else {
        return reply("400 Bad Request", None, false);
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return reply("400 Bad Request", None, false);
    }
    if method != "GET" && method != "HEAD" {
        return reply("405 Method Not Allowed", None, false);
    }
    let hosts: Vec<&str> = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then(|| value.trim())
        })
        .collect();
    if hosts != [format!("127.0.0.1:{port}")] {
        return reply("403 Forbidden", None, false);
    }
    // Exact lookup: no decoding, no traversal, no file system access.
    match ASSETS.iter().find(|asset| asset.path == path) {
        Some(asset) => reply("200 OK", Some(asset), method == "HEAD"),
        None => reply("404 Not Found", None, false),
    }
}

fn reply(status: &str, asset: Option<&Asset>, head_only: bool) -> Vec<u8> {
    let body = asset.map_or(&[][..], |asset| asset.data);
    let content_type = asset.map_or("text/plain; charset=utf-8", |asset| asset.content_type);
    let mut result = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {CSP}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if !head_only {
        result.extend_from_slice(body);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(server: &PauseServer, request: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request).unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        reply
    }

    fn get(server: &PauseServer, method: &str, path: &str, host: &str) -> (String, Vec<u8>) {
        let request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        let reply = send(server, request.as_bytes());
        let split = reply
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("reply has a header block")
            + 4;
        (
            String::from_utf8(reply[..split].to_vec()).unwrap(),
            reply[split..].to_vec(),
        )
    }

    #[test]
    fn serves_every_asset_with_security_headers() {
        let server = PauseServer::start().unwrap();
        let host = format!("127.0.0.1:{}", server.port());
        assert_eq!(
            server.url(),
            format!("http://{host}/BlockedPage/index.html")
        );
        for asset in ASSETS {
            let (head, body) = get(&server, "GET", asset.path, &host);
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
            assert!(head.contains(&format!("Content-Type: {}\r\n", asset.content_type)));
            assert!(head.contains(&format!("Content-Length: {}\r\n", asset.data.len())));
            assert!(head.contains("Cache-Control: no-store\r\n"));
            assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
            assert!(head.contains(&format!("Content-Security-Policy: {CSP}\r\n")));
            assert!(head.contains("Connection: close\r\n"));
            assert_eq!(body, asset.data);
        }
        let (_, page) = get(&server, "GET", PAGE_PATH, &host);
        assert!(String::from_utf8(page)
            .unwrap()
            .contains("This page is paused."));
    }

    #[test]
    fn head_has_no_body() {
        let server = PauseServer::start().unwrap();
        let host = format!("127.0.0.1:{}", server.port());
        let (head, body) = get(&server, "HEAD", PAGE_PATH, &host);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(body.is_empty());
    }

    #[test]
    fn rejects_bad_requests() {
        let server = PauseServer::start().unwrap();
        let host = format!("127.0.0.1:{}", server.port());
        let status = |method: &str, path: &str, host: &str| {
            let (head, _) = get(&server, method, path, host);
            head.lines().next().unwrap().to_string()
        };
        assert_eq!(
            status("POST", PAGE_PATH, &host),
            "HTTP/1.1 405 Method Not Allowed"
        );
        assert_eq!(
            status("GET", PAGE_PATH, "localhost"),
            "HTTP/1.1 403 Forbidden"
        );
        assert_eq!(
            status(
                "GET",
                PAGE_PATH,
                &format!("127.0.0.1:{}", server.port() ^ 1)
            ),
            "HTTP/1.1 403 Forbidden"
        );
        assert_eq!(
            status("GET", "/BlockedPage/../index.html", &host),
            "HTTP/1.1 404 Not Found"
        );
        assert_eq!(
            status("GET", "/BlockedPage/index.html?x=1", &host),
            "HTTP/1.1 404 Not Found"
        );
        assert_eq!(status("GET", "/", &host), "HTTP/1.1 404 Not Found");

        let reply = send(
            &server,
            format!("GET {PAGE_PATH} HTTP/2.0\r\nHost: {host}\r\n\r\n").as_bytes(),
        );
        assert!(reply.starts_with(b"HTTP/1.1 400 Bad Request\r\n"));
        let reply = send(
            &server,
            format!("GET {PAGE_PATH} HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\n\r\n").as_bytes(),
        );
        assert!(reply.starts_with(b"HTTP/1.1 403 Forbidden\r\n"));
        let reply = send(&server, b"GET /\xff HTTP/1.1\r\n\r\n");
        assert!(reply.starts_with(b"HTTP/1.1 400 Bad Request\r\n"));
        // HTTP/1.0 is accepted.
        let reply = send(
            &server,
            format!("GET {PAGE_PATH} HTTP/1.0\r\nhost: {host}\r\n\r\n").as_bytes(),
        );
        assert!(reply.starts_with(b"HTTP/1.1 200 OK\r\n"));
    }

    #[test]
    fn closes_oversized_requests_without_reply() {
        let server = PauseServer::start().unwrap();
        let mut request = format!("GET {PAGE_PATH} HTTP/1.1\r\nX: ").into_bytes();
        request.resize(MAX_REQUEST + 100, b'a');
        assert!(send(&server, &request).is_empty());
    }

    #[test]
    fn closes_idle_connections() {
        let server = PauseServer::start().unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let started = Instant::now();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        assert!(reply.is_empty());
        assert!(started.elapsed() < Duration::from_secs(6));
    }
}
