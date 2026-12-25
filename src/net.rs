//! Talking to a model: either an app on this PC, or an online service you connected yourself.
//!
//! Apps on this PC are reached over a plain connection that refuses any other address. Online services always go
//! through Windows' own encrypted connection, which checks the certificate, and never follow a redirect with your key.
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

use crate::accounts::Key;

const CONNECT: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(150);     // how quickly a cancelled answer lets go
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// Nothing is listening there.
    Unreachable,
    Cancelled,
    TooSlow,
    /// No key was saved, or it was removed.
    NoKey,
    /// The key is wrong, or isn't allowed to do this.
    BadKey,
    /// The account is out of credit.
    Limit,
    /// Too much at once, or it's overloaded. Sometimes it says how many seconds to wait.
    Busy(Option<u32>),
    /// This model can't be used, for example because it was retired. Another one may work fine.
    Gone(String),
    /// It answered, but with an error or something unreadable.
    Refused(String),
}

/// `wait` is how many seconds it asks to leave it alone for.
#[derive(Debug, Default)]
pub struct Response { pub status: u16, pub body: Vec<u8>, pub wait: Option<u32> }

pub enum Body<'a> { None, Json(&'a str), Form { edge: &'a str, bytes: &'a [u8] } }

impl Body<'_> {
    fn parts(&self) -> (&'static str, String, &[u8]) {
        match self {
            Body::None => ("GET", "application/json".into(), b""),
            Body::Json(text) => ("POST", "application/json".into(), text.as_bytes()),
            Body::Form { edge, bytes } => ("POST", format!("multipart/form-data; boundary={edge}"), bytes),
        }
    }
}

// ---- addresses ------------------------------------------------------------------------

/// An app on this PC.
#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint { pub hosts: Vec<IpAddr>, pub port: u16, pub base: String }

/// The host, port and path in "host:port/path", without anything that could smuggle in another address.
fn split(t: &str) -> Option<(&str, &str, String)> {
    if t.is_empty() || t.contains("://") || t.contains('@') || t.chars().any(|c| c.is_whitespace() || c.is_control()) { return None; }
    let (place, path) = t.find('/').map_or((t, ""), |i| t.split_at(i));
    let (host, port) = if let Some(rest) = place.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, after.strip_prefix(':').unwrap_or(""))
    } else {
        place.split_once(':').unwrap_or((place, ""))
    };
    let path = path.trim_end_matches('/').trim_end_matches("/chat/completions").trim_end_matches("/models");
    let base = if path.is_empty() { "/v1".to_string() } else { path.to_string() };
    if !base.is_ascii() || base.contains(['?', '#']) { return None; }
    Some((host, port, base))
}

fn without<'a>(t: &'a str, start: &str) -> Option<&'a str> { t.get(..start.len()).filter(|p| p.eq_ignore_ascii_case(start)).map(|_| &t[start.len()..]) }

impl Endpoint {
    pub fn local(port: u16) -> Self { Endpoint { hosts: vec![Ipv4Addr::LOCALHOST.into()], port, base: "/v1".into() } }

    /// Reads "localhost:11434" or "http://127.0.0.1:1234/v1". Anything that isn't this PC is None.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        let (host, port, base) = split(without(t, "http://").unwrap_or(t))?;
        let hosts: Vec<IpAddr> = if host.eq_ignore_ascii_case("localhost") {
            vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
        } else {
            vec![host.parse().ok()?]
        };
        if !hosts.iter().all(IpAddr::is_loopback) { return None; }
        let port = if port.is_empty() { 80 } else { port.parse().ok().filter(|p| *p != 0)? };
        Some(Endpoint { hosts, port, base })
    }
}

/// How a service wants to be spoken to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dialect { Claude, OpenAi }

/// An online service, or another PC at home.
#[derive(Clone, Debug, PartialEq)]
pub struct Site { pub host: String, pub port: u16, pub base: String, pub secure: bool, pub dialect: Dialect }

impl Site {
    /// Reads "https://api.example.com/v1". Without the s it only works inside your own network, where no key is sent.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        let plain = without(t, "http://");
        let (host, port, base) = split(plain.or_else(|| without(t, "https://")).unwrap_or(t))?;
        let secure = plain.is_none();
        let ip = host.parse::<IpAddr>().ok();
        let home = matches!(ip, Some(IpAddr::V4(v)) if v.is_private());
        if (ip.is_some() && !home) || (!secure && !home) { return None; }
        let named = host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !named || host.ends_with(".localhost") { return None; }
        let port = if port.is_empty() { if secure { 443 } else { 80 } } else { port.parse().ok().filter(|p| *p != 0)? };
        Some(Site { host: host.to_ascii_lowercase(), port, base, secure, dialect: Dialect::OpenAi })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place { Here(Endpoint), Away(Site), /** Your own Claude Code, see `code`. */ Code }

impl Place {
    pub fn online(&self) -> bool { !matches!(self, Place::Here(_)) }

    pub fn send(&self, path: &str, body: Body, key: Option<&Key>, limit: Duration, stop: &AtomicBool) -> Result<Response, Trouble> {
        match self {
            Place::Here(at) => here(at, &at.base, path, body, limit, stop),
            Place::Away(site) => away(site, path, body, key, limit, stop),
            Place::Code => Err(Trouble::Unreachable),       // it isn't spoken to like this
        }
    }
}

// ---- this PC: a very small HTTP client ---------------------------------------------------

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> { hay.windows(needle.len()).position(|w| w == needle) }

/// Undoes "chunked" encoding. None means more is still coming.
fn unchunk(mut raw: &[u8]) -> Option<Result<Vec<u8>, ()>> {
    let mut out = Vec::new();
    loop {
        let end = find(raw, b"\r\n")?;
        let size = std::str::from_utf8(&raw[..end]).ok().and_then(|l| usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).ok());
        let Some(size) = size.filter(|s| *s <= MAX_RESPONSE) else { return Some(Err(())) };
        raw = &raw[end + 2..];
        if size == 0 { return Some(Ok(out)); }
        if raw.len() < size + 2 { return None; }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

fn odd() -> Trouble { Trouble::Refused("it sent something unreadable".into()) }

/// The finished response once enough has arrived. `closed` means the other side has nothing more to say.
fn complete(raw: &[u8], closed: bool) -> Option<Result<Response, Trouble>> {
    let Some(end) = find(raw, b"\r\n\r\n") else { return closed.then(|| Err(odd())) };
    let head = String::from_utf8_lossy(&raw[..end]);
    let body = &raw[end + 4..];
    let mut lines = head.split("\r\n");
    let Some(status) = lines.next().filter(|l| l.starts_with("HTTP/1.")).and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse::<u16>().ok()) else { return Some(Err(odd())) };
    let (mut length, mut chunked) = (None, false);
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse::<usize>().ok(); }
        if name.eq_ignore_ascii_case("transfer-encoding") { chunked = value.to_ascii_lowercase().contains("chunked"); }
    }
    if chunked {
        return match unchunk(body) {
            Some(Ok(body)) => Some(Ok(Response { status, body, wait: None })),
            Some(Err(())) => Some(Err(odd())),
            None => closed.then(|| Err(odd())),
        };
    }
    match length {
        Some(n) if body.len() >= n => Some(Ok(Response { status, body: body[..n].to_vec(), wait: None })),
        Some(_) => closed.then(|| Err(odd())),
        None => closed.then(|| Ok(Response { status, body: body.to_vec(), wait: None })),
    }
}

/// Connects, sends the request, and passes on what arrives until `each` has had enough.
fn exchange(at: &Endpoint, version: &str, target: &str, body: Body, limit: Duration, stop: &AtomicBool, mut each: impl FnMut(&[u8], bool) -> bool) -> Result<(), Trouble> {
    let began = Instant::now();
    let mut conn = at.hosts.iter().find_map(|h| TcpStream::connect_timeout(&SocketAddr::new(*h, at.port), CONNECT).ok()).ok_or(Trouble::Unreachable)?;
    let _ = conn.set_read_timeout(Some(POLL));
    let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
    let (verb, kind, bytes) = body.parts();
    let head = format!("{verb} {target} HTTP/{version}\r\nHost: localhost:{}\r\nContent-Type: {kind}\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", at.port, bytes.len());
    conn.write_all(head.as_bytes()).and_then(|()| conn.write_all(bytes)).map_err(|_| Trouble::Unreachable)?;
    let mut part = [0u8; 16 * 1024];
    loop {
        // Hanging up is also what tells the model app to stop working on the answer.
        if stop.load(Ordering::Relaxed) { return Err(Trouble::Cancelled); }
        if began.elapsed() > limit { return Err(Trouble::TooSlow); }
        match conn.read(&mut part) {
            Ok(0) => { each(&[], true); return Ok(()); }
            Ok(n) => if each(&part[..n], false) { return Ok(()); },
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(_) => { each(&[], true); return Ok(()); }
        }
    }
}

pub fn here(at: &Endpoint, base: &str, path: &str, body: Body, limit: Duration, stop: &AtomicBool) -> Result<Response, Trouble> {
    let (mut raw, mut done) = (Vec::new(), None);
    exchange(at, "1.1", &format!("{base}{path}"), body, limit, stop, |bytes, closed| {
        raw.extend_from_slice(bytes);
        done = if raw.len() > MAX_RESPONSE { Some(Err(Trouble::Refused("its answer was far too long".into()))) } else { complete(&raw, closed) };
        done.is_some()
    })?;
    done.unwrap_or_else(|| Err(odd()))
}

/// For long jobs that report line by line. Asking with the older HTTP/1.0 keeps the lines whole.
pub fn lines(at: &Endpoint, path: &str, json: &str, limit: Duration, stop: &AtomicBool, mut each: impl FnMut(&[u8])) -> Result<u16, Trouble> {
    let (mut raw, mut status) = (Vec::new(), None);
    exchange(at, "1.0", path, Body::Json(json), limit, stop, |bytes, closed| {
        raw.extend_from_slice(bytes);
        if status.is_none() {
            let Some(end) = find(&raw, b"\r\n\r\n") else { return raw.len() > 64 * 1024 };
            status = String::from_utf8_lossy(&raw[..end]).split(' ').nth(1).and_then(|s| s.parse().ok());
            raw.drain(..end + 4);
        }
        while let Some(end) = raw.iter().position(|b| *b == b'\n') {
            each(&raw[..end]);
            raw.drain(..=end);
        }
        if closed && !raw.is_empty() { each(&raw); }
        raw.len() > MAX_RESPONSE
    })?;
    status.ok_or_else(odd)
}

// ---- online: Windows' own HTTPS --------------------------------------------------------------

struct Handle(*mut std::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) { if !self.0.is_null() { unsafe { let _ = WinHttpCloseHandle(self.0); } } }
}

fn made(h: *mut std::ffi::c_void) -> Result<Handle, Trouble> { if h.is_null() { Err(Trouble::Unreachable) } else { Ok(Handle(h)) } }

/// The headers that go with the key. A key never goes over a connection that isn't encrypted.
fn headers(site: &Site, kind: &str, key: Option<&Key>) -> String {
    let mut h = format!("Content-Type: {kind}\r\nAccept: application/json\r\n");
    if site.dialect == Dialect::Claude { h += "anthropic-version: 2026-10-21\r\nanthropic-beta: server-side-fallback-2026-07-01\r\n"; }
    if let Some(key) = key.filter(|_| site.secure) {
        h += &match site.dialect { Dialect::Claude => format!("x-api-key: {}\r\n", key.reveal()), Dialect::OpenAi => format!("Authorization: Bearer {}\r\n", key.reveal()) };
    }
    h
}

unsafe fn request(site: &Site, path: &str, verb: &str, headers: &str, bytes: &[u8], limit: Duration) -> Result<Response, Trouble> {
    let problem = |e: windows::core::Error| match e.code().0 as u32 & 0xFFFF {
        ERROR_WINHTTP_TIMEOUT => Trouble::TooSlow,
        ERROR_WINHTTP_SECURE_FAILURE => Trouble::Refused("its security certificate isn't valid".into()),
        _ => Trouble::Unreachable,
    };
    let session = made(WinHttpOpen(w!("Deskling"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
    let _ = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&(WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3).to_ne_bytes()));
    WinHttpSetTimeouts(session.0, 8000, 8000, 30_000, limit.as_millis() as i32).map_err(problem)?;
    let conn = made(WinHttpConnect(session.0, &HSTRING::from(site.host.as_str()), site.port, 0))?;
    let flags = if site.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
    let req = made(WinHttpOpenRequest(conn.0, &HSTRING::from(verb), &HSTRING::from(format!("{}{path}", site.base)), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags))?;
    // No redirects, so a key can't be carried off to another address. No cookies and no Windows sign-in either.
    WinHttpSetOption(Some(req.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&(WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION).to_ne_bytes())).map_err(problem)?;
    let mut wide: Vec<u16> = headers.encode_utf16().collect();
    let added = WinHttpAddRequestHeaders(req.0, &wide, 0x2000_0000);      // WINHTTP_ADDREQ_FLAG_ADD
    wide.fill(0);
    added.map_err(problem)?;
    WinHttpSendRequest(req.0, None, (!bytes.is_empty()).then_some(bytes.as_ptr().cast()), bytes.len() as u32, bytes.len() as u32, 0).map_err(problem)?;
    WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(problem)?;
    let (mut status, mut size) = (0u32, 4u32);
    WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some((&mut status as *mut u32).cast()), &mut size, std::ptr::null_mut()).map_err(problem)?;
    let (mut text, mut bytes) = ([0u16; 16], 32u32);
    let wait = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_RETRY_AFTER, PCWSTR::null(), Some(text.as_mut_ptr().cast()), &mut bytes, std::ptr::null_mut()).ok()
        .and_then(|()| String::from_utf16_lossy(&text[..(bytes as usize / 2).min(16)]).trim().parse::<f32>().ok()).filter(|s| s.is_finite() && *s >= 0.0).map(|s| s.ceil() as u32);
    let (mut body, mut part) = (Vec::new(), vec![0u8; 32 * 1024]);
    loop {
        let mut got = 0u32;
        WinHttpReadData(req.0, part.as_mut_ptr().cast(), part.len() as u32, &mut got).map_err(problem)?;
        if got == 0 { return Ok(Response { status: status as u16, body, wait }); }
        body.extend_from_slice(&part[..got as usize]);
        if body.len() > MAX_RESPONSE { return Err(Trouble::Refused("its answer was far too long".into())); }
    }
}

fn away(site: &Site, path: &str, body: Body, key: Option<&Key>, limit: Duration, stop: &AtomicBool) -> Result<Response, Trouble> {
    let (verb, kind, bytes) = body.parts();
    let (site, path, bytes, headers) = (site.clone(), path.to_string(), bytes.to_vec(), crate::accounts::Secret(headers(site, &kind, key)));
    let (tell, done) = channel();
    std::thread::spawn(move || { let _ = tell.send(unsafe { request(&site, &path, verb, &headers.0, &bytes, limit) }); });
    let began = Instant::now();
    let r = loop {
        if stop.load(Ordering::Relaxed) { return Err(Trouble::Cancelled); }
        if began.elapsed() > limit { return Err(Trouble::TooSlow); }
        match done.recv_timeout(POLL) {
            Ok(r) => break r?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(Trouble::Unreachable),
        }
    };
    if (300..400).contains(&r.status) { return Err(Trouble::Refused("it pointed to another address, which isn't followed".into())); }
    Ok(r)
}

// ---- pictures travel as text -------------------------------------------------------------------

pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 { out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' }); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_pc_is_a_local_address() {
        assert_eq!(Endpoint::parse("localhost:11434").unwrap().port, 11434);
        let e = Endpoint::parse(" http://127.0.0.1:1234/v1/ ").unwrap();
        assert_eq!((e.port, e.base.as_str()), (1234, "/v1"));
        assert_eq!(Endpoint::parse("[::1]:8080/api/v1/chat/completions").unwrap().base, "/api/v1");
        for bad in ["", "example.com", "http://192.168.1.5:11434", "https://localhost:1", "http://localhost@evil.com", "localhost.evil.com:80", "127.0.0.1.evil.com",
                    "10.0.0.1:80", "0.0.0.0:80", "localhost:99999", "localhost:80/a b", "localhost:80/v1\r\nX: y", "file:///c:/x", "héllo:80"] {
            assert_eq!(Endpoint::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn online_addresses_are_encrypted_or_at_home() {
        let s = Site::parse(" https://API.Example.com/openai/v1/ ").unwrap();
        assert_eq!((s.host.as_str(), s.port, s.base.as_str(), s.secure), ("api.example.com", 443, "/openai/v1", true));
        assert!(Site::parse("my-server.example.org:8443").unwrap().secure, "without a prefix it's still encrypted");
        let home = Site::parse("http://192.168.1.5:11434").unwrap();
        assert_eq!((home.port, home.secure), (11434, false));
        for bad in ["", "http://api.example.com/v1", "http://8.8.8.8", "https://8.8.8.8", "https://user@evil.com", "https://localhost", "https://127.0.0.1", "ftp://a.b", "https://a b.com", "https://a.com/v1?x=1",
                    "https://a.com/\r\nX: y", "https://.com", "https://évil.com", "http://169.254.1.1"] {
            assert_eq!(Site::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_key_only_travels_encrypted_and_in_its_own_header() {
        let key = Key::new("sk-test-1234567890").unwrap();
        let mut s = Site::parse("https://a.com").unwrap();
        assert!(headers(&s, "x", Some(&key)).contains("Authorization: Bearer sk-test-1234567890\r\n"));
        s.dialect = Dialect::Claude;
        let h = headers(&s, "x", Some(&key));
        assert!(h.contains("x-api-key: sk-test-1234567890\r\n") && !h.contains("Bearer"));
        assert!(!headers(&Site::parse("http://192.168.1.5").unwrap(), "x", Some(&key)).contains("sk-test"));
    }

    #[test]
    fn base64_matches_the_standard() {
        for (raw, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] { assert_eq!(base64(raw.as_bytes()), want); }
        assert_eq!(base64(&[255, 254, 253]), "//79");
    }

    #[test]
    fn a_long_job_reports_line_by_line() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut part = [0; 4096];
            let _ = c.read(&mut part);
            for piece in ["HTTP/1.0 200 OK\r\nX: y\r", "\n\r\n{\"a\":", "1}\n{\"a\":2}\n", "{\"a\":3}"] {
                let _ = c.write_all(piece.as_bytes());
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut got = Vec::new();
        let status = lines(&Endpoint::local(port), "/api/pull", "{}", Duration::from_secs(5), &AtomicBool::new(false), |l| got.push(String::from_utf8_lossy(l).to_string()));
        assert_eq!((status, got), (Ok(200), vec!["{\"a\":1}".to_string(), "{\"a\":2}".into(), "{\"a\":3}".into()]));
    }
}
