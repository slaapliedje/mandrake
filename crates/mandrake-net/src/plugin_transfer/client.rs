use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mandrake_common::report::{Sha256, hex_encode};

use super::wire::{
    CHUNK_SIZE, FetchSummary, M2PT_BODY_POLL_TIMEOUT, M2PT_MAX_QUERY_CHECKSUMS,
    M2PT_TRANSFER_IDLE_TIMEOUT, OfferedPlugin, PeerRequest, PeerResponse, PeerTransferError,
    encode_request, read_response_header,
};

pub fn query_peer_plugins(
    host: SocketAddr,
    checksums: &[u32],
    timeout: Duration,
) -> Result<Vec<OfferedPlugin>, PeerTransferError> {
    let filtered: Vec<u32> = checksums
        .iter()
        .copied()
        .filter(|&c| c != 0 && c != u32::MAX)
        .take(M2PT_MAX_QUERY_CHECKSUMS)
        .collect();
    if filtered.is_empty() {
        return Ok(Vec::new());
    }
    let mut stream = TcpStream::connect_timeout(&host, timeout)
        .map_err(|_| PeerTransferError::UnsupportedHost)?;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = encode_request(&PeerRequest::Query {
        checksums: filtered,
    })?;
    stream
        .write_all(&req)
        .and_then(|()| stream.flush())
        .map_err(|_| PeerTransferError::UnsupportedHost)?;

    match read_response_header(&mut stream)? {
        PeerResponse::Offer { plugins } => Ok(plugins),
        PeerResponse::Error { code, message } => Err(PeerTransferError::Remote { code, message }),
        PeerResponse::FileData { .. } => Err(PeerTransferError::Protocol(
            "unexpected FileData response to Query".to_owned(),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn fetch_peer_plugin_to_writer<W: Write>(
    host: SocketAddr,
    checksum: u32,
    expected_sha256: &[u8; 32],
    expected_size_bytes: u64,
    max_bytes: u64,
    timeout: Duration,
    cancel: &AtomicBool,
    out: &mut W,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<FetchSummary, PeerTransferError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(PeerTransferError::Cancelled);
    }
    if expected_size_bytes > max_bytes {
        return Err(PeerTransferError::TooLarge {
            size_bytes: expected_size_bytes,
            max_bytes,
        });
    }
    if expected_size_bytes == 0 {
        return Err(PeerTransferError::Protocol(
            "offered plugin size must be greater than 0".to_owned(),
        ));
    }

    let mut stream = TcpStream::connect_timeout(&host, timeout)
        .map_err(|e| PeerTransferError::Io(format!("peer connect failed: {e}")))?;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = encode_request(&PeerRequest::Fetch { checksum })?;
    stream
        .write_all(&req)
        .and_then(|()| stream.flush())
        .map_err(|e| PeerTransferError::Io(format!("peer request write failed: {e}")))?;

    let (resp_checksum, size_bytes, resp_sha256) = match read_response_header(&mut stream)? {
        PeerResponse::FileData {
            checksum,
            size_bytes,
            sha256,
        } => (checksum, size_bytes, sha256),
        PeerResponse::Error { code, message } => {
            return Err(PeerTransferError::Remote { code, message });
        }
        PeerResponse::Offer { .. } => {
            return Err(PeerTransferError::Protocol(
                "unexpected Offer response to Fetch".to_owned(),
            ));
        }
    };
    if cancel.load(Ordering::SeqCst) {
        return Err(PeerTransferError::Cancelled);
    }

    if resp_checksum != checksum {
        return Err(PeerTransferError::Protocol(format!(
            "response checksum 0x{resp_checksum:08x} does not match requested 0x{checksum:08x}"
        )));
    }
    if size_bytes > max_bytes {
        return Err(PeerTransferError::TooLarge {
            size_bytes,
            max_bytes,
        });
    }
    if size_bytes == 0 || size_bytes != expected_size_bytes {
        return Err(PeerTransferError::Protocol(format!(
            "host sent size {size_bytes} bytes, expected {expected_size_bytes} bytes"
        )));
    }
    if &resp_sha256 != expected_sha256 {
        return Err(PeerTransferError::Sha256Mismatch {
            expected: hex_encode(expected_sha256),
            actual: hex_encode(&resp_sha256),
        });
    }

    let poll_timeout = M2PT_BODY_POLL_TIMEOUT.min(M2PT_TRANSFER_IDLE_TIMEOUT);
    let _ = stream.set_read_timeout(Some(poll_timeout));

    on_progress(0, size_bytes);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; CHUNK_SIZE];
    let mut received = 0u64;
    let mut last_progress_at = Instant::now();
    while received < size_bytes {
        if cancel.load(Ordering::SeqCst) {
            return Err(PeerTransferError::Cancelled);
        }
        let want = usize::try_from(size_bytes - received)
            .unwrap_or(CHUNK_SIZE)
            .min(CHUNK_SIZE);
        let n = match stream.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(PeerTransferError::Io(format!(
                    "peer closed after {received} of {size_bytes} bytes"
                )));
            }
            Ok(n) => {
                last_progress_at = Instant::now();
                n
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                if cancel.load(Ordering::SeqCst) {
                    return Err(PeerTransferError::Cancelled);
                }
                if last_progress_at.elapsed() >= M2PT_TRANSFER_IDLE_TIMEOUT {
                    return Err(PeerTransferError::Io(format!(
                        "peer transfer stalled after {received} of {size_bytes} bytes: {e}"
                    )));
                }
                continue;
            }
            Err(e) => {
                return Err(PeerTransferError::Io(format!(
                    "peer read error after {received} bytes: {e}"
                )));
            }
        };
        received = received.saturating_add(n as u64);
        if received > max_bytes || received > size_bytes {
            return Err(PeerTransferError::TooLarge {
                size_bytes: received,
                max_bytes,
            });
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| PeerTransferError::Io(format!("staging write error: {e}")))?;
        on_progress(received, size_bytes);
    }

    let actual_sha256 = hasher.finalize();
    if &actual_sha256 != expected_sha256 {
        return Err(PeerTransferError::Sha256Mismatch {
            expected: hex_encode(expected_sha256),
            actual: hex_encode(&actual_sha256),
        });
    }

    Ok(FetchSummary {
        bytes_written: received,
        sha256: actual_sha256,
    })
}

pub fn format_m2pt_source_url(addr: SocketAddr, checksum: u32) -> String {
    format!("m2pt://{addr}/{checksum:08x}")
}
