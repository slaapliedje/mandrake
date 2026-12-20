mod wire;

#[cfg(not(target_arch = "wasm32"))]
mod client;
#[cfg(not(target_arch = "wasm32"))]
mod demux;
#[cfg(not(target_arch = "wasm32"))]
mod host;

pub use wire::{
    FetchSummary, M2PT_BODY_POLL_TIMEOUT, M2PT_DEFAULT_MAX_BYTES,
    M2PT_DEFAULT_MAX_CONCURRENT_UPLOADS, M2PT_DEFAULT_MAX_UPLOAD_BYTES_PER_SEC,
    M2PT_HEADER_TIMEOUT, M2PT_MAGIC, M2PT_MAX_CONCURRENT_HANDLERS, M2PT_MAX_ERROR_LEN,
    M2PT_MAX_HASH_CACHE_ENTRIES, M2PT_MAX_OFFER_PLUGINS, M2PT_MAX_PENDING_PEEK_CONNS,
    M2PT_MAX_QUERY_CHECKSUMS, M2PT_PEEK_GRACE, M2PT_QUERY_TIMEOUT, M2PT_TRANSFER_IDLE_TIMEOUT,
    M2PT_VERSION, OfferedPlugin, PeerPluginServerConfig, PeerRequest, PeerResponse,
    PeerTransferError, PeerTransferErrorCode, encode_request, encode_response,
    parse_m2pt_source_url, parse_sha256_hex_bytes,
};

#[cfg(not(target_arch = "wasm32"))]
pub use client::{fetch_peer_plugin_to_writer, format_m2pt_source_url, query_peer_plugins};
#[cfg(not(target_arch = "wasm32"))]
pub use demux::{DemuxedMythStream, PendingAccept, partition_accepted_streams};
#[cfg(not(target_arch = "wasm32"))]
pub use host::{
    HostPluginHashCache, HostSharedPlugin, PeerPluginHostState, handle_incoming_m2pt,
    spawn_m2pt_worker,
};
#[cfg(not(target_arch = "wasm32"))]
pub use wire::{read_request, read_response_header};
