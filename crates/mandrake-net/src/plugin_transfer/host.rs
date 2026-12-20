use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use mandrake_common::plugin_registry::{
    is_protected_stock_archive_name, sanitize_peer_plugin_filename,
};
use mandrake_common::report::Sha256;

use super::wire::{
    CHUNK_SIZE, M2PT_HEADER_TIMEOUT, M2PT_MAX_CONCURRENT_HANDLERS, M2PT_MAX_HASH_CACHE_ENTRIES,
    M2PT_MAX_OFFER_PLUGINS, M2PT_QUERY_TIMEOUT, M2PT_TRANSFER_IDLE_TIMEOUT, OfferedPlugin,
    PeerPluginServerConfig, PeerRequest, PeerResponse, PeerTransferError, PeerTransferErrorCode,
    encode_response, read_request,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSharedPlugin {
    pub name: String,
    pub checksum: u32,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: [u8; 32],
}

impl HostSharedPlugin {
    pub fn from_path(
        name: String,
        checksum: u32,
        path: PathBuf,
        max_bytes: u64,
    ) -> Result<Self, PeerTransferError> {
        if checksum == 0 || checksum == u32::MAX {
            return Err(PeerTransferError::Protocol(format!(
                "invalid plugin checksum 0x{checksum:08x}"
            )));
        }
        if is_protected_stock_archive_name(&name) {
            return Err(PeerTransferError::ProtectedArchive(name));
        }
        let clean_name = sanitize_peer_plugin_filename(&name)
            .map_err(|_| PeerTransferError::UnsafeFilename(name))?;
        let file = File::open(&path).map_err(|e| PeerTransferError::Io(e.to_string()))?;
        let meta = file
            .metadata()
            .map_err(|e| PeerTransferError::Io(e.to_string()))?;
        if !meta.is_file() {
            return Err(PeerTransferError::Io(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        let size_bytes = meta.len();
        if size_bytes == 0 || size_bytes > max_bytes {
            return Err(PeerTransferError::TooLarge {
                size_bytes,
                max_bytes,
            });
        }
        let mut hasher = Sha256::new();
        let mut reader = io::BufReader::new(file);
        let mut buf = [0u8; CHUNK_SIZE];
        let mut total = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| PeerTransferError::Io(e.to_string()))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > max_bytes {
                return Err(PeerTransferError::TooLarge {
                    size_bytes: total,
                    max_bytes,
                });
            }
            hasher.update(&buf[..n]);
        }
        Ok(Self {
            name: clean_name,
            checksum,
            path,
            size_bytes: total,
            sha256: hasher.finalize(),
        })
    }
}

#[derive(Debug)]
pub struct PeerPluginHostState {
    config: RwLock<PeerPluginServerConfig>,
    active_plugins: RwLock<Vec<HostSharedPlugin>>,
    active_handlers: AtomicUsize,
    active_transfers: AtomicUsize,
    shutdown: AtomicBool,
}

impl Default for PeerPluginHostState {
    fn default() -> Self {
        Self::new(PeerPluginServerConfig::default())
    }
}

impl PeerPluginHostState {
    pub fn new(config: PeerPluginServerConfig) -> Self {
        Self {
            config: RwLock::new(config),
            active_plugins: RwLock::new(Vec::new()),
            active_handlers: AtomicUsize::new(0),
            active_transfers: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        }
    }

    pub fn set_config(&self, config: PeerPluginServerConfig) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    pub fn config(&self) -> PeerPluginServerConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_active_plugins(&self, plugins: Vec<HostSharedPlugin>) {
        let filtered = plugins
            .into_iter()
            .filter(|p| {
                p.checksum != 0
                    && p.checksum != u32::MAX
                    && !is_protected_stock_archive_name(&p.name)
                    && sanitize_peer_plugin_filename(&p.name).is_ok()
                    && p.size_bytes > 0
            })
            .collect();
        *self
            .active_plugins
            .write()
            .unwrap_or_else(|e| e.into_inner()) = filtered;
    }

    pub fn signal_shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
    }
}

struct SlotGuard<'a>(&'a AtomicUsize);

impl<'a> SlotGuard<'a> {
    fn try_acquire(counter: &'a AtomicUsize, limit: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < limit).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(counter))
    }
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn write_error(stream: &mut TcpStream, code: PeerTransferErrorCode, message: impl Into<String>) {
    if let Ok(bytes) = encode_response(&PeerResponse::Error {
        code,
        message: message.into(),
    }) {
        let _ = stream.write_all(&bytes);
        let _ = stream.flush();
    }
}

pub fn handle_incoming_m2pt(mut stream: TcpStream, state: &Arc<PeerPluginHostState>) {
    if state.shutdown.load(Ordering::Acquire) {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let _handler_guard =
        match SlotGuard::try_acquire(&state.active_handlers, M2PT_MAX_CONCURRENT_HANDLERS) {
            Some(g) => g,
            None => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_write_timeout(Some(M2PT_QUERY_TIMEOUT));
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::Busy,
                    "peer plugin server is busy",
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
        };

    let cfg = state.config();
    if !cfg.allow_peer_uploads {
        let _ = stream.set_nonblocking(true);
        let mut drain = [0u8; 256];
        let _ = stream.read(&mut drain);
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(M2PT_QUERY_TIMEOUT));
        write_error(
            &mut stream,
            PeerTransferErrorCode::PeerUploadsDisabled,
            "host has disabled peer plugin uploads",
        );
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(M2PT_HEADER_TIMEOUT));
    let _ = stream.set_write_timeout(Some(M2PT_TRANSFER_IDLE_TIMEOUT));

    let req = match read_request(&mut stream) {
        Ok(req) => req,
        Err((code, msg)) => {
            write_error(&mut stream, code, msg);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    let cfg = state.config();
    if !cfg.allow_peer_uploads {
        write_error(
            &mut stream,
            PeerTransferErrorCode::PeerUploadsDisabled,
            "host has disabled peer plugin uploads",
        );
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    match req {
        PeerRequest::Query { checksums } => {
            let active = state
                .active_plugins
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut offered = Vec::new();
            for cksum in checksums {
                if cksum == 0 || cksum == u32::MAX {
                    continue;
                }
                if let Some(entry) = active.iter().find(|p| p.checksum == cksum) {
                    if is_protected_stock_archive_name(&entry.name)
                        || sanitize_peer_plugin_filename(&entry.name).is_err()
                    {
                        continue;
                    }
                    if entry.size_bytes == 0 || entry.size_bytes > cfg.max_plugin_bytes {
                        continue;
                    }
                    if let Ok(meta) = std::fs::metadata(&entry.path)
                        && meta.is_file()
                        && meta.len() == entry.size_bytes
                        && !offered
                            .iter()
                            .any(|o: &OfferedPlugin| o.checksum == entry.checksum)
                    {
                        offered.push(OfferedPlugin {
                            name: entry.name.clone(),
                            checksum: entry.checksum,
                            size_bytes: entry.size_bytes,
                            sha256: entry.sha256,
                        });
                        if offered.len() >= M2PT_MAX_OFFER_PLUGINS {
                            break;
                        }
                    }
                }
            }
            if let Ok(bytes) = encode_response(&PeerResponse::Offer { plugins: offered }) {
                let _ = stream.write_all(&bytes);
                let _ = stream.flush();
            }
        }
        PeerRequest::Fetch { checksum } => {
            if checksum == 0 || checksum == u32::MAX {
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::NotFound,
                    "invalid plugin checksum",
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let entry = state
                .active_plugins
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|p| p.checksum == checksum)
                .cloned();
            let Some(entry) = entry else {
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::NotFound,
                    "requested plugin is not active in this lobby",
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            };
            if is_protected_stock_archive_name(&entry.name)
                || sanitize_peer_plugin_filename(&entry.name).is_err()
            {
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::NotAllowedStockOrPatch,
                    "protected archive cannot be transferred",
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            if entry.size_bytes == 0 || entry.size_bytes > cfg.max_plugin_bytes {
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::TooLarge,
                    format!(
                        "plugin size {} exceeds server limit {}",
                        entry.size_bytes, cfg.max_plugin_bytes
                    ),
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let _transfer_guard =
                match SlotGuard::try_acquire(&state.active_transfers, cfg.max_concurrent_uploads) {
                    Some(g) => g,
                    None => {
                        write_error(
                            &mut stream,
                            PeerTransferErrorCode::Busy,
                            "host peer upload concurrency limit reached",
                        );
                        let _ = stream.shutdown(Shutdown::Both);
                        return;
                    }
                };
            let mut file = match File::open(&entry.path) {
                Ok(f) => f,
                Err(e) => {
                    write_error(
                        &mut stream,
                        PeerTransferErrorCode::IoError,
                        format!("failed to open plugin: {e}"),
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            };
            let meta_ok = file
                .metadata()
                .ok()
                .is_some_and(|m| m.is_file() && m.len() == entry.size_bytes);
            if !meta_ok {
                write_error(
                    &mut stream,
                    PeerTransferErrorCode::IoError,
                    "plugin file changed on disk",
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let header = match encode_response(&PeerResponse::FileData {
                checksum: entry.checksum,
                size_bytes: entry.size_bytes,
                sha256: entry.sha256,
            }) {
                Ok(h) => h,
                Err(_) => {
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            };
            if stream.write_all(&header).is_err() {
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let start = Instant::now();
            let mut sent_bytes = 0u64;
            let mut buf = [0u8; CHUNK_SIZE];
            while sent_bytes < entry.size_bytes {
                if state.shutdown.load(Ordering::Acquire) {
                    break;
                }
                let want = usize::try_from(entry.size_bytes - sent_bytes)
                    .unwrap_or(CHUNK_SIZE)
                    .min(CHUNK_SIZE);
                let n = match file.read(&mut buf[..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if stream.write_all(&buf[..n]).is_err() {
                    break;
                }
                sent_bytes = sent_bytes.saturating_add(n as u64);
                if cfg.max_upload_bytes_per_sec > 0 {
                    let expected_secs = sent_bytes as f64 / cfg.max_upload_bytes_per_sec as f64;
                    let expected = Duration::from_secs_f64(expected_secs);
                    let elapsed = start.elapsed();
                    if expected > elapsed {
                        std::thread::sleep((expected - elapsed).min(Duration::from_millis(50)));
                    }
                }
            }
            let _ = stream.flush();
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

pub fn spawn_m2pt_worker(stream: TcpStream, state: Arc<PeerPluginHostState>) {
    if state.shutdown.load(Ordering::Acquire) {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    if state.active_handlers.load(Ordering::Acquire) >= M2PT_MAX_CONCURRENT_HANDLERS {
        let mut s = stream;
        let _ = s.set_nonblocking(false);
        let _ = s.set_write_timeout(Some(M2PT_QUERY_TIMEOUT));
        write_error(
            &mut s,
            PeerTransferErrorCode::Busy,
            "peer plugin server is busy",
        );
        let _ = s.shutdown(Shutdown::Both);
        return;
    }
    let _ = std::thread::Builder::new()
        .name("m2pt-worker".to_owned())
        .spawn(move || handle_incoming_m2pt(stream, &state));
}

type CacheKey = (PathBuf, u64);
type CachedHashEntry = (Option<SystemTime>, [u8; 32]);

#[derive(Default)]
struct HashCacheInner {
    map: HashMap<CacheKey, CachedHashEntry>,
    order: VecDeque<CacheKey>,
}

#[derive(Default)]
pub struct HostPluginHashCache {
    inner: Mutex<HashCacheInner>,
}

impl HostPluginHashCache {
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn load_shared_plugin(
        &self,
        name: String,
        checksum: u32,
        path: PathBuf,
        max_bytes: u64,
    ) -> Result<HostSharedPlugin, PeerTransferError> {
        if checksum == 0 || checksum == u32::MAX {
            return Err(PeerTransferError::Protocol(format!(
                "invalid plugin checksum 0x{checksum:08x}"
            )));
        }
        if is_protected_stock_archive_name(&name) {
            return Err(PeerTransferError::ProtectedArchive(name));
        }
        let clean_name = sanitize_peer_plugin_filename(&name)
            .map_err(|_| PeerTransferError::UnsafeFilename(name))?;
        let meta = std::fs::metadata(&path).map_err(|e| PeerTransferError::Io(e.to_string()))?;
        if !meta.is_file() {
            return Err(PeerTransferError::Io(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        let size_bytes = meta.len();
        if size_bytes == 0 || size_bytes > max_bytes {
            return Err(PeerTransferError::TooLarge {
                size_bytes,
                max_bytes,
            });
        }
        let modified = meta.modified().ok();
        let cache_key = (path.clone(), size_bytes);
        if let Some((cached_mod, sha256)) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .get(&cache_key)
            .cloned()
            && cached_mod == modified
        {
            return Ok(HostSharedPlugin {
                name: clean_name,
                checksum,
                path,
                size_bytes,
                sha256,
            });
        }
        let built = HostSharedPlugin::from_path(clean_name, checksum, path, max_bytes)?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let std::collections::hash_map::Entry::Occupied(mut slot) =
            inner.map.entry(cache_key.clone())
        {
            slot.insert((modified, built.sha256));
        } else {
            while inner.map.len() >= M2PT_MAX_HASH_CACHE_ENTRIES {
                let Some(oldest) = inner.order.pop_front() else {
                    inner.map.clear();
                    break;
                };
                inner.map.remove(&oldest);
            }
            inner.order.push_back(cache_key.clone());
            inner.map.insert(cache_key, (modified, built.sha256));
        }
        Ok(built)
    }
}
