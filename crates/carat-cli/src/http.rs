//! Minimal HTTP/1.1 client for loopback AI providers.
//!
//! It connects to a loopback socket address only (checked here, not left to the
//! caller), speaks plain HTTP without TLS, sends one request per connection and
//! never follows a redirect. Nothing in the Runtime can reach another host through
//! this module. No proxy setting or environment variable is read.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Largest response body accepted.
pub const MAX_BODY: usize = 32 << 20;
const SLICE: Duration = Duration::from_millis(200);

/// When to give up: a deadline and a flag another thread can set.
#[derive(Clone)]
pub struct Ctl {
    pub deadline: Instant,
    pub cancel: Arc<AtomicBool>,
}

impl Ctl {
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
    pub(crate) fn check(&self) -> Result<(), HttpError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(HttpError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(HttpError::Timeout);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// The deadline passed; the connection was closed, which cancels the request.
    Timeout,
    /// The cancel flag was set.
    Cancelled,
    /// Nothing accepted the connection.
    Unreachable(String),
    /// The peer answered something that is not a usable HTTP response.
    Protocol(String),
    /// TLS only: the server could not prove it is the registered host (certificate not
    /// accepted, wrong name, no TLS). Nothing of the request was sent.
    Untrusted(String),
}

/// Parse `http://127.0.0.1:<port>`, `http://localhost:<port>` or `http://[::1]:<port>`
/// (nothing else: no path, query, user info, other host or scheme) into a loopback
/// socket address. `localhost` is mapped to 127.0.0.1 without a name lookup.
pub fn parse_loopback_url(url: &str) -> Result<SocketAddr, String> {
    let rest = url.strip_prefix("http://").ok_or("the URL must start with http:// (TLS and other schemes are not accepted for a local endpoint)")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#', '@']) {
        return Err("the URL must be only http://<loopback-host>:<port> (no path, query or user)".to_string());
    }
    let (host, port) = rest.rsplit_once(':').ok_or("the URL needs an explicit port")?;
    let port: u16 = port.parse().ok().filter(|p| *p != 0).ok_or("the port must be 1-65535")?;
    let ip: std::net::IpAddr = match host {
        "localhost" | "127.0.0.1" => std::net::Ipv4Addr::LOCALHOST.into(),
        "[::1]" => std::net::Ipv6Addr::LOCALHOST.into(),
        other => return Err(format!("`{other}` is not a loopback host; only 127.0.0.1, localhost and [::1] are accepted")),
    };
    Ok(SocketAddr::new(ip, port))
}

fn read_some(stream: &mut dyn Read, buf: &mut Vec<u8>, ctl: &Ctl) -> Result<usize, HttpError> {
    let mut chunk = [0u8; 16384];
    loop {
        ctl.check()?;
        match stream.read(&mut chunk) {
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_BODY + 65536 {
                    return Err(HttpError::Protocol("the response is too large".to_string()));
                }
                return Ok(n);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            // A TLS peer that closes without saying so: the end of the stream.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(0),
            Err(e) => return Err(HttpError::Protocol(format!("the connection failed while reading: {e}"))),
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Decode a chunked body. `None` while it is still incomplete.
fn dechunk(mut data: &[u8]) -> Result<Option<Vec<u8>>, HttpError> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find(data, b"\r\n") else { return Ok(None) };
        let size_text = std::str::from_utf8(&data[..line_end]).unwrap_or("").split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| HttpError::Protocol("bad chunk size".to_string()))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if data.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&data[..size]);
        if out.len() > MAX_BODY {
            return Err(HttpError::Protocol("the response is too large".to_string()));
        }
        data = &data[size + 2..];
    }
}

/// One request, one response. Returns the status code and the body.
pub fn request(addr: SocketAddr, method: &str, path: &str, body: Option<&[u8]>, ctl: &Ctl) -> Result<(u16, Vec<u8>), HttpError> {
    if !addr.ip().is_loopback() {
        return Err(HttpError::Protocol(format!("{addr} is not a loopback address")));
    }
    ctl.check()?;
    let mut stream = TcpStream::connect_timeout(&addr, ctl.remaining().min(Duration::from_secs(5)).max(Duration::from_millis(1))).map_err(|e| HttpError::Unreachable(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(SLICE));
    let _ = stream.set_write_timeout(Some(ctl.remaining().max(Duration::from_millis(1))));
    exchange(&mut stream, method, path, &addr.to_string(), &[], body, ctl).map(|r| (r.status, r.body))
}

/// What came back, and how much went each way (HTTP bytes, before any encryption).
pub struct Exchange {
    pub status: u16,
    pub body: Vec<u8>,
    pub sent: u64,
    pub received: u64,
}

pub(crate) trait Wire: Read + Write {}
impl<T: Read + Write> Wire for T {}

/// One request and its response on an open connection. `extra` header values must not
/// contain line breaks (the caller checks; a secret is never put into an error text).
pub(crate) fn exchange(stream: &mut dyn Wire, method: &str, path: &str, host: &str, extra: &[(&str, &str)], body: Option<&[u8]>, ctl: &Ctl) -> Result<Exchange, HttpError> {
    let payload = body.unwrap_or(&[]);
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nConnection: close\r\n");
    for (name, value) in extra {
        if value.contains(['\r', '\n']) || name.contains(['\r', '\n', ':']) {
            return Err(HttpError::Protocol("a request header is not valid".to_string()));
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");
    let sent = (head.len() + payload.len()) as u64;
    stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(payload)).and_then(|()| stream.flush()).map_err(|e| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => HttpError::Timeout,
        _ => HttpError::Protocol(format!("the connection failed while sending: {e}")),
    })?;

    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 65536 {
            return Err(HttpError::Protocol("the response headers are too large".to_string()));
        }
        if read_some(stream, &mut buf, ctl)? == 0 {
            return Err(HttpError::Protocol("the connection was closed before a response arrived".to_string()));
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split(' ');
    let status: u16 = match (parts.next(), parts.next().and_then(|s| s.parse().ok())) {
        (Some(v), Some(code)) if v.starts_with("HTTP/1.") => code,
        _ => return Err(HttpError::Protocol("the peer did not answer with HTTP".to_string())),
    };
    let (mut length, mut chunked) = (None::<usize>, false);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().ok(),
            "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
            _ => {}
        }
    }
    if length.is_some_and(|n| n > MAX_BODY) {
        return Err(HttpError::Protocol("the response is too large".to_string()));
    }
    let start = header_end + 4;
    loop {
        let have = &buf[start..];
        if chunked {
            if let Some(body) = dechunk(have)? {
                return Ok(Exchange { status, body, sent, received: buf.len() as u64 });
            }
        } else if let Some(n) = length {
            if have.len() >= n {
                return Ok(Exchange { status, body: have[..n].to_vec(), sent, received: buf.len() as u64 });
            }
        }
        if read_some(stream, &mut buf, ctl)? == 0 {
            // End of stream: complete only when the length was not announced.
            return if !chunked && length.is_none() { Ok(Exchange { status, body: buf[start..].to_vec(), sent, received: buf.len() as u64 }) } else { Err(HttpError::Protocol("the connection was closed in the middle of the response".to_string())) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn ctl(ms: u64) -> Ctl {
        Ctl { deadline: Instant::now() + Duration::from_millis(ms), cancel: Arc::new(AtomicBool::new(false)) }
    }

    /// Answers one connection with `response` after reading the request head.
    fn serve_once(response: Vec<u8>, hold_ms: u64) -> (SocketAddr, std::thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut chunk = [0u8; 4096];
            // The whole request (head and announced body) is read before answering.
            loop {
                if let Some(end) = find(&seen, b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
                    let length: usize = head.split("content-length:").nth(1).and_then(|t| t.split("\r\n").next()).and_then(|t| t.trim().parse().ok()).unwrap_or(0);
                    if seen.len() >= end + 4 + length {
                        break;
                    }
                }
                let n = s.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                seen.extend_from_slice(&chunk[..n]);
            }
            std::thread::sleep(Duration::from_millis(hold_ms));
            let _ = s.write_all(&response);
            seen
        });
        (addr, handle)
    }

    #[test]
    fn only_loopback_urls_are_accepted() {
        assert_eq!(parse_loopback_url("http://127.0.0.1:8080").unwrap().to_string(), "127.0.0.1:8080");
        assert_eq!(parse_loopback_url("http://localhost:8080/").unwrap().to_string(), "127.0.0.1:8080");
        assert_eq!(parse_loopback_url("http://[::1]:9000").unwrap().to_string(), "[::1]:9000");
        for bad in [
            "https://127.0.0.1:8080", "http://127.0.0.1", "http://127.0.0.1:0", "http://example.com:80", "http://192.168.1.5:8080", "http://0.0.0.0:8080", "http://127.0.0.1:8080/v1",
            "http://user@127.0.0.1:8080", "http://127.0.0.1.example.com:80", "http://localhost.example.com:80", "http://127.0.0.1:8080?x=1", "file:///c:/x", "http://[::ffff:8.8.8.8]:80",
        ] {
            assert!(parse_loopback_url(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn a_non_loopback_address_is_never_connected() {
        let addr: SocketAddr = "192.0.2.1:80".parse().unwrap();
        assert!(matches!(request(addr, "GET", "/", None, &ctl(1000)), Err(HttpError::Protocol(_))));
    }

    #[test]
    fn content_length_and_chunked_bodies_are_read() {
        let (addr, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}".to_vec(), 0);
        assert_eq!(request(addr, "POST", "/v1/x", Some(b"{}"), &ctl(5000)).unwrap(), (200, b"{\"a\":1}".to_vec()));
        let sent = String::from_utf8(h.join().unwrap()).unwrap();
        assert!(sent.starts_with("POST /v1/x HTTP/1.1\r\n") && sent.contains("Content-Length: 2\r\n") && sent.contains("Connection: close\r\n"));

        let (addr, h) = serve_once(b"HTTP/1.1 500 Oops\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n".to_vec(), 0);
        assert_eq!(request(addr, "GET", "/", None, &ctl(5000)).unwrap(), (500, b"abcde".to_vec()));
        h.join().unwrap();
    }

    #[test]
    fn the_deadline_and_the_cancel_flag_end_a_waiting_request() {
        let (addr, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(), 1500);
        let started = Instant::now();
        assert_eq!(request(addr, "GET", "/", None, &ctl(300)), Err(HttpError::Timeout));
        assert!(started.elapsed() < Duration::from_millis(1200));
        h.join().unwrap();

        let (addr, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(), 1500);
        let c = ctl(10_000);
        let flag = c.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        assert_eq!(request(addr, "GET", "/", None, &c), Err(HttpError::Cancelled));
        h.join().unwrap();
    }

    #[test]
    fn nothing_listening_and_garbage_are_errors() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(matches!(request(free, "GET", "/", None, &ctl(3000)), Err(HttpError::Unreachable(_))));
        let (addr, h) = serve_once(b"SSH-2.0-nope\r\n\r\n".to_vec(), 0);
        assert!(matches!(request(addr, "GET", "/", None, &ctl(3000)), Err(HttpError::Protocol(_))));
        h.join().unwrap();
        let (addr, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc".to_vec(), 0);
        assert!(matches!(request(addr, "GET", "/", None, &ctl(3000)), Err(HttpError::Protocol(_))));
        h.join().unwrap();
    }
}
