use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure};

use crate::site::Reply;

pub const MAX_HEAD: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn has_token(&self, name: &str, token: &str) -> bool {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .flat_map(|(_, v)| v.split(','))
            .any(|t| t.trim().eq_ignore_ascii_case(token))
    }
}

pub fn is_http_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

pub fn is_http_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_http_tchar)
}

pub fn parse_request(head: &[u8]) -> anyhow::Result<Request> {
    ensure!(!head.contains(&0), "nul byte in request");
    let text = std::str::from_utf8(head).map_err(|_| anyhow!("not text"))?;
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    ensure!(
        !first.contains(['\r', '\n']) && !first.bytes().any(|b| b < 0x20 || b == 0x7f),
        "control character in request line"
    );
    let mut parts = first.split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        bail!("invalid request line");
    };
    ensure!(is_http_token(method), "invalid request method");
    ensure!(!path.is_empty(), "empty request path");
    ensure!(
        version.starts_with("HTTP/1.")
            && version.len() == 8
            && version.as_bytes()[7].is_ascii_digit(),
        "invalid HTTP version"
    );
    let mut headers = Vec::new();
    let mut ended = false;
    for l in lines {
        ensure!(!l.contains(['\r', '\n']), "bare CR or LF in headers");
        if l.is_empty() {
            ended = true;
            continue;
        }
        ensure!(!ended, "unexpected line after header terminator");
        let (n, v) = l
            .split_once(':')
            .ok_or_else(|| anyhow!("malformed header"))?;
        ensure!(is_http_token(n), "invalid header name");
        ensure!(
            !v.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f),
            "control character in header value"
        );
        headers.push((n.to_ascii_lowercase(), v.trim().to_string()));
    }
    Ok(Request {
        method: method.to_string(),
        path: path.to_string(),
        headers,
    })
}

pub fn read_head_within(s: &mut TcpStream, limit: Duration) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let deadline = Instant::now() + limit;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Ok((buf, rest));
        }
        ensure!(buf.len() <= MAX_HEAD, "a head over {MAX_HEAD} bytes");
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no whole head in {limit:?}"),
            )
            .into());
        }
        s.set_read_timeout(Some(left))?;
        let n = s.read(&mut chunk)?;
        ensure!(n > 0, "closed in the handshake");
        buf.extend_from_slice(&chunk[..n]);
    }
}

pub fn plain_bytes(status: &str, extra: &str, body: &str, kind: &str, head_only: bool) -> Vec<u8> {
    let sent = if head_only { "" } else { body };
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{sent}",
        body.len()
    )
    .into_bytes()
}

pub fn write_reply(stream: &mut TcpStream, reply: &Reply, head_only: bool) -> io::Result<()> {
    match reply {
        Reply::Bytes { head, body } => {
            stream.write_all(head)?;
            if !head_only {
                stream.write_all(body)?;
            }
            Ok(())
        }
        Reply::File { head, path } => {
            stream.write_all(head)?;
            if !head_only {
                let mut f = File::open(path)?;
                io::copy(&mut f, stream)?;
            }
            Ok(())
        }
        Reply::Part {
            head,
            path,
            start,
            len,
        } => {
            stream.write_all(head)?;
            if !head_only {
                let mut f = File::open(path)?;
                f.seek(io::SeekFrom::Start(*start))?;
                io::copy(&mut f.take(*len), stream)?;
            }
            Ok(())
        }
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub struct SemaphoreSlot<'a>(&'a AtomicUsize);

impl<'a> SemaphoreSlot<'a> {
    pub fn try_acquire(counter: &'a AtomicUsize, max: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(counter))
    }
}

impl Drop for SemaphoreSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct OwnedSemaphoreSlot(Arc<AtomicUsize>);

impl OwnedSemaphoreSlot {
    pub fn try_acquire(counter: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(counter)))
    }
}

impl Drop for OwnedSemaphoreSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
