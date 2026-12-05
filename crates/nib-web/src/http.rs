//! Minimal, defensive HTTP/1.1 server plumbing on std::net (one request per connection).
//! Own implementation (instead of a framework) so read/write timeouts, header/body caps, the
//! connection cap and slowloris protection are all explicit.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub const MAX_HEAD: usize = 16 * 1024;
pub const MAX_HEADERS: usize = 64;
pub const MAX_BODY: usize = 2 * 1024 * 1024;
/// The whole request head must arrive within this time (slowloris protection); one request per connection.
pub const HEAD_DEADLINE: Duration = Duration::from_secs(3);
const BODY_DEADLINE: Duration = Duration::from_secs(10);

pub struct Request {
    pub method: String,
    pub path: String,
    pub raw_query: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    /// Body bytes. Only complete after [`read_body`] (called once the request is authenticated); until
    /// then it holds whatever arrived together with the head.
    pub body: Vec<u8>,
    /// Declared Content-Length (already checked against MAX_BODY).
    pub clen: usize,
    pub peer: SocketAddr,
    pub local: SocketAddr,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn q(&self, key: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    File(std::fs::File, u64),
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

impl Response {
    pub fn new(status: u16, ctype: &str, body: Vec<u8>) -> Self {
        Response { status, headers: vec![("Content-Type".into(), ctype.into())], body: Body::Bytes(body) }
    }
    pub fn json(status: u16, v: &serde_json::Value) -> Self {
        Self::new(status, "application/json; charset=utf-8", serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec()))
    }
    pub fn error(status: u16, msg: &str) -> Self {
        Self::json(status, &serde_json::json!({ "error": msg }))
    }
    pub fn header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub fn status_text(c: u16) -> &'static str {
    match c {
        200 => "OK",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

pub fn pct_decode(s: &str, plus_space: bool) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let h = (*b.get(i + 1)? as char).to_digit(16)?;
                let l = (*b.get(i + 2)? as char).to_digit(16)?;
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
            b'+' if plus_space => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    if s.contains('\0') {
        return None;
    }
    Some(s)
}

pub fn pct_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn parse_query(q: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for part in q.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        out.push((pct_decode(k, true)?, pct_decode(v, true)?));
    }
    Some(out)
}

pub type HttpErr = (u16, &'static str);

fn find_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Read and parse one request. Enforces size caps, deadlines, and rejects ambiguous framing
/// (duplicate Content-Length/Host, Transfer-Encoding, obs-fold, control characters).
pub fn read_request(stream: &mut TcpStream) -> Result<Request, HttpErr> {
    let peer = stream.peer_addr().map_err(|_| (400, "no peer"))?;
    let local = stream.local_addr().map_err(|_| (400, "no local addr"))?;
    let start = Instant::now();
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = find_end(&buf) {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err((431, "request header too large"));
        }
        // the read timeout is the time left of the overall head deadline, so trickling bytes cannot extend it
        let Some(left) = HEAD_DEADLINE.checked_sub(start.elapsed()).filter(|d| !d.is_zero()) else {
            return Err((408, "request timeout"));
        };
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => return Err((400, "connection closed")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return Err((408, "request timeout")),
        }
    };
    if head_end > MAX_HEAD {
        return Err((431, "request header too large"));
    }
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| (400, "bad header encoding"))?;
    let mut lines = head.split("\r\n");
    let reqline = lines.next().ok_or((400, "empty request"))?;
    let mut parts = reqline.split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().ok_or((400, "bad request line"))?;
    let version = parts.next().ok_or((400, "bad request line"))?;
    if parts.next().is_some() || !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return Err((400, "bad request line"));
    }
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) || method.len() > 8 {
        return Err((400, "bad method"));
    }
    if target.len() > 8192 {
        return Err((414, "uri too long"));
    }
    if !target.starts_with('/') || target.starts_with("//") || target.bytes().any(|b| b < 0x21 || b == 0x7f || b == b'\\' || b == b'#') {
        return Err((400, "bad request target"));
    }
    let (path_raw, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let path = pct_decode(path_raw, false).ok_or((400, "bad path encoding"))?;
    let query = parse_query(raw_query).ok_or((400, "bad query encoding"))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for l in lines {
        if headers.len() >= MAX_HEADERS {
            return Err((431, "too many headers"));
        }
        if l.starts_with(' ') || l.starts_with('\t') {
            return Err((400, "obsolete header folding"));
        }
        let (k, v) = l.split_once(':').ok_or((400, "bad header"))?;
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err((400, "bad header name"));
        }
        if v.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err((400, "bad header value"));
        }
        headers.push((k.to_ascii_lowercase(), v.trim().to_string()));
    }
    let count = |n: &str| headers.iter().filter(|(k, _)| k == n).count();
    if count("host") > 1 || count("content-length") > 1 || count("authorization") > 1 || count("origin") > 1 {
        return Err((400, "duplicate header"));
    }
    if headers.iter().any(|(k, _)| k == "transfer-encoding") {
        return Err((501, "transfer-encoding not supported"));
    }
    let clen: usize = match headers.iter().find(|(k, _)| k == "content-length") {
        Some((_, v)) => v.parse().map_err(|_| (400, "bad content-length"))?,
        None => 0,
    };
    if clen > MAX_BODY {
        return Err((413, "body too large"));
    }
    // The body is NOT read here: the caller authenticates first and only then calls read_body, so an
    // unauthenticated client cannot make the server buffer or wait for a body.
    let mut body: Vec<u8> = buf[head_end + 4..].to_vec();
    body.truncate(clen);
    Ok(Request { method: method.to_string(), path, raw_query: raw_query.to_string(), query, headers, body, clen, peer, local })
}

/// Read the rest of the declared body (after authentication).
pub fn read_body(stream: &mut TcpStream, req: &mut Request) -> Result<(), HttpErr> {
    let bstart = Instant::now();
    let mut chunk = [0u8; 4096];
    while req.body.len() < req.clen {
        let Some(left) = BODY_DEADLINE.checked_sub(bstart.elapsed()).filter(|d| !d.is_zero()) else {
            return Err((408, "body timeout"));
        };
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => return Err((400, "connection closed")),
            Ok(n) => {
                let room = req.clen - req.body.len();
                req.body.extend_from_slice(&chunk[..n.min(room)]);
            }
            Err(_) => return Err((408, "body timeout")),
        }
    }
    Ok(())
}

pub fn write_response(stream: &mut TcpStream, mut r: Response, extra: &[(&str, String)]) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let len = match &r.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) => *n,
    };
    let mut head = format!("HTTP/1.1 {} {}\r\n", r.status, status_text(r.status));
    for (k, v) in r.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).chain(extra.iter().map(|(k, v)| (*k, v.as_str()))) {
        if v.bytes().any(|b| b == b'\r' || b == b'\n') {
            continue; // header injection guard
        }
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {len}\r\nConnection: close\r\n\r\n"));
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    match &mut r.body {
        Body::Bytes(b) => {
            let _ = stream.write_all(b);
        }
        Body::File(f, n) => {
            let mut left = *n;
            let mut buf = vec![0u8; 64 * 1024];
            while left > 0 {
                let want = (buf.len() as u64).min(left) as usize;
                match f.read(&mut buf[..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => {
                        if stream.write_all(&buf[..k]).is_err() {
                            break;
                        }
                        left -= k as u64;
                    }
                }
            }
        }
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    // A request rejected before its body was read (e.g. unauthenticated POST) leaves unread bytes in the
    // socket; closing with unread data sends a RST that can destroy the response in flight. Drain a
    // bounded amount, briefly, then close.
    let t0 = Instant::now();
    let mut left = 64 * 1024usize;
    let mut sink = [0u8; 4096];
    while left > 0 {
        let Some(rem) = Duration::from_millis(300).checked_sub(t0.elapsed()).filter(|d| !d.is_zero()) else { break };
        let _ = stream.set_read_timeout(Some(rem));
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => left = left.saturating_sub(n),
        }
    }
}

/// Tiny blocking client used by the CLI (health check, shutdown, preview/open). Loopback/own-address only.
pub fn client_request(addr: SocketAddr, method: &str, path: &str, host: &str, bearer: Option<&str>, body: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if let Some(t) = bearer {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    match body {
        Some(b) => req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len())),
        None => req.push_str("\r\n"),
    }
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let _ = s.take(4 * 1024 * 1024).read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("malformed response")?;
    let code = head.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or("malformed status line")?;
    Ok((code, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pct() {
        assert_eq!(pct_decode("a%20b+c", true).unwrap(), "a b c");
        assert_eq!(pct_decode("a%20b+c", false).unwrap(), "a b+c");
        assert!(pct_decode("%00", true).is_none());
        assert!(pct_decode("%zz", true).is_none());
        assert_eq!(pct_encode("a b/é.txt"), "a%20b/%C3%A9.txt");
        let q = parse_query("a=1&b=x%2Fy&c").unwrap();
        assert_eq!(q, vec![("a".into(), "1".into()), ("b".into(), "x/y".into()), ("c".into(), "".into())]);
    }
}
