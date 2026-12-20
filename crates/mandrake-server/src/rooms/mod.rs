mod backend;
mod control;
#[cfg(test)]
mod tests;

pub use backend::{RoomBackend, ServerRoomBackend};
pub use control::{answer_control_plugin_reply, answer_control_request, run_control_server};
pub use mandrake_common::invite_url::{MAX_ROOM_CODE_LEN, MIN_ROOM_CODE_LEN};

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use tracing::info;

use crate::config::RoomsConfig;
use crate::game::{RoomPluginRef, RoomSignal};
use crate::site::{self, SiteConfig, json_string};

pub fn validate_room_code(raw: &str) -> Result<String, RoomError> {
    mandrake_common::invite_url::validate_room_code(raw)
        .map_err(|e| RoomError::InvalidCode(e.to_string()))
}

const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const REAPER_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomError {
    InvalidCode(String),
    RateLimited { retry_after_secs: u64 },
    Full { max_rooms: usize },
    WorkerFailed(String),
    Stopped,
}

impl RoomError {
    pub fn status_line(&self) -> &'static str {
        match self {
            Self::InvalidCode(_) => "400 Bad Request",
            Self::RateLimited { .. } => "429 Too Many Requests",
            Self::Full { .. } | Self::WorkerFailed(_) | Self::Stopped => "503 Service Unavailable",
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCode(_) => "invalid_room_code",
            Self::RateLimited { .. } => "rate_limited",
            Self::Full { .. } => "server_full",
            Self::WorkerFailed(_) => "worker_failed",
            Self::Stopped => "shutting_down",
        }
    }

    pub fn extra_headers(&self) -> String {
        match self {
            Self::RateLimited { retry_after_secs } => {
                format!("Retry-After: {retry_after_secs}\r\n")
            }
            Self::Full { .. } => "Retry-After: 5\r\n".to_owned(),
            _ => String::new(),
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::RateLimited { retry_after_secs } => format!(
                "{{\"error\":{},\"retry_after_secs\":{retry_after_secs},\"message\":{}}}",
                json_string(self.code()),
                json_string(&self.to_string()),
            ),
            Self::Full { max_rooms } => format!(
                "{{\"error\":{},\"max_rooms\":{max_rooms},\"message\":{}}}",
                json_string(self.code()),
                json_string(&self.to_string()),
            ),
            _ => format!(
                "{{\"error\":{},\"message\":{}}}",
                json_string(self.code()),
                json_string(&self.to_string()),
            ),
        }
    }
}

impl fmt::Display for RoomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCode(msg) => f.write_str(msg),
            Self::RateLimited { retry_after_secs } => write!(
                f,
                "Room creation rate limit exceeded; retry in {retry_after_secs}s."
            ),
            Self::Full { max_rooms } => write!(f, "All {max_rooms} game rooms are currently full."),
            Self::WorkerFailed(msg) => write!(f, "Failed to start room: {msg}"),
            Self::Stopped => f.write_str("Room server is shutting down."),
        }
    }
}

impl std::error::Error for RoomError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomResolution {
    pub room: String,
    pub port: u16,
    pub created: bool,
    pub players: usize,
    pub max_players: u16,
}

impl RoomResolution {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"room\":{},\"port\":{},\"created\":{},\"players\":{},\"max_players\":{}}}",
            json_string(&self.room),
            self.port,
            self.created,
            self.players,
            self.max_players,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomSummary {
    pub room: String,
    pub port: u16,
    pub players: usize,
    pub max_players: u16,
    pub age_secs: u64,
    pub empty_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomListSnapshot {
    pub active_rooms: usize,
    pub max_rooms: usize,
    pub rooms: Vec<RoomSummary>,
}

impl RoomListSnapshot {
    pub fn to_json(&self) -> String {
        let items: Vec<String> = self
            .rooms
            .iter()
            .map(|r| {
                format!(
                    "{{\"room\":{},\"port\":{},\"players\":{},\"max_players\":{},\"age_secs\":{},\"empty_secs\":{}}}",
                    json_string(&r.room),
                    r.port,
                    r.players,
                    r.max_players,
                    r.age_secs,
                    r.empty_secs,
                )
            })
            .collect();
        format!(
            "{{\"enabled\":true,\"active_rooms\":{},\"max_rooms\":{},\"rooms\":[{}]}}",
            self.active_rooms,
            self.max_rooms,
            items.join(","),
        )
    }
}

struct RoomSlot {
    port: u16,
    signal: Arc<RoomSignal>,
    created_at: Instant,
    last_touched: Instant,
    ever_had_players: bool,
    empty_since: Option<Instant>,
    handle: Option<JoinHandle<()>>,
}

struct RoomState {
    rooms: HashMap<String, RoomSlot>,
    creating: HashSet<String>,
    stopping: HashSet<String>,
    free_ports: BTreeSet<u16>,
    rate_limits: HashMap<IpAddr, VecDeque<Instant>>,
    shutting_down: bool,
}

#[derive(Debug, Clone)]
pub struct RoomPluginsConfig {
    pub allow_downloads: bool,
    pub max_download_bytes: u64,
    pub site: SiteConfig,
}

impl Default for RoomPluginsConfig {
    fn default() -> Self {
        Self {
            allow_downloads: false,
            max_download_bytes: mandrake_common::plugin_registry::DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES,
            site: SiteConfig::default(),
        }
    }
}

pub struct RoomManager {
    config: RoomsConfig,
    backend: Arc<dyn RoomBackend>,
    plugins: RoomPluginsConfig,
    state: Mutex<RoomState>,
    cv: Condvar,
    shutdown: AtomicBool,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl RoomManager {
    pub fn new(config: RoomsConfig, backend: Arc<dyn RoomBackend>) -> anyhow::Result<Arc<Self>> {
        Self::new_with_plugins(config, backend, RoomPluginsConfig::default())
    }

    pub fn new_with_plugins(
        config: RoomsConfig,
        backend: Arc<dyn RoomBackend>,
        plugins: RoomPluginsConfig,
    ) -> anyhow::Result<Arc<Self>> {
        let mgr = Self::new_without_background_reaper_and_plugins(config, backend, plugins)?;
        Self::start_reaper(&mgr)?;
        Ok(mgr)
    }

    pub fn new_without_background_reaper(
        config: RoomsConfig,
        backend: Arc<dyn RoomBackend>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::new_without_background_reaper_and_plugins(
            config,
            backend,
            RoomPluginsConfig::default(),
        )
    }

    pub fn new_without_background_reaper_and_plugins(
        config: RoomsConfig,
        backend: Arc<dyn RoomBackend>,
        plugins: RoomPluginsConfig,
    ) -> anyhow::Result<Arc<Self>> {
        let free_ports: BTreeSet<u16> = config.pool_ports().collect();
        anyhow::ensure!(
            free_ports.len() >= config.max_rooms,
            "room port pool ({}) smaller than max_rooms ({})",
            free_ports.len(),
            config.max_rooms
        );
        Ok(Arc::new(Self {
            config,
            backend,
            plugins,
            state: Mutex::new(RoomState {
                rooms: HashMap::new(),
                creating: HashSet::new(),
                stopping: HashSet::new(),
                free_ports,
                rate_limits: HashMap::new(),
                shutting_down: false,
            }),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
            reaper: Mutex::new(None),
        }))
    }

    fn start_reaper(mgr: &Arc<Self>) -> anyhow::Result<()> {
        let weak = Arc::downgrade(mgr);
        let handle = std::thread::Builder::new()
            .name("room-reaper".to_owned())
            .spawn(move || {
                loop {
                    std::thread::sleep(REAPER_INTERVAL);
                    let Some(mgr) = weak.upgrade() else {
                        break;
                    };
                    if mgr.shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    mgr.reap_idle_rooms_at(Instant::now());
                }
            })
            .context("spawn room reaper")?;
        *mgr.reaper.lock().unwrap() = Some(handle);
        Ok(())
    }

    pub fn config(&self) -> &RoomsConfig {
        &self.config
    }

    pub(crate) fn plugins(&self) -> &RoomPluginsConfig {
        &self.plugins
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    pub fn active_third_party_plugin(&self, checksum: u32) -> Option<PathBuf> {
        if !self.plugins.allow_downloads || checksum == 0 || checksum == u32::MAX {
            return None;
        }
        let is_active_in_any_room = {
            let state = self.state.lock().unwrap();
            state.rooms.values().any(|slot| {
                !slot.signal.exited.load(Ordering::Acquire)
                    && slot
                        .signal
                        .active_plugins
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .any(|p: &RoomPluginRef| {
                            p.checksum == checksum
                                && !mandrake_common::plugin_registry::is_protected_stock_archive_name(
                                    &p.name,
                                )
                                && mandrake_common::plugin_registry::sanitize_peer_plugin_filename(
                                    &p.name,
                                )
                                .is_ok()
                        })
            })
        };
        if !is_active_in_any_room {
            return None;
        }
        site::offered_plugin(&self.plugins.site, checksum)
    }

    pub fn get_room(&self, raw_code: &str) -> Result<Option<RoomResolution>, RoomError> {
        self.get_room_at(raw_code, Instant::now())
    }

    pub fn get_room_at(
        &self,
        raw_code: &str,
        now: Instant,
    ) -> Result<Option<RoomResolution>, RoomError> {
        let room = validate_room_code(raw_code)?;
        self.reap_idle_rooms_at(now);
        let state = self.state.lock().unwrap();
        if state.shutting_down || self.shutdown.load(Ordering::Acquire) {
            return Err(RoomError::Stopped);
        }
        let Some(slot) = state.rooms.get(&room) else {
            return Ok(None);
        };
        if slot.signal.exited.load(Ordering::Acquire) {
            return Ok(None);
        }
        let players = slot.signal.active_players.load(Ordering::Acquire);
        let max_players = slot.signal.max_players.load(Ordering::Acquire).max(1);
        Ok(Some(RoomResolution {
            room,
            port: slot.port,
            created: false,
            players,
            max_players,
        }))
    }

    pub fn get_or_create_room(
        &self,
        raw_code: &str,
        client_ip: IpAddr,
    ) -> Result<RoomResolution, RoomError> {
        self.get_or_create_room_at(raw_code, client_ip, Instant::now())
    }

    pub fn get_or_create_room_at(
        &self,
        raw_code: &str,
        client_ip: IpAddr,
        now: Instant,
    ) -> Result<RoomResolution, RoomError> {
        let room = validate_room_code(raw_code)?;
        self.reap_idle_rooms_at(now);

        let port = {
            let mut state = self.state.lock().unwrap();
            loop {
                if state.shutting_down || self.shutdown.load(Ordering::Acquire) {
                    return Err(RoomError::Stopped);
                }
                if state.stopping.contains(&room) || state.creating.contains(&room) {
                    state = self.cv.wait(state).unwrap();
                    continue;
                }
                if state
                    .rooms
                    .get(&room)
                    .is_some_and(|s| s.signal.exited.load(Ordering::Acquire))
                {
                    if let Some(mut exited_slot) = state.rooms.remove(&room) {
                        exited_slot.signal.stop.store(true, Ordering::Release);
                        let old_port = exited_slot.port;
                        let old_handle = exited_slot.handle.take();
                        state.stopping.insert(room.clone());
                        drop(state);
                        if let Some(handle) = old_handle {
                            let _ = handle.join();
                        }
                        state = self.state.lock().unwrap();
                        state.stopping.remove(&room);
                        state.free_ports.insert(old_port);
                        self.cv.notify_all();
                    }
                    continue;
                }
                if let Some(slot) = state.rooms.get_mut(&room) {
                    let players = refresh_slot(slot, now);
                    slot.last_touched = now;
                    return Ok(RoomResolution {
                        room,
                        port: slot.port,
                        created: false,
                        players,
                        max_players: slot.signal.max_players.load(Ordering::Acquire).max(1),
                    });
                }

                let limit = self.config.create_rate_limit_per_ip as usize;
                let window_start = now.checked_sub(RATE_LIMIT_WINDOW);
                let history = state.rate_limits.entry(client_ip).or_default();
                while let Some(&front) = history.front() {
                    let expired = match window_start {
                        Some(cutoff) => front <= cutoff,
                        None => false,
                    };
                    if expired {
                        history.pop_front();
                    } else {
                        break;
                    }
                }
                if history.len() >= limit {
                    let oldest = *history.front().unwrap();
                    let retry_after = RATE_LIMIT_WINDOW
                        .saturating_sub(now.saturating_duration_since(oldest))
                        .as_secs()
                        .max(1);
                    return Err(RoomError::RateLimited {
                        retry_after_secs: retry_after,
                    });
                }

                if state.rooms.len() + state.creating.len() >= self.config.max_rooms {
                    return Err(RoomError::Full {
                        max_rooms: self.config.max_rooms,
                    });
                }
                let Some(port) = state.free_ports.pop_first() else {
                    return Err(RoomError::Full {
                        max_rooms: self.config.max_rooms,
                    });
                };
                state
                    .rate_limits
                    .entry(client_ip)
                    .or_default()
                    .push_back(now);
                state.creating.insert(room.clone());
                break port;
            }
        };

        let signal = Arc::new(RoomSignal::default());
        let bind_addr = SocketAddr::new(self.config.bind_addr, port);
        match self
            .backend
            .spawn_room(&room, bind_addr, Arc::clone(&signal))
        {
            Ok(handle) => {
                let bound_port = signal.bound_port.load(Ordering::Acquire);
                let effective_port = if bound_port != 0 { bound_port } else { port };
                let players = signal.active_players.load(Ordering::Acquire);
                let max_players = signal.max_players.load(Ordering::Acquire).max(1);
                let mut state = self.state.lock().unwrap();
                state.creating.remove(&room);
                if state.shutting_down || self.shutdown.load(Ordering::Acquire) {
                    signal.stop.store(true, Ordering::Release);
                    rollback_rate_limit(&mut state, client_ip, now);
                    drop(state);
                    let _ = handle.join();
                    let mut state = self.state.lock().unwrap();
                    state.free_ports.insert(port);
                    self.cv.notify_all();
                    return Err(RoomError::Stopped);
                }
                state.rooms.insert(
                    room.clone(),
                    RoomSlot {
                        port: effective_port,
                        signal,
                        created_at: now,
                        last_touched: now,
                        ever_had_players: players > 0,
                        empty_since: if players == 0 { Some(now) } else { None },
                        handle: Some(handle),
                    },
                );
                self.cv.notify_all();
                info!(room = %room, port = effective_port, "rooms: created room");
                Ok(RoomResolution {
                    room,
                    port: effective_port,
                    created: true,
                    players,
                    max_players,
                })
            }
            Err(err) => {
                let mut state = self.state.lock().unwrap();
                state.creating.remove(&room);
                rollback_rate_limit(&mut state, client_ip, now);
                state.free_ports.insert(port);
                self.cv.notify_all();
                Err(RoomError::WorkerFailed(format!("{err:#}")))
            }
        }
    }

    pub fn list_rooms(&self) -> RoomListSnapshot {
        self.list_rooms_at(Instant::now())
    }

    pub fn list_rooms_at(&self, now: Instant) -> RoomListSnapshot {
        let mut state = self.state.lock().unwrap();
        let mut rooms = Vec::with_capacity(state.rooms.len());
        for (room, slot) in state.rooms.iter_mut() {
            if slot.signal.exited.load(Ordering::Acquire) {
                continue;
            }
            let players = refresh_slot(slot, now);
            let empty_secs = if players == 0 {
                slot.empty_since
                    .map_or(0, |t| now.saturating_duration_since(t).as_secs())
            } else {
                0
            };
            rooms.push(RoomSummary {
                room: room.clone(),
                port: slot.port,
                players,
                max_players: slot.signal.max_players.load(Ordering::Acquire).max(1),
                age_secs: now.saturating_duration_since(slot.created_at).as_secs(),
                empty_secs,
            });
        }
        rooms.sort_by(|a, b| a.room.cmp(&b.room));
        RoomListSnapshot {
            active_rooms: rooms.len(),
            max_rooms: self.config.max_rooms,
            rooms,
        }
    }

    pub fn reap_idle_rooms_at(&self, now: Instant) -> usize {
        let idle_timeout = Duration::from_secs(self.config.idle_timeout_secs);
        let empty_reap = Duration::from_secs(self.config.empty_reap_secs);
        let to_stop: Vec<(String, u16, Option<JoinHandle<()>>)> = {
            let mut state = self.state.lock().unwrap();
            let window_start = now.checked_sub(RATE_LIMIT_WINDOW);
            state.rate_limits.retain(|_, q| {
                if let Some(cutoff) = window_start {
                    while q.front().is_some_and(|&t| t <= cutoff) {
                        q.pop_front();
                    }
                }
                !q.is_empty()
            });

            let mut expired = Vec::new();
            for (name, slot) in state.rooms.iter_mut() {
                if slot.signal.exited.load(Ordering::Acquire) {
                    expired.push(name.clone());
                    continue;
                }
                let players = refresh_slot(slot, now);
                if players > 0 {
                    continue;
                }
                let idle_elapsed = now.saturating_duration_since(slot.last_touched);
                if !slot.ever_had_players {
                    if idle_elapsed >= idle_timeout {
                        expired.push(name.clone());
                    }
                } else if let Some(empty_since) = slot.empty_since {
                    let empty_elapsed = now.saturating_duration_since(empty_since);
                    if empty_elapsed >= empty_reap && idle_elapsed >= empty_reap {
                        expired.push(name.clone());
                    }
                }
            }
            let mut removed = Vec::with_capacity(expired.len());
            for name in expired {
                if let Some(mut slot) = state.rooms.remove(&name) {
                    slot.signal.stop.store(true, Ordering::Release);
                    state.stopping.insert(name.clone());
                    removed.push((name, slot.port, slot.handle.take()));
                }
            }
            removed
        };

        let reaped = to_stop.len();
        if reaped == 0 {
            return 0;
        }
        for (name, port, handle) in to_stop {
            if let Some(handle) = handle {
                let _ = handle.join();
            }
            let mut state = self.state.lock().unwrap();
            state.stopping.remove(&name);
            state.free_ports.insert(port);
            self.cv.notify_all();
            info!(room = %name, port, "rooms: reaped room");
        }
        reaped
    }

    pub fn shutdown(&self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut to_stop = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            state.shutting_down = true;
            let drained: Vec<_> = state.rooms.drain().collect();
            for (name, mut slot) in drained {
                slot.signal.stop.store(true, Ordering::Release);
                state.stopping.insert(name.clone());
                to_stop.push((name, slot.port, slot.handle.take()));
            }
            self.cv.notify_all();
        }
        for (name, port, handle) in to_stop {
            if let Some(handle) = handle {
                let _ = handle.join();
            }
            let mut state = self.state.lock().unwrap();
            state.stopping.remove(&name);
            state.free_ports.insert(port);
            self.cv.notify_all();
        }
        if let Some(handle) = self.reaper.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RoomManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn rollback_rate_limit(state: &mut RoomState, client_ip: IpAddr, stamp: Instant) {
    let remove_entry = if let Some(q) = state.rate_limits.get_mut(&client_ip) {
        if let Some(pos) = q.iter().rposition(|&t| t == stamp) {
            q.remove(pos);
        }
        q.is_empty()
    } else {
        false
    };
    if remove_entry {
        state.rate_limits.remove(&client_ip);
    }
}

fn refresh_slot(slot: &mut RoomSlot, now: Instant) -> usize {
    let players = slot.signal.active_players.load(Ordering::Acquire);
    if players > 0 {
        slot.ever_had_players = true;
        slot.empty_since = None;
        slot.last_touched = now;
    } else if slot.empty_since.is_none() {
        slot.empty_since = Some(now);
    }
    players
}
