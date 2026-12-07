mod commands;
mod config;
mod handlers;
mod scoring;
mod state;
mod transport;

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use mandrake_net::metaserver::wire::{HostProxyConnect, MetaserverPacket};
use tracing::info;

pub use config::{
    AccountConfig, DEFAULT_DEAF_TIMEOUT_SECS, DEFAULT_KEEPALIVE_IDLE_SECS,
    DEFAULT_KEEPALIVE_MISSED_LIMIT, DEFAULT_LOGIN_IDLE_TIMEOUT_SECS, DEFAULT_MAX_CONNECTIONS,
    DEFAULT_MAX_RECORDING_BYTES, DEFAULT_MAX_SEND_QUEUE_BYTES, FIRST_GUEST_USER_ID,
    MetaserverConfig, RoomConfig,
};
pub use state::sanitize_recording_filename;

use state::MetaserverState;
use transport::{accept_loop_login, accept_loop_room};

pub struct MetaserverHandle {
    login_addr: SocketAddr,
    room_addrs: BTreeMap<i16, SocketAddr>,
    state: Arc<Mutex<MetaserverState>>,
    shutdown: Arc<AtomicBool>,
    active_connections: Arc<AtomicUsize>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl MetaserverHandle {
    pub fn start(config: MetaserverConfig) -> anyhow::Result<Self> {
        ensure!(
            !config.rooms.is_empty(),
            "metaserver config must define at least one room"
        );
        ensure!(
            config.max_connections > 0,
            "metaserver max_connections must be > 0"
        );

        let login_bind = SocketAddr::new(config.bind_addr, config.login_port);
        let login_listener = TcpListener::bind(login_bind)
            .with_context(|| format!("bind metaserver login listener on {login_bind}"))?;
        login_listener
            .set_nonblocking(true)
            .context("set login listener nonblocking")?;
        let login_addr = login_listener
            .local_addr()
            .context("read login listener local_addr")?;

        let mut room_listeners = Vec::with_capacity(config.rooms.len());
        let mut bound_rooms = Vec::with_capacity(config.rooms.len());
        let mut room_addrs = BTreeMap::new();

        for room_cfg in &config.rooms {
            let bind = SocketAddr::new(config.bind_addr, room_cfg.port);
            let listener = TcpListener::bind(bind).with_context(|| {
                format!(
                    "bind metaserver room {} listener on {bind}",
                    room_cfg.room_id
                )
            })?;
            listener
                .set_nonblocking(true)
                .context("set room listener nonblocking")?;
            let addr = listener
                .local_addr()
                .context("read room listener local_addr")?;
            room_addrs.insert(room_cfg.room_id, addr);
            bound_rooms.push((room_cfg.clone(), addr.port()));
            room_listeners.push((room_cfg.room_id, listener));
        }

        let state = Arc::new(Mutex::new(MetaserverState::new(config, &bound_rooms)?));
        let shutdown = Arc::new(AtomicBool::new(false));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::with_capacity(1 + room_listeners.len());

        {
            let state = state.clone();
            let shutdown = shutdown.clone();
            let active = active_connections.clone();
            let handle = thread::Builder::new()
                .name("metaserver-login".to_string())
                .spawn(move || accept_loop_login(login_listener, state, shutdown, active))
                .context("spawn metaserver login listener thread")?;
            threads.push(handle);
        }

        for (room_id, listener) in room_listeners {
            let state = state.clone();
            let shutdown = shutdown.clone();
            let active = active_connections.clone();
            let handle = thread::Builder::new()
                .name(format!("metaserver-room-{room_id}"))
                .spawn(move || accept_loop_room(room_id, listener, state, shutdown, active))
                .with_context(|| format!("spawn metaserver room {room_id} listener thread"))?;
            threads.push(handle);
        }

        info!(
            "mandrake-metaserver: login on {login_addr}, {} room(s) bound",
            room_addrs.len()
        );

        Ok(Self {
            login_addr,
            room_addrs,
            state,
            shutdown,
            active_connections,
            threads: Mutex::new(threads),
        })
    }

    pub fn login_addr(&self) -> SocketAddr {
        self.login_addr
    }

    pub fn room_addrs(&self) -> BTreeMap<i16, SocketAddr> {
        self.room_addrs.clone()
    }

    pub fn room_addr(&self, room_id: i16) -> Option<SocketAddr> {
        self.room_addrs.get(&room_id).copied()
    }

    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::Acquire)
    }

    pub fn trigger_proxy_connect(&self, game_id: u32, host_ip_str: &str, port: u16) -> bool {
        let host_outbox = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.rooms.values().find_map(|room| {
                let game = room.games.get(&game_id)?;
                room.players
                    .get(&game.host_user_id)
                    .map(|p| p.outbox.clone())
            })
        };
        let Some(outbox) = host_outbox else {
            return false;
        };
        let pkt = MetaserverPacket::HostProxyConnect(HostProxyConnect {
            port,
            host: host_ip_str.as_bytes().to_vec(),
        });
        outbox.send(&pkt)
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        let handles = {
            let mut guard = self.threads.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            let _ = handle.join();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.active_connections.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for MetaserverHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
