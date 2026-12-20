use std::io::{self, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentLengthError {
    Invalid,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn has_header(&self, name: &str) -> bool {
        self.headers.iter().any(|(k, _)| k == name)
    }

    pub fn content_length(&self) -> Result<Option<usize>, ContentLengthError> {
        let mut found: Option<usize> = None;
        for (k, v) in &self.headers {
            if k != "content-length" {
                continue;
            }
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ContentLengthError::Invalid);
            }
            let parsed = v
                .parse::<usize>()
                .map_err(|_| ContentLengthError::Invalid)?;
            if let Some(prev) = found
                && prev != parsed
            {
                return Err(ContentLengthError::Invalid);
            }
            found = Some(parsed);
        }
        Ok(found)
    }

    pub fn is_json_content_type(&self) -> bool {
        let Some(raw) = self.header("content-type") else {
            return false;
        };
        let mut parts = raw.split(';');
        let Some(media) = parts.next() else {
            return false;
        };
        if !media.trim().eq_ignore_ascii_case("application/json") {
            return false;
        }
        for param in parts {
            let trimmed = param.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                return false;
            };
            let val = v.trim().trim_matches('"');
            if !k.trim().eq_ignore_ascii_case("charset") || !val.eq_ignore_ascii_case("utf-8") {
                return false;
            }
        }
        true
    }
}

#[derive(Debug)]
pub enum ReadHeadError {
    TimedOut,
    HeaderTooLarge,
    Closed,
    Io(io::Error),
}

pub fn read_head_within(
    stream: &mut TcpStream,
    max_header_bytes: usize,
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>), ReadHeadError> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];

    loop {
        if let Some(pos) = find_header_end(&buf) {
            let end = pos + 4;
            if end > max_header_bytes {
                return Err(ReadHeadError::HeaderTooLarge);
            }
            let early = buf.split_off(end);
            return Ok((buf, early));
        }
        if buf.len() >= max_header_bytes {
            return Err(ReadHeadError::HeaderTooLarge);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ReadHeadError::TimedOut);
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(ReadHeadError::Io)?;
        match stream.read(&mut chunk) {
            Ok(0) => return Err(ReadHeadError::Closed),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ReadHeadError::TimedOut);
            }
            Err(e) => return Err(ReadHeadError::Io(e)),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

const SINGLE_VALUE_SECURITY_HEADERS: &[&str] = &[
    "origin",
    "content-type",
    "content-encoding",
    "cf-connecting-ip",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(&'static str);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

pub fn parse_request(head: &[u8]) -> Result<HttpRequest, ParseError> {
    let text = std::str::from_utf8(head).map_err(|_| ParseError("request head not UTF-8"))?;
    let trimmed = text
        .strip_suffix("\r\n\r\n")
        .ok_or(ParseError("missing header terminator"))?;
    let mut lines = trimmed.split("\r\n");
    let first = lines.next().ok_or(ParseError("missing request line"))?;
    let mut parts = first.split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ParseError("malformed request line"));
    };
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || path.is_empty()
        || !path.starts_with('/')
        || path.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(ParseError("invalid request target"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ParseError("unsupported HTTP version"));
    }

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            return Err(ParseError("unexpected empty header line"));
        }
        let (name, val) = line.split_once(':').ok_or(ParseError("malformed header"))?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(ParseError("invalid header name"));
        }
        if val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(ParseError("invalid header value"));
        }
        let lower = name.to_ascii_lowercase();
        if SINGLE_VALUE_SECURITY_HEADERS.contains(&lower.as_str())
            && headers.iter().any(|(existing, _)| existing == &lower)
        {
            return Err(ParseError("duplicate security-sensitive header"));
        }
        headers.push((lower, val.trim().to_owned()));
    }

    Ok(HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
    })
}

#[derive(Debug)]
pub enum ReadBodyError {
    TimedOut,
    Incomplete,
    Io(io::Error),
}

pub fn read_body_within(
    stream: &mut TcpStream,
    early: Vec<u8>,
    content_length: usize,
    timeout: Duration,
) -> Result<Vec<u8>, ReadBodyError> {
    let deadline = Instant::now() + timeout;
    // Cap initial allocation so a client claiming a large Content-Length and dropping cannot spike RAM.
    let mut body = Vec::with_capacity(content_length.min(64 * 1024));
    let take_early = early.len().min(content_length);
    body.extend_from_slice(&early[..take_early]);

    let mut chunk = [0u8; 16 * 1024];
    while body.len() < content_length {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ReadBodyError::TimedOut);
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(ReadBodyError::Io)?;
        let want = (content_length - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => return Err(ReadBodyError::Incomplete),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ReadBodyError::TimedOut);
            }
            Err(e) => return Err(ReadBodyError::Io(e)),
        }
    }

    Ok(body)
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub extra_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn json(status: u16, reason: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            reason,
            extra_headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             X-Content-Type-Options: nosniff\r\n\
             Cache-Control: no-store\r\n\
             Content-Security-Policy: default-src 'none'\r\n\
             X-Frame-Options: DENY\r\n\
             Connection: close\r\n",
            self.status,
            self.reason,
            self.body.len(),
        );
        for (k, v) in &self.extra_headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(&self.body);
        out
    }
}

pub fn write_response(stream: &mut TcpStream, resp: &HttpResponse, timeout: Duration) {
    let bytes = resp.to_bytes();
    let _ = stream.set_write_timeout(Some(timeout));
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    // Drain any buffered unread client bytes briefly before closing so peers
    // (especially on Windows/Winsock) do not receive a TCP RST that discards
    // the response before they finish reading it.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut drain = [0u8; 1024];
    let mut drained = 0usize;
    while drained < 16 * 1024 {
        match stream.read(&mut drain) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

pub fn write_response_nonblocking(stream: &mut TcpStream, bytes: &[u8]) {
    let _ = stream.set_nonblocking(true);
    let mut written = 0;
    while written < bytes.len() {
        match stream.write(&bytes[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = stream.shutdown(Shutdown::Write);
    let mut drain = [0u8; 1024];
    let mut drained = 0usize;
    while drained < 16 * 1024 {
        match stream.read(&mut drain) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_request_and_headers() {
        let raw = b"POST /api/v1/reports HTTP/1.1\r\nHost: myth.beaz.dev\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 42\r\n\r\n";
        let req = parse_request(raw).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/v1/reports");
        assert!(req.is_json_content_type());
        assert_eq!(req.content_length(), Ok(Some(42)));
    }

    #[test]
    fn rejects_conflicting_content_lengths() {
        let raw =
            b"POST /api/v1/reports HTTP/1.1\r\nContent-Length: 10\r\nContent-Length: 20\r\n\r\n";
        let req = parse_request(raw).unwrap();
        assert_eq!(req.content_length(), Err(ContentLengthError::Invalid));
    }

    #[test]
    fn rejects_non_json_content_type() {
        let raw = b"POST /api/v1/reports HTTP/1.1\r\nContent-Type: text/plain\r\n\r\n";
        let req = parse_request(raw).unwrap();
        assert!(!req.is_json_content_type());
    }

    #[test]
    fn rejects_duplicate_security_sensitive_headers() {
        for raw in [
            &b"POST /api/v1/reports HTTP/1.1\r\nOrigin: https://app.example\r\nOrigin: https://evil.example\r\n\r\n"[..],
            &b"POST /api/v1/reports HTTP/1.1\r\nOrigin: https://app.example\r\norigin: https://app.example\r\n\r\n"[..],
            &b"POST /api/v1/reports HTTP/1.1\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\n\r\n"[..],
            &b"POST /api/v1/reports HTTP/1.1\r\nContent-Encoding: gzip\r\nContent-Encoding: identity\r\n\r\n"[..],
            &b"POST /api/v1/reports HTTP/1.1\r\nCF-Connecting-IP: 198.51.100.1\r\nCF-Connecting-IP: 198.51.100.2\r\n\r\n"[..],
        ] {
            assert!(parse_request(raw).is_err());
        }
    }
}
