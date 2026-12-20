use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use tracing::warn;

use crate::config::Config;
use crate::game::{RoomInviteInfo, RoomSignal, Server};
use crate::site::SiteConfig;

use super::RoomPluginsConfig;

const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(5);

pub trait RoomBackend: Send + Sync {
    fn spawn_room(
        &self,
        room: &str,
        bind_addr: SocketAddr,
        signal: Arc<RoomSignal>,
    ) -> anyhow::Result<JoinHandle<()>>;
}

pub struct ServerRoomBackend {
    base_config: Config,
    prepared_game_dir: PathBuf,
    stop_at_tick: Option<u32>,
}

impl ServerRoomBackend {
    pub fn new(config: Config, stop_at_tick: Option<u32>) -> anyhow::Result<Self> {
        let prepared_game_dir = config.game_dir()?;
        std::fs::create_dir_all(&config.films_dir)
            .with_context(|| format!("films_dir {}", config.films_dir.display()))?;
        Ok(Self {
            base_config: config,
            prepared_game_dir,
            stop_at_tick,
        })
    }

    pub fn room_invite_for(&self, room: &str) -> RoomInviteInfo {
        RoomInviteInfo {
            room: room.to_owned(),
            public_host: self.base_config.rooms.public_host.clone(),
        }
    }

    pub fn room_plugins_config(&self) -> RoomPluginsConfig {
        let downloads_dir = self
            .base_config
            .plugins_dir
            .clone()
            .unwrap_or_else(|| self.prepared_game_dir.join("plugins"));
        let max_download_bytes = self.base_config.plugins.max_download_bytes();
        RoomPluginsConfig {
            allow_downloads: self.base_config.plugins.allow_downloads,
            max_download_bytes,
            site: SiteConfig {
                downloads_dir: Some(downloads_dir),
                offered_plugins: self.base_config.plugins.offered_plugins.clone(),
                allow_downloads: Some(self.base_config.plugins.allow_downloads),
                max_download_bytes: Some(max_download_bytes),
                experimental_m3_maps: self.base_config.experimental_m3_maps,
                m3_maps_dir: Some(self.base_config.m3_maps_dir.clone()),
                m3_assets_dir: Some(self.base_config.m3_assets_dir.clone()),
                myth3_data: self.base_config.myth3_data.clone(),
                ..SiteConfig::default()
            },
        }
    }
}

impl RoomBackend for ServerRoomBackend {
    fn spawn_room(
        &self,
        room: &str,
        bind_addr: SocketAddr,
        signal: Arc<RoomSignal>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let mut cfg = self.base_config.clone();
        cfg.port = bind_addr.port();
        let game_dir = self.prepared_game_dir.clone();
        let stop_at_tick = self.stop_at_tick;
        let room_code = room.to_owned();
        let room_invite = self.room_invite_for(&room_code);
        let worker_signal = Arc::clone(&signal);
        let handle = std::thread::Builder::new()
            .name(format!("room-{room_code}"))
            .spawn(move || {
                struct ExitGuard(Arc<RoomSignal>);
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        self.0.exited.store(true, Ordering::Release);
                    }
                }
                let _guard = ExitGuard(Arc::clone(&worker_signal));
                let mut server = match Server::new_with_prepared_dir(cfg, game_dir) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(room = %room_code, error = %e, "room: failed to initialize server");
                        return;
                    }
                };
                server.film_prefix = Some(room_code.clone());
                server.stop_at_tick = stop_at_tick;
                server.room_signal = Some(Arc::clone(&worker_signal));
                server.room_invite = Some(room_invite);
                while !worker_signal.stop.load(Ordering::Acquire) {
                    match server.host_one(bind_addr, None) {
                        Ok(hosted) => {
                            worker_signal.active_players.store(0, Ordering::Release);
                            if worker_signal.stop.load(Ordering::Acquire) {
                                break;
                            }
                            if !hosted.refused.is_empty() {
                                warn!(room = %room_code, "room: start refused in lobby");
                            }
                        }
                        Err(e) => {
                            warn!(room = %room_code, error = %e, "room: host loop exited with error");
                            break;
                        }
                    }
                }
            })
            .context("spawn room worker thread")?;

        let deadline = Instant::now() + WORKER_READY_TIMEOUT;
        while !signal.ready.load(Ordering::Acquire) {
            if signal.exited.load(Ordering::Acquire) {
                let _ = handle.join();
                return Err(anyhow!("room worker exited before binding {bind_addr}"));
            }
            if Instant::now() >= deadline {
                signal.stop.store(true, Ordering::Release);
                let _ = handle.join();
                return Err(anyhow!("room worker timed out waiting to bind {bind_addr}"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(handle)
    }
}
