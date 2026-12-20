use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mandrake_common::plugin_registry::{is_disallowed_ssrf_ip, is_loopback_host, parse_http_url};
use ureq::unversioned::transport::time::Duration as UreqDuration;
use ureq::unversioned::transport::{
    ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};

use crate::bagrada_api::http::SsrfSafeResolver;
use crate::updater::CURRENT_VERSION;

pub const MAX_WS_PAYLOAD_BYTES: usize = 256 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_READ_TIMEOUT: Duration = Duration::from_millis(25);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xa;

pub const CLOSE_NORMAL: u16 = 1000;

static WS_RNG_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    InvalidUrl(String),
    InsecureScheme(String),
    SsrfBlocked(String),
    HttpRejected { status: u16, reason: String },
    Handshake(String),
    Protocol(String),
    TooLarge,
    Io(String),
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg)
            | Self::InsecureScheme(msg)
            | Self::SsrfBlocked(msg)
            | Self::Handshake(msg)
            | Self::Protocol(msg)
            | Self::Io(msg) => f.write_str(msg),
            Self::HttpRejected { status, reason } => match status {
                404 => write!(
                    f,
                    "This Bagrada room does not have API v1 WebSocket access enabled (HTTP 404)."
                ),
                429 => write!(
                    f,
                    "Too many WebSocket connections to this Bagrada room (HTTP 429)."
                ),
                _ => write!(
                    f,
                    "Bagrada room rejected WebSocket upgrade (HTTP {status}: {reason})."
                ),
            },
            Self::TooLarge => write!(
                f,
                "Incoming WebSocket message exceeded {} byte safety cap.",
                MAX_WS_PAYLOAD_BYTES
            ),
        }
    }
}

impl std::error::Error for WsError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedWsUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

impl ParsedWsUrl {
    fn to_http_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let default_port = if self.tls { 443 } else { 80 };
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default_port {
            format!("{scheme}://{host_part}{}", self.path_and_query)
        } else {
            format!(
                "{scheme}://{host_part}:{}{}",
                self.port, self.path_and_query
            )
        }
    }
}

pub fn parse_and_validate_ws_url(raw: &str, allow_loopback: bool) -> Result<ParsedWsUrl, WsError> {
    let trimmed = raw.trim();
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(WsError::InvalidUrl(format!(
            "Invalid Bagrada WebSocket URL `{trimmed}`."
        )));
    };
    let tls = match scheme_raw.to_ascii_lowercase().as_str() {
        "wss" => true,
        "ws" => false,
        _ => {
            return Err(WsError::InvalidUrl(format!(
                "Unsupported WebSocket URL scheme in `{trimmed}`."
            )));
        }
    };
    let synthetic = format!("{}://{rest}", if tls { "https" } else { "http" });
    let parsed = parse_http_url(&synthetic)
        .map_err(|e| WsError::InvalidUrl(format!("Invalid Bagrada WebSocket URL: {e}")))?;
    let host_is_loopback = is_loopback_host(&parsed.host);

    if !tls && !(allow_loopback && host_is_loopback) {
        return Err(WsError::InsecureScheme(
            "Refused insecure ws:// Bagrada room URL (wss:// is required).".to_owned(),
        ));
    }
    if host_is_loopback && !allow_loopback {
        return Err(WsError::SsrfBlocked(format!(
            "Refused connection to private or loopback WebSocket host `{}`.",
            parsed.host
        )));
    }
    if let Ok(ip) = parsed.host.parse::<IpAddr>()
        && !(allow_loopback && ip.is_loopback())
        && is_disallowed_ssrf_ip(ip)
    {
        return Err(WsError::SsrfBlocked(format!(
            "Refused connection to private or reserved WebSocket address `{ip}`."
        )));
    }

    Ok(ParsedWsUrl {
        tls,
        host: parsed.host,
        port: parsed.port,
        path_and_query: parsed.path_and_query,
    })
}

pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn base64_encode(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn websocket_accept_key(sec_key: &str) -> String {
    let mut buf = Vec::with_capacity(sec_key.len() + WS_GUID.len());
    buf.extend_from_slice(sec_key.trim().as_bytes());
    buf.extend_from_slice(WS_GUID);
    base64_encode(&sha1_digest(&buf))
}

fn next_random_u64() -> u64 {
    let seq = WS_RNG_SEQ.fetch_add(1, Ordering::Relaxed);
    RandomState::new().hash_one((std::process::id(), seq, Instant::now()))
}

fn generate_sec_websocket_key() -> String {
    let mut nonce = [0u8; 16];
    nonce[..8].copy_from_slice(&next_random_u64().to_le_bytes());
    nonce[8..].copy_from_slice(&next_random_u64().to_le_bytes());
    base64_encode(&nonce)
}

fn next_frame_mask() -> [u8; 4] {
    let v = next_random_u64() as u32;
    let non_zero = if v == 0 { 0xa55a_3c96 } else { v };
    non_zero.to_le_bytes()
}

pub fn encode_client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (opcode & 0x0f));
    match payload.len() {
        n if n < 126 => out.push(0x80 | (n as u8)),
        n if n <= 0xffff => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    out
}

type TakeoverSlot = Arc<Mutex<Option<Box<dyn Transport>>>>;

#[derive(Debug)]
struct WsTakeoverConnector {
    slot: TakeoverSlot,
}

impl Connector<Box<dyn Transport>> for WsTakeoverConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        _details: &ConnectionDetails,
        chained: Option<Box<dyn Transport>>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = chained;
        }
        Err(ureq::Error::Io(io::Error::new(
            io::ErrorKind::Interrupted,
            "ws_takeover",
        )))
    }
}

fn dial_ureq_transport(
    parsed: &ParsedWsUrl,
    allow_loopback_ip: bool,
) -> Result<Box<dyn Transport>, WsError> {
    let slot: TakeoverSlot = Arc::new(Mutex::new(None));
    let config = ureq::Agent::config_builder()
        .https_only(parsed.tls)
        .max_redirects(0)
        .timeout_connect(Some(HANDSHAKE_TIMEOUT))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build();
    let connector = DefaultConnector::default().chain(WsTakeoverConnector {
        slot: Arc::clone(&slot),
    });
    let agent =
        ureq::Agent::with_parts(config, connector, SsrfSafeResolver::new(allow_loopback_ip));
    let http_url = parsed.to_http_url();
    let call_res = agent.get(&http_url).call();

    if let Ok(mut guard) = slot.lock()
        && let Some(transport) = guard.take()
    {
        return Ok(transport);
    }

    match call_res {
        Ok(_) => Err(WsError::Handshake(
            "Unexpected HTTP response during WebSocket transport dial.".to_owned(),
        )),
        Err(ureq::Error::Io(ref io_err)) if io_err.kind() == io::ErrorKind::PermissionDenied => {
            Err(WsError::SsrfBlocked(io_err.to_string()))
        }
        Err(err) => Err(WsError::Io(format!(
            "Failed to connect to Bagrada room `{}:{}`: {err}",
            parsed.host, parsed.port
        ))),
    }
}

fn is_ureq_timeout(err: &ureq::Error) -> bool {
    match err {
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(io_err) => matches!(
            io_err.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ),
        _ => false,
    }
}

fn transport_write_all(
    transport: &mut dyn Transport,
    mut bytes: &[u8],
    timeout_dur: Duration,
) -> Result<(), ureq::Error> {
    while !bytes.is_empty() {
        let out = transport.buffers().output();
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        let timeout = NextTimeout {
            after: UreqDuration::from(timeout_dur),
            reason: ureq::Timeout::PerWrite,
            ..NextTimeout::default()
        };
        transport.transmit_output(n, timeout)?;
        bytes = &bytes[n..];
    }
    Ok(())
}

fn transport_read_some(
    transport: &mut dyn Transport,
    dst: &mut [u8],
    timeout_dur: Duration,
) -> Result<usize, ureq::Error> {
    let timeout = NextTimeout {
        after: UreqDuration::from(timeout_dur),
        reason: ureq::Timeout::PerRead,
        ..NextTimeout::default()
    };
    let made_progress = transport.maybe_await_input(timeout)?;
    let input = transport.buffers().input();
    if input.is_empty() && !made_progress {
        return Ok(0);
    }
    let n = dst.len().min(input.len());
    dst[..n].copy_from_slice(&input[..n]);
    transport.buffers().input_consume(n);
    Ok(n)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsIncoming {
    Text(String),
    Closed(Option<u16>),
}

enum RawDecodedFrame {
    TextFragment { fin: bool, payload: Vec<u8> },
    Continuation { fin: bool, payload: Vec<u8> },
    Ping(Vec<u8>),
    Pong,
    Close(Option<u16>),
}

pub struct WsClient {
    transport: Box<dyn Transport>,
    rx_buf: Vec<u8>,
    frag_buf: Option<Vec<u8>>,
    close_sent: bool,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn header_contains_token(value: &str, wanted: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(wanted))
}

impl WsClient {
    pub fn connect(raw_url: &str, allow_loopback: bool) -> Result<Self, WsError> {
        let parsed = parse_and_validate_ws_url(raw_url, allow_loopback)?;
        let allow_loopback_ip = allow_loopback && is_loopback_host(&parsed.host);
        let mut transport = dial_ureq_transport(&parsed, allow_loopback_ip)?;

        let sec_key = generate_sec_websocket_key();
        let default_port = if parsed.tls { 443 } else { 80 };
        let bracketed_host = if parsed.host.contains(':') {
            format!("[{}]", parsed.host)
        } else {
            parsed.host.clone()
        };
        let host_header = if parsed.port == default_port {
            bracketed_host
        } else {
            format!("{bracketed_host}:{}", parsed.port)
        };
        let req = format!(
            "GET {} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {sec_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             User-Agent: mandrake-launcher/{CURRENT_VERSION}\r\n\
             \r\n",
            parsed.path_and_query
        );
        transport_write_all(&mut *transport, req.as_bytes(), WRITE_TIMEOUT)
            .map_err(|e| WsError::Handshake(format!("WebSocket upgrade send failed: {e}")))?;

        let mut resp_buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 1024];
        let handshake_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let header_end = loop {
            if let Some(end) = find_header_end(&resp_buf) {
                break end;
            }
            if resp_buf.len() >= MAX_HTTP_HEADER_BYTES {
                return Err(WsError::Handshake(
                    "WebSocket HTTP upgrade response headers exceeded 16 KiB.".to_owned(),
                ));
            }
            let now = Instant::now();
            if now >= handshake_deadline {
                return Err(WsError::Handshake(
                    "Timed out waiting for WebSocket HTTP upgrade response.".to_owned(),
                ));
            }
            let remaining = handshake_deadline.saturating_duration_since(now);
            match transport_read_some(&mut *transport, &mut chunk, remaining) {
                Ok(0) => {
                    return Err(WsError::Handshake(
                        "Connection closed before WebSocket HTTP upgrade completed.".to_owned(),
                    ));
                }
                Ok(n) => resp_buf.extend_from_slice(&chunk[..n]),
                Err(ureq::Error::Io(ref e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(WsError::Handshake(format!(
                        "WebSocket upgrade read failed: {e}"
                    )));
                }
            }
        };

        let header_text = std::str::from_utf8(&resp_buf[..header_end]).map_err(|_| {
            WsError::Handshake("WebSocket HTTP upgrade headers were not valid UTF-8.".to_owned())
        })?;
        let mut lines = header_text.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let mut status_parts = status_line.splitn(3, ' ');
        let http_ver = status_parts.next().unwrap_or("");
        let status_code = status_parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| {
                WsError::Handshake(format!(
                    "Malformed HTTP upgrade status line `{status_line}`."
                ))
            })?;
        let reason = status_parts.next().unwrap_or("").trim().to_owned();
        if !http_ver.starts_with("HTTP/1.") {
            return Err(WsError::Handshake(format!(
                "Unexpected HTTP version in `{status_line}`."
            )));
        }
        if status_code != 101 {
            return Err(WsError::HttpRejected {
                status: status_code,
                reason,
            });
        }

        let mut saw_upgrade = false;
        let mut saw_connection = false;
        let mut accept_val: Option<&str> = None;
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let Some((name, val)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            let val = val.trim();
            if name.eq_ignore_ascii_case("Upgrade") && header_contains_token(val, "websocket") {
                saw_upgrade = true;
            } else if name.eq_ignore_ascii_case("Connection")
                && header_contains_token(val, "Upgrade")
            {
                saw_connection = true;
            } else if name.eq_ignore_ascii_case("Sec-WebSocket-Accept") {
                accept_val = Some(val);
            }
        }

        if !saw_upgrade || !saw_connection {
            return Err(WsError::Handshake(
                "WebSocket HTTP 101 response missed Upgrade or Connection header.".to_owned(),
            ));
        }
        let expected_accept = websocket_accept_key(&sec_key);
        if accept_val != Some(expected_accept.as_str()) {
            return Err(WsError::Handshake(
                "WebSocket Sec-WebSocket-Accept verification failed.".to_owned(),
            ));
        }

        let leftover = resp_buf[header_end..].to_vec();

        Ok(Self {
            transport,
            rx_buf: leftover,
            frag_buf: None,
            close_sent: false,
        })
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        let frame = encode_client_frame(OP_TEXT, text.as_bytes(), next_frame_mask());
        transport_write_all(&mut *self.transport, &frame, WRITE_TIMEOUT)
            .map_err(|e| WsError::Io(format!("WebSocket write failed: {e}")))
    }

    fn send_pong(&mut self, payload: &[u8]) -> Result<(), WsError> {
        let capped = &payload[..payload.len().min(125)];
        let frame = encode_client_frame(OP_PONG, capped, next_frame_mask());
        transport_write_all(&mut *self.transport, &frame, WRITE_TIMEOUT)
            .map_err(|e| WsError::Io(format!("WebSocket pong write failed: {e}")))
    }

    pub fn close(&mut self) -> Result<(), WsError> {
        if self.close_sent {
            return Ok(());
        }
        self.close_sent = true;
        let payload = CLOSE_NORMAL.to_be_bytes();
        let frame = encode_client_frame(OP_CLOSE, &payload, next_frame_mask());
        transport_write_all(&mut *self.transport, &frame, WRITE_TIMEOUT)
            .map_err(|e| WsError::Io(format!("WebSocket close write failed: {e}")))
    }

    fn try_decode_one_frame(&mut self) -> Result<Option<RawDecodedFrame>, WsError> {
        let b = &self.rx_buf;
        if b.len() < 2 {
            return Ok(None);
        }
        let fin = (b[0] & 0x80) != 0;
        if (b[0] & 0x70) != 0 {
            return Err(WsError::Protocol(
                "WebSocket server set unsupported RSV bits.".to_owned(),
            ));
        }
        let opcode = b[0] & 0x0f;
        let masked = (b[1] & 0x80) != 0;
        if masked {
            return Err(WsError::Protocol(
                "Received masked WebSocket frame from server.".to_owned(),
            ));
        }
        let (len_u64, header_len) = match b[1] & 0x7f {
            126 => {
                if b.len() < 4 {
                    return Ok(None);
                }
                (u64::from(u16::from_be_bytes([b[2], b[3]])), 4usize)
            }
            127 => {
                if b.len() < 10 {
                    return Ok(None);
                }
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&b[2..10]);
                (u64::from_be_bytes(arr), 10usize)
            }
            n => (u64::from(n), 2usize),
        };
        let is_control = (opcode & 0x08) != 0;
        if is_control && (!fin || len_u64 > 125) {
            return Err(WsError::Protocol(
                "Invalid fragmented or oversized WebSocket control frame.".to_owned(),
            ));
        }
        if len_u64 > MAX_WS_PAYLOAD_BYTES as u64 {
            return Err(WsError::TooLarge);
        }
        let payload_len = len_u64 as usize;
        if b.len() < header_len + payload_len {
            return Ok(None);
        }
        let payload = b[header_len..header_len + payload_len].to_vec();
        self.rx_buf.drain(..header_len + payload_len);

        match opcode {
            OP_TEXT => Ok(Some(RawDecodedFrame::TextFragment { fin, payload })),
            OP_CONTINUATION => Ok(Some(RawDecodedFrame::Continuation { fin, payload })),
            OP_PING => Ok(Some(RawDecodedFrame::Ping(payload))),
            OP_PONG => Ok(Some(RawDecodedFrame::Pong)),
            OP_CLOSE => match payload.len() {
                0 => Ok(Some(RawDecodedFrame::Close(None))),
                1 => Err(WsError::Protocol(
                    "Invalid 1-byte WebSocket Close payload.".to_owned(),
                )),
                _ => Ok(Some(RawDecodedFrame::Close(Some(u16::from_be_bytes([
                    payload[0], payload[1],
                ]))))),
            },
            other => Err(WsError::Protocol(format!(
                "Unsupported WebSocket frame opcode 0x{other:x}."
            ))),
        }
    }

    fn drain_buffered_incoming(&mut self) -> Result<Option<WsIncoming>, WsError> {
        while let Some(frame) = self.try_decode_one_frame()? {
            match frame {
                RawDecodedFrame::Ping(payload) => {
                    self.send_pong(&payload)?;
                }
                RawDecodedFrame::Pong => {}
                RawDecodedFrame::Close(code) => {
                    let _ = self.close();
                    return Ok(Some(WsIncoming::Closed(code)));
                }
                RawDecodedFrame::TextFragment { fin, payload } => {
                    if self.frag_buf.is_some() {
                        return Err(WsError::Protocol(
                            "Received new WebSocket text frame before fragmented message completed."
                                .to_owned(),
                        ));
                    }
                    if fin {
                        let text = String::from_utf8(payload).map_err(|_| {
                            WsError::Protocol(
                                "WebSocket text frame was not valid UTF-8.".to_owned(),
                            )
                        })?;
                        return Ok(Some(WsIncoming::Text(text)));
                    }
                    self.frag_buf = Some(payload);
                }
                RawDecodedFrame::Continuation { fin, payload } => {
                    let Some(mut acc) = self.frag_buf.take() else {
                        return Err(WsError::Protocol(
                            "Received WebSocket continuation frame without an active fragmented message."
                                .to_owned(),
                        ));
                    };
                    if acc.len().saturating_add(payload.len()) > MAX_WS_PAYLOAD_BYTES {
                        return Err(WsError::TooLarge);
                    }
                    acc.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(acc).map_err(|_| {
                            WsError::Protocol(
                                "Fragmented WebSocket text message was not valid UTF-8.".to_owned(),
                            )
                        })?;
                        return Ok(Some(WsIncoming::Text(text)));
                    }
                    self.frag_buf = Some(acc);
                }
            }
        }
        Ok(None)
    }

    pub fn poll_event(&mut self) -> Result<Option<WsIncoming>, WsError> {
        if let Some(ready) = self.drain_buffered_incoming()? {
            return Ok(Some(ready));
        }
        let mut chunk = [0u8; 8192];
        loop {
            match transport_read_some(&mut *self.transport, &mut chunk, POLL_READ_TIMEOUT) {
                Ok(0) => return Ok(Some(WsIncoming::Closed(None))),
                Ok(n) => {
                    if self.rx_buf.len().saturating_add(n) > MAX_WS_PAYLOAD_BYTES + 64 {
                        return Err(WsError::TooLarge);
                    }
                    self.rx_buf.extend_from_slice(&chunk[..n]);
                    return self.drain_buffered_incoming();
                }
                Err(ureq::Error::Io(ref e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(ref e) if is_ureq_timeout(e) => return Ok(None),
                Err(e) => return Err(WsError::Io(format!("WebSocket read failed: {e}"))),
            }
        }
    }
}
