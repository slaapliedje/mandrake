use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, Read};
use std::time::Duration;

use mandrake_common::plugin_registry::{
    DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES, MAX_PEER_PLUGIN_NAME_LEN,
};
#[cfg(not(target_arch = "wasm32"))]
use mandrake_common::plugin_registry::{
    is_protected_stock_archive_name, sanitize_peer_plugin_filename,
};

pub const M2PT_MAGIC: [u8; 4] = *b"M2PT";
pub const M2PT_VERSION: u8 = 1;
pub const M2PT_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
pub const M2PT_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
pub const M2PT_BODY_POLL_TIMEOUT: Duration = Duration::from_millis(500);
pub const M2PT_TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const M2PT_PEEK_GRACE: Duration = Duration::from_millis(500);
pub const M2PT_MAX_PENDING_PEEK_CONNS: usize = 32;
pub const M2PT_MAX_QUERY_CHECKSUMS: usize = 32;
pub const M2PT_MAX_OFFER_PLUGINS: usize = 32;
pub const M2PT_MAX_ERROR_LEN: usize = 256;
pub const M2PT_DEFAULT_MAX_CONCURRENT_UPLOADS: usize = 2;
pub const M2PT_MAX_CONCURRENT_HANDLERS: usize = 8;
pub const M2PT_DEFAULT_MAX_BYTES: u64 = DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES;
pub const M2PT_DEFAULT_MAX_UPLOAD_BYTES_PER_SEC: u64 = 16 * 1024 * 1024;
pub const M2PT_MAX_HASH_CACHE_ENTRIES: usize = 512;

#[cfg(not(target_arch = "wasm32"))]
pub(super) const CHUNK_SIZE: usize = 32 * 1024;

const OP_QUERY: u8 = 1;
const OP_FETCH: u8 = 2;

const STATUS_OFFER: u8 = 0;
const STATUS_FILE_DATA: u8 = 1;
const STATUS_ERROR: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PeerTransferErrorCode {
    PeerUploadsDisabled = 1,
    Busy = 2,
    NotFound = 3,
    NotAllowedStockOrPatch = 4,
    TooLarge = 5,
    BadRequest = 6,
    UnsupportedVersion = 7,
    IoError = 8,
}

impl PeerTransferErrorCode {
    #[cfg(not(target_arch = "wasm32"))]
    fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::PeerUploadsDisabled),
            2 => Some(Self::Busy),
            3 => Some(Self::NotFound),
            4 => Some(Self::NotAllowedStockOrPatch),
            5 => Some(Self::TooLarge),
            6 => Some(Self::BadRequest),
            7 => Some(Self::UnsupportedVersion),
            8 => Some(Self::IoError),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedPlugin {
    pub name: String,
    pub checksum: u32,
    pub size_bytes: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerRequest {
    Query { checksums: Vec<u32> },
    Fetch { checksum: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerResponse {
    Offer {
        plugins: Vec<OfferedPlugin>,
    },
    FileData {
        checksum: u32,
        size_bytes: u64,
        sha256: [u8; 32],
    },
    Error {
        code: PeerTransferErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerTransferError {
    UnsupportedHost,
    Remote {
        code: PeerTransferErrorCode,
        message: String,
    },
    Protocol(String),
    UnsafeFilename(String),
    ProtectedArchive(String),
    TooLarge {
        size_bytes: u64,
        max_bytes: u64,
    },
    Sha256Mismatch {
        expected: String,
        actual: String,
    },
    Cancelled,
    Io(String),
}

impl fmt::Display for PeerTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedHost => write!(f, "host does not support direct peer plugin transfer"),
            Self::Remote { code, message } => {
                if message.is_empty() {
                    write!(f, "host refused plugin transfer ({code:?})")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::Protocol(msg) => write!(f, "peer transfer protocol error: {msg}"),
            Self::UnsafeFilename(name) => write!(f, "refused unsafe plugin filename `{name}`"),
            Self::ProtectedArchive(name) => {
                write!(f, "refused protected stock or patch archive `{name}`")
            }
            Self::TooLarge {
                size_bytes,
                max_bytes,
            } => write!(
                f,
                "plugin size {size_bytes} bytes exceeds cap of {max_bytes} bytes"
            ),
            Self::Sha256Mismatch { expected, actual } => {
                write!(f, "SHA-256 mismatch: got {actual}, expected {expected}")
            }
            Self::Cancelled => write!(f, "cancelled"),
            Self::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for PeerTransferError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPluginServerConfig {
    pub allow_peer_uploads: bool,
    pub max_plugin_bytes: u64,
    pub max_concurrent_uploads: usize,
    pub max_upload_bytes_per_sec: u64,
}

impl Default for PeerPluginServerConfig {
    fn default() -> Self {
        Self {
            allow_peer_uploads: false,
            max_plugin_bytes: M2PT_DEFAULT_MAX_BYTES,
            max_concurrent_uploads: M2PT_DEFAULT_MAX_CONCURRENT_UPLOADS,
            max_upload_bytes_per_sec: M2PT_DEFAULT_MAX_UPLOAD_BYTES_PER_SEC,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchSummary {
    pub bytes_written: u64,
    pub sha256: [u8; 32],
}

pub fn encode_request(req: &PeerRequest) -> Result<Vec<u8>, PeerTransferError> {
    let mut out = Vec::with_capacity(6 + 1 + M2PT_MAX_QUERY_CHECKSUMS * 4);
    out.extend_from_slice(&M2PT_MAGIC);
    out.push(M2PT_VERSION);
    match req {
        PeerRequest::Query { checksums } => {
            if checksums.len() > M2PT_MAX_QUERY_CHECKSUMS {
                return Err(PeerTransferError::Protocol(format!(
                    "query count {} exceeds limit {}",
                    checksums.len(),
                    M2PT_MAX_QUERY_CHECKSUMS
                )));
            }
            out.push(OP_QUERY);
            out.push(checksums.len() as u8);
            for &c in checksums {
                out.extend_from_slice(&c.to_be_bytes());
            }
        }
        PeerRequest::Fetch { checksum } => {
            out.push(OP_FETCH);
            out.extend_from_slice(&checksum.to_be_bytes());
        }
    }
    Ok(out)
}

pub fn encode_response(resp: &PeerResponse) -> Result<Vec<u8>, PeerTransferError> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&M2PT_MAGIC);
    out.push(M2PT_VERSION);
    match resp {
        PeerResponse::Offer { plugins } => {
            if plugins.len() > M2PT_MAX_OFFER_PLUGINS {
                return Err(PeerTransferError::Protocol(format!(
                    "offer count {} exceeds limit {}",
                    plugins.len(),
                    M2PT_MAX_OFFER_PLUGINS
                )));
            }
            out.push(STATUS_OFFER);
            out.push(plugins.len() as u8);
            for p in plugins {
                let name_bytes = p.name.as_bytes();
                if name_bytes.is_empty() || name_bytes.len() > MAX_PEER_PLUGIN_NAME_LEN {
                    return Err(PeerTransferError::UnsafeFilename(p.name.clone()));
                }
                out.push(name_bytes.len() as u8);
                out.extend_from_slice(name_bytes);
                out.extend_from_slice(&p.checksum.to_be_bytes());
                out.extend_from_slice(&p.size_bytes.to_be_bytes());
                out.extend_from_slice(&p.sha256);
            }
        }
        PeerResponse::FileData {
            checksum,
            size_bytes,
            sha256,
        } => {
            out.push(STATUS_FILE_DATA);
            out.extend_from_slice(&checksum.to_be_bytes());
            out.extend_from_slice(&size_bytes.to_be_bytes());
            out.extend_from_slice(sha256);
        }
        PeerResponse::Error { code, message } => {
            out.push(STATUS_ERROR);
            out.push(*code as u8);
            let mut truncated = message.as_str();
            while truncated.len() > M2PT_MAX_ERROR_LEN {
                let last = truncated
                    .char_indices()
                    .next_back()
                    .map_or(0, |(idx, _)| idx);
                truncated = &truncated[..last];
            }
            out.extend_from_slice(&(truncated.len() as u16).to_be_bytes());
            out.extend_from_slice(truncated.as_bytes());
        }
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_response_head_or_unsupported<R: Read>(
    r: &mut R,
    head: &mut [u8; 6],
) -> Result<(), PeerTransferError> {
    let mut filled = 0;
    while filled < head.len() {
        match r.read(&mut head[filled..]) {
            Ok(0) => return Err(PeerTransferError::UnsupportedHost),
            Ok(n) => {
                filled += n;
                let magic_len = filled.min(M2PT_MAGIC.len());
                if head[..magic_len] != M2PT_MAGIC[..magic_len] {
                    return Err(PeerTransferError::UnsupportedHost);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(PeerTransferError::UnsupportedHost);
            }
            Err(e) => return Err(PeerTransferError::Io(e.to_string())),
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_request<R: Read>(r: &mut R) -> Result<PeerRequest, (PeerTransferErrorCode, String)> {
    let mut head = [0u8; 6];
    r.read_exact(&mut head).map_err(|e| {
        (
            PeerTransferErrorCode::BadRequest,
            format!("short header: {e}"),
        )
    })?;
    if head[..4] != M2PT_MAGIC {
        return Err((
            PeerTransferErrorCode::BadRequest,
            "invalid magic".to_owned(),
        ));
    }
    if head[4] != M2PT_VERSION {
        return Err((
            PeerTransferErrorCode::UnsupportedVersion,
            format!("unsupported M2PT version {}", head[4]),
        ));
    }
    match head[5] {
        OP_QUERY => {
            let mut count_buf = [0u8; 1];
            r.read_exact(&mut count_buf).map_err(|e| {
                (
                    PeerTransferErrorCode::BadRequest,
                    format!("short query: {e}"),
                )
            })?;
            let count = usize::from(count_buf[0]);
            if count == 0 || count > M2PT_MAX_QUERY_CHECKSUMS {
                return Err((
                    PeerTransferErrorCode::BadRequest,
                    format!("invalid query count {count}"),
                ));
            }
            let mut raw = vec![0u8; count * 4];
            r.read_exact(&mut raw).map_err(|e| {
                (
                    PeerTransferErrorCode::BadRequest,
                    format!("short checksums: {e}"),
                )
            })?;
            let (chunks, _) = raw.as_chunks::<4>();
            let checksums = chunks.iter().copied().map(u32::from_be_bytes).collect();
            Ok(PeerRequest::Query { checksums })
        }
        OP_FETCH => {
            let mut raw = [0u8; 4];
            r.read_exact(&mut raw).map_err(|e| {
                (
                    PeerTransferErrorCode::BadRequest,
                    format!("short fetch: {e}"),
                )
            })?;
            Ok(PeerRequest::Fetch {
                checksum: u32::from_be_bytes(raw),
            })
        }
        other => Err((
            PeerTransferErrorCode::BadRequest,
            format!("unknown opcode {other}"),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_response_header<R: Read>(r: &mut R) -> Result<PeerResponse, PeerTransferError> {
    let mut head = [0u8; 6];
    read_response_head_or_unsupported(r, &mut head)?;
    if head[..4] != M2PT_MAGIC {
        return Err(PeerTransferError::UnsupportedHost);
    }
    if head[4] != M2PT_VERSION {
        return Err(PeerTransferError::Protocol(format!(
            "unsupported M2PT version {}",
            head[4]
        )));
    }
    match head[5] {
        STATUS_OFFER => {
            let mut count_buf = [0u8; 1];
            r.read_exact(&mut count_buf)
                .map_err(|e| PeerTransferError::Protocol(format!("short offer count: {e}")))?;
            let count = usize::from(count_buf[0]);
            if count > M2PT_MAX_OFFER_PLUGINS {
                return Err(PeerTransferError::Protocol(format!(
                    "offer count {count} exceeds limit {M2PT_MAX_OFFER_PLUGINS}"
                )));
            }
            let mut plugins = Vec::with_capacity(count);
            for _ in 0..count {
                let mut len_buf = [0u8; 1];
                r.read_exact(&mut len_buf)
                    .map_err(|e| PeerTransferError::Protocol(format!("short name len: {e}")))?;
                let name_len = usize::from(len_buf[0]);
                if name_len == 0 || name_len > MAX_PEER_PLUGIN_NAME_LEN {
                    return Err(PeerTransferError::Protocol(format!(
                        "invalid plugin name length {name_len}"
                    )));
                }
                let mut name_bytes = vec![0u8; name_len];
                r.read_exact(&mut name_bytes)
                    .map_err(|e| PeerTransferError::Protocol(format!("short name: {e}")))?;
                let name = String::from_utf8(name_bytes)
                    .map_err(|_| PeerTransferError::Protocol("non-UTF8 plugin name".to_owned()))?;
                if is_protected_stock_archive_name(&name) {
                    return Err(PeerTransferError::ProtectedArchive(name));
                }
                let clean_name = sanitize_peer_plugin_filename(&name)
                    .map_err(|_| PeerTransferError::UnsafeFilename(name.clone()))?;
                let mut meta = [0u8; 4 + 8 + 32];
                r.read_exact(&mut meta)
                    .map_err(|e| PeerTransferError::Protocol(format!("short offer meta: {e}")))?;
                let checksum = u32::from_be_bytes([meta[0], meta[1], meta[2], meta[3]]);
                let size_bytes = u64::from_be_bytes([
                    meta[4], meta[5], meta[6], meta[7], meta[8], meta[9], meta[10], meta[11],
                ]);
                let mut sha256 = [0u8; 32];
                sha256.copy_from_slice(&meta[12..44]);
                plugins.push(OfferedPlugin {
                    name: clean_name,
                    checksum,
                    size_bytes,
                    sha256,
                });
            }
            Ok(PeerResponse::Offer { plugins })
        }
        STATUS_FILE_DATA => {
            let mut meta = [0u8; 4 + 8 + 32];
            r.read_exact(&mut meta)
                .map_err(|e| PeerTransferError::Protocol(format!("short file header: {e}")))?;
            let checksum = u32::from_be_bytes([meta[0], meta[1], meta[2], meta[3]]);
            let size_bytes = u64::from_be_bytes([
                meta[4], meta[5], meta[6], meta[7], meta[8], meta[9], meta[10], meta[11],
            ]);
            let mut sha256 = [0u8; 32];
            sha256.copy_from_slice(&meta[12..44]);
            Ok(PeerResponse::FileData {
                checksum,
                size_bytes,
                sha256,
            })
        }
        STATUS_ERROR => {
            let mut err_head = [0u8; 3];
            r.read_exact(&mut err_head)
                .map_err(|e| PeerTransferError::Protocol(format!("short error header: {e}")))?;
            let code = PeerTransferErrorCode::from_byte(err_head[0]).ok_or_else(|| {
                PeerTransferError::Protocol(format!("unknown error code {}", err_head[0]))
            })?;
            let msg_len = usize::from(u16::from_be_bytes([err_head[1], err_head[2]]));
            if msg_len > M2PT_MAX_ERROR_LEN {
                return Err(PeerTransferError::Protocol(format!(
                    "error message length {msg_len} exceeds limit {M2PT_MAX_ERROR_LEN}"
                )));
            }
            let mut msg_bytes = vec![0u8; msg_len];
            r.read_exact(&mut msg_bytes)
                .map_err(|e| PeerTransferError::Protocol(format!("short error body: {e}")))?;
            let message = String::from_utf8_lossy(&msg_bytes).into_owned();
            Ok(PeerResponse::Error { code, message })
        }
        other => Err(PeerTransferError::Protocol(format!(
            "unknown response status {other}"
        ))),
    }
}

pub fn parse_sha256_hex_bytes(hex: &str) -> Result<[u8; 32], String> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SHA-256 hex digest".to_owned());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let pair = &trimmed[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

pub fn parse_m2pt_source_url(url: &str) -> Option<(String, u32)> {
    let rest = url.strip_prefix("m2pt://")?;
    let (authority, slug) = rest.rsplit_once('/')?;
    if authority.is_empty() {
        return None;
    }
    let checksum = mandrake_common::plugin_registry::parse_plugin_checksum_slug(slug)?;
    Some((authority.to_owned(), checksum))
}
