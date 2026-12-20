use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use mandrake_common::game_options::COOPERATIVE;
use mandrake_common::{FourCC, NativeVfs};
use mandrake_m3_in_m2::M3MapsetCatalog;
use mandrake_net::endpoint::{Endpoint, Event, HostEvent, HostMode, HostOptions};
use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::code;
use mandrake_net::ours::Ours;
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_rec::Recording;
use mandrake_rec::writer::NewGameData;
use mandrake_session::net_game::{FrameStep, NetLoop, PollClock, log_host_event, machine_ticks};
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::game_speed::{GameMode, GameSpeed, NORMAL_INDEX, NetGate};
use mandrake_sim::net_game::NetRole;
use mandrake_sim::{MapSource, Simulation};
use mandrake_tag::{MeshTag, TagArchive, engine_tag_files};
use tracing::{info, warn};

use crate::autohost::{self, Action, Autohost, Seat};
use crate::config::Config;
use crate::metaserver_host::DedicatedMetaserver;
use crate::owner::{Owner, Policy, PolicyKind};

const INITIAL_METASERVER_LOGIN_WAIT: Duration = Duration::from_secs(2);

const COLORS: [u16; 8] = [0; 8];
const POSTGAME: Duration = Duration::from_secs(2);
const OWNER_POSTGAME: Duration = Duration::from_secs(30 * 60);
pub const AUTOHOST_RESTART: Duration = Duration::from_secs(30);
pub(crate) const AUTOHOST_RESTART_LINE: &[u8] = b"Game will restart in 30 seconds.";
const ENDI_LINE_DELAY: Duration = Duration::from_millis(250);
const AUTOHOST_LINE_WAIT: Duration = Duration::from_millis(500);
const FORCED_RESTART: i16 = 3;
pub(crate) const FRAME: Duration = Duration::from_micros(4167);
const LOBBY_POLL: Duration = Duration::from_millis(5);
const POSTGAME_POLL: Duration = Duration::from_millis(10);
const LATENCY_LOG: Duration = Duration::from_secs(10);
const STOP_END_WAIT: Duration = Duration::from_millis(500);
const STOP_FORCED_END_WAIT: Duration = Duration::from_secs(5);
const STOP_FORCED_END_KIND: i16 = 2;

pub struct Server {
    pub config: Config,
    pub game_dir: PathBuf,
    pub description: GameDescription,
    pub games: u32,
    pub stop_at_tick: Option<u32>,
    pub max_games: Option<u32>,
    pub autohost_restart: Duration,
    pub ownerless: bool,
    table: Vec<mandrake_rec::header::MonsterInitializer>,
    pub(crate) tfl_sync_counter: i32,
    pub(crate) tfl_survivors: Vec<mandrake_tfl_sim::MonsterInitializer>,
    pub(crate) tfl_last_players: Vec<i16>,
    pub(crate) m3_foundation_checksum: u32,
    pub(crate) m3_sync_counter: i32,
    pub(crate) m3_veterans: Vec<mandrake_rec::m3::M3MonsterInitializer>,
    pub m3_in_m2_catalog: Option<Arc<M3MapsetCatalog>>,
    pub metaserver: Option<DedicatedMetaserver>,
    pub film_prefix: Option<String>,
    pub room_signal: Option<Arc<RoomSignal>>,
    pub room_invite: Option<RoomInviteInfo>,
    peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInviteInfo {
    pub room: String,
    pub public_host: Option<String>,
}

impl RoomInviteInfo {
    pub fn chat_line(&self) -> String {
        format_room_invite_chat(&self.room, self.public_host.as_deref())
    }
}

pub fn format_room_invite_chat(room: &str, public_host: Option<&str>) -> String {
    match public_host.map(str::trim).filter(|h| !h.is_empty()) {
        Some(host) => format!("Room \"{room}\" - invite friends: https://{host}/join/{room}"),
        None => format!("Room \"{room}\" - share room code \"{room}\" (/join/{room})"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPluginRef {
    pub name: String,
    pub checksum: u32,
}

#[derive(Debug, Default)]
pub struct RoomSignal {
    pub stop: AtomicBool,
    pub ready: AtomicBool,
    pub active_players: AtomicUsize,
    pub bound_port: AtomicU16,
    pub max_players: AtomicU16,
    pub exited: AtomicBool,
    pub active_plugins: std::sync::Mutex<Vec<RoomPluginRef>>,
}

pub(crate) enum Next {
    Leave,
    Lobby {
        endpoint: Endpoint,
        vets: Vec<u8>,
        start_now: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameResult {
    pub film: Option<PathBuf>,
    pub end_tick: u32,
    pub out_of_sync: usize,
    pub owner_left: bool,
    pub stopped: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hosted {
    pub games: Vec<GameResult>,
    pub timed_out: bool,
    pub refused: Vec<String>,
}

enum LobbyEnd {
    Start(NewGameData, Option<Box<Simulation>>),
    StartTfl(mandrake_rec::tfl::TflNewGame),
    StartM3(Box<mandrake_rec::m3::M3RecordingHeader>),
    TimedOut,
    OwnerLeft,
    Shutdown,
    Refused(String),
}

#[derive(Default)]
struct LobbyCarry {
    vets: Option<Vec<u8>>,
    start_now: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlayPhase {
    Active,
    ForcedEnding,
    Barrier { deserted: bool },
}

impl Server {
    pub fn new(config: Config) -> anyhow::Result<Server> {
        let game_dir = config.game_dir()?;
        Self::new_with_prepared_dir(config, game_dir)
    }

    pub fn new_with_prepared_dir(mut config: Config, game_dir: PathBuf) -> anyhow::Result<Server> {
        let mut description = config.description()?;
        let mut m3_foundation_checksum = 0;
        let mut m3_in_m2_catalog: Option<Arc<M3MapsetCatalog>> = None;
        match config.kind {
            GameKind::Tfl => {
                config.tfl_data_words = mandrake_net::tfl::film_checksums(&description);
                let name = crate::tfl_game::check_description_with_name(
                    &game_dir,
                    config.tfl_data_words,
                    &description,
                )
                .map_err(|e| anyhow!("[game]: {e} ({})", game_dir.display()))?;
                description.map_name = name;
            }
            GameKind::Myth2 => {
                if config.game.description_file.is_none()
                    && config.game.map.is_some()
                    && !description
                        .plugins
                        .0
                        .iter()
                        .any(mandrake_session::m3_in_m2::is_m3_virtual_net_plugin)
                    && crate::owner::check_description_with_name(&game_dir, &description).is_err()
                {
                    let mesh = FourCC::new(description.parameters.mesh);
                    let files =
                        engine_tag_files(&game_dir, &[mandrake_session::catalog::DEFAULT_MAPS]);
                    if files.missing_plugins.is_empty()
                        && let Some(path) = files.paths.last()
                        && let Ok(file) = std::fs::File::open(path)
                        && let Ok(archive) = TagArchive::from_reader(Box::new(file))
                        && archive
                            .find_tag_by_id(FourCC::new(*b"mesh"), mesh)
                            .is_some()
                    {
                        let header = archive.header();
                        let plugin_name = mandrake_tag::tag_files::plugin_name(path)
                            .map(|n| mandrake_rec::mac_roman::encode(&n))
                            .unwrap_or_else(|| {
                                mandrake_session::catalog::DEFAULT_MAPS.as_bytes().to_vec()
                            });
                        let default_maps_plugin = mandrake_net::game_description::Plugin {
                            checksum: u32::from_be_bytes(header.checksum),
                            name: plugin_name,
                            url: mandrake_net::player_data::until_nul(&header.description).to_vec(),
                        };
                        description.plugins =
                            mandrake_net::game_description::PluginList::for_entry_point(
                                Some(mandrake_common::game_options::GAMEPLAY_1_8_5 as i16),
                                &[default_maps_plugin],
                            );
                        description.parameters.plugin_count = description.plugins.0.len() as u16;
                    }
                }
                if config.experimental_m3_maps {
                    let mut sources = mandrake_m3_in_m2::discover_m3_assets_with_dirs(
                        Some(&config.m3_assets_dir),
                        Some(&config.m3_maps_dir),
                        config.myth3_data.as_deref(),
                    );
                    if config.myth3_data.is_none()
                        && sources.base.is_none()
                        && let Some(env_dir) = std::env::var_os("MYTH3_DATA_DIR")
                        && !env_dir.is_empty()
                    {
                        let env_path = PathBuf::from(env_dir);
                        sources = mandrake_m3_in_m2::discover_m3_assets_with_dirs(
                            Some(&config.m3_assets_dir),
                            Some(&config.m3_maps_dir),
                            Some(&env_path),
                        );
                    }
                    let catalog = M3MapsetCatalog::build(sources)
                        .map_err(|e| anyhow!("Myth III map catalog: {e}"))?;
                    info!(
                        "server: experimental Myth III maps enabled ({} mapset(s) indexed)",
                        catalog.mapsets.len()
                    );
                    if config.game.description_file.is_none()
                        && config.game.map.is_some()
                        && !description
                            .plugins
                            .0
                            .iter()
                            .any(mandrake_session::m3_in_m2::is_m3_virtual_net_plugin)
                        && crate::owner::check_description_with_name(&game_dir, &description)
                            .is_err()
                    {
                        let mesh = FourCC::new(description.parameters.mesh);
                        if let Some((mapset, map_entry)) = catalog
                            .mapsets
                            .iter()
                            .find_map(|ms| ms.maps.iter().find(|m| m.id == mesh).map(|m| (ms, m)))
                        {
                            description.map_name = mandrake_rec::mac_roman::encode(&map_entry.name);
                            let virtual_plugin =
                                mandrake_session::m3_in_m2::virtual_plugin_for_mapset(mapset);
                            description.plugins =
                                mandrake_net::game_description::PluginList::for_entry_point(
                                    Some(mandrake_common::game_options::GAMEPLAY_1_8_5 as i16),
                                    &[virtual_plugin],
                                );
                            description.parameters.plugin_count =
                                description.plugins.0.len() as u16;
                        }
                    }
                    m3_in_m2_catalog = Some(Arc::new(catalog));
                }
                let checksum =
                    mandrake_tag::tagset::foundation_checksum_with_metaserver(&game_dir, None)
                        .ok()
                        .flatten()
                        .unwrap_or(0);
                if config.game.description_file.is_none() || description.foundation_checksum == 0 {
                    description.foundation_checksum = checksum;
                }
                let name = crate::owner::check_description_with_name_and_m3(
                    &game_dir,
                    &description,
                    m3_in_m2_catalog.as_deref(),
                )
                .map_err(|e| anyhow!("[game]: {e} ({})", game_dir.display()))?;
                if !name.is_empty()
                    && (config.game.map.is_some() || description.map_name.is_empty())
                {
                    description.map_name = name;
                }
            }
            GameKind::Myth3 => {
                let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&game_dir);
                if config.game.description_file.is_none() {
                    description.foundation_checksum = checksum;
                }
                let name =
                    crate::m3_game::check_description_with_name(&game_dir, checksum, &description)
                        .map_err(|e| anyhow!("[game]: {e} ({})", game_dir.display()))?;
                description.map_name = name;
                m3_foundation_checksum = checksum;
            }
        }
        std::fs::create_dir_all(&config.films_dir)
            .with_context(|| format!("films_dir {}", config.films_dir.display()))?;
        let metaserver = config
            .metaserver
            .clone()
            .map(|meta_cfg| DedicatedMetaserver::new(meta_cfg, &config.name, config.kind));
        Ok(Server {
            config,
            game_dir,
            description,
            games: 0,
            stop_at_tick: None,
            max_games: None,
            autohost_restart: AUTOHOST_RESTART,
            ownerless: false,
            table: Vec::new(),
            tfl_sync_counter: 0,
            tfl_survivors: Vec::new(),
            tfl_last_players: Vec::new(),
            m3_foundation_checksum,
            m3_sync_counter: 0,
            m3_veterans: Vec::new(),
            m3_in_m2_catalog,
            metaserver,
            film_prefix: None,
            room_signal: None,
            room_invite: None,
            peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache::default(),
        })
    }

    pub(crate) fn update_room_players(&self, endpoint: &Endpoint) {
        if let Some(signal) = &self.room_signal {
            let count = human_player_count(endpoint);
            signal.active_players.store(count, Ordering::Release);
        }
    }

    fn sync_host_plugins(&self, endpoint: &Endpoint, description: &GameDescription) {
        let max_bytes = self.config.plugins.max_download_bytes();
        endpoint.set_peer_plugin_config(mandrake_net::plugin_transfer::PeerPluginServerConfig {
            allow_peer_uploads: self.config.plugins.allow_peer_uploads,
            max_plugin_bytes: max_bytes,
            ..mandrake_net::plugin_transfer::PeerPluginServerConfig::default()
        });
        let mut room_refs = Vec::new();
        let mut peer_shared = Vec::new();
        let offered = self.config.plugins.offered_plugins.as_deref();
        let mut active_list = description.plugins.clone();
        active_list.remove_gameplay_versions();
        for p in &active_list.0 {
            if p.checksum == 0
                || p.checksum == u32::MAX
                || mandrake_session::net::is_built_in_plugin_name(p.checksum, &p.name)
            {
                continue;
            }
            let raw_name =
                mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&p.name));
            let Ok(clean_name) =
                mandrake_common::plugin_registry::sanitize_peer_plugin_filename(&raw_name)
            else {
                continue;
            };
            if let Some(allow) = offered
                && !allow.iter().any(|a| a.eq_ignore_ascii_case(&clean_name))
            {
                continue;
            }
            room_refs.push(RoomPluginRef {
                name: clean_name.clone(),
                checksum: p.checksum,
            });
            if self.config.plugins.allow_peer_uploads
                && !mandrake_session::m3_in_m2::is_m3_virtual_net_plugin(p)
                && self.config.kind == GameKind::Myth2
            {
                let files = engine_tag_files(&self.game_dir, &[clean_name.as_str()]);
                if files.missing_plugins.is_empty()
                    && let Some(path) = files.paths.last()
                    && let Ok(file) = std::fs::File::open(path)
                    && mandrake_tag::plugin_catalog::verify_myth2_plugin_reader(
                        Box::new(file),
                        &clean_name,
                        Some(p.checksum),
                        max_bytes,
                    )
                    .is_ok()
                    && let Ok(shared) = self.peer_hash_cache.load_shared_plugin(
                        clean_name,
                        p.checksum,
                        path.clone(),
                        max_bytes,
                    )
                {
                    peer_shared.push(shared);
                }
            }
        }
        if let Some(signal) = &self.room_signal {
            *signal
                .active_plugins
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = room_refs;
        }
        endpoint.set_peer_shared_plugins(peer_shared);
    }

    pub(crate) fn room_should_stop(&self) -> bool {
        self.room_signal
            .as_ref()
            .is_some_and(|signal| signal.stop.load(Ordering::Acquire))
    }

    pub(crate) fn film_name(&self) -> String {
        match &self.film_prefix {
            Some(prefix) => format!("Server Game {prefix} {}", self.games),
            None => format!("Server Game {}", self.games),
        }
    }

    fn policy(&self) -> Policy {
        Policy {
            password: self.config.game.password.as_bytes().to_vec(),
            max_players: self.description.parameters.max_players,
            kind: match self.config.kind {
                GameKind::Myth2 => PolicyKind::Myth2,
                GameKind::Tfl => PolicyKind::Tfl(self.config.tfl_data_words),
                GameKind::Myth3 => PolicyKind::Myth3(self.m3_foundation_checksum),
            },
            m3_in_m2_catalog: self.m3_in_m2_catalog.clone(),
        }
    }

    fn options(&self) -> HostOptions {
        let name = self.config.name.as_bytes();
        let mut player = PlayerData::new(name, name, COLORS);
        player.field_22 = mandrake_net::ours::SERVER_MARK;
        match self.config.kind {
            GameKind::Tfl => {
                player.version = mandrake_net::player_data::TFL_PLAYER_VERSION;
            }
            GameKind::Myth3 => {
                player.version = mandrake_net::player_data::M3_PLAYER_VERSION;
                player.build = mandrake_net::player_data::M3_BUILD_NUMBER;
            }
            GameKind::Myth2 => {}
        }
        if let Some(meta) = &self.metaserver {
            player.metaserver = 1;
            player.metaserver_id = meta.user_id().unwrap_or(0) as i32;
        }
        HostOptions {
            player: JoinRequest {
                name: name.to_vec(),
                password: Vec::new(),
                player,
            },
            password: self.config.game.password.as_bytes().to_vec(),
            description: self.description.clone(),
        }
    }

    pub fn host_one(
        &mut self,
        addr: SocketAddr,
        lobby_timeout: Option<Duration>,
    ) -> anyhow::Result<Hosted> {
        let clock = Instant::now();
        if let Some(meta) = &mut self.metaserver {
            meta.wait_initial_login(INITIAL_METASERVER_LOGIN_WAIT);
        }
        let mode = if self.config.kind == GameKind::Tfl {
            HostMode::tfl(self.config.tfl_wire)
        } else if self.metaserver.is_some() {
            HostMode::METASERVER.with_kind(self.config.kind)
        } else {
            HostMode::LAN.with_kind(self.config.kind)
        };
        let mut endpoint = Endpoint::host_at_with_mode(addr, self.options(), mode, 0)
            .map_err(|e| anyhow!("listening on {addr}: {e}"))?;
        anyhow::ensure!(
            endpoint.as_host().is_some_and(|h| h.is_dedicated()),
            "the host isn't a dedicated server's"
        );
        let d = &self.description;
        info!(
            "lobby: listening on {:?}: \"{}\", map {:?}, type {}, time limit {}, at most {} players",
            endpoint.listen_addr(),
            String::from_utf8_lossy(&d.game_name),
            String::from_utf8_lossy(&d.parameters.mesh),
            d.parameters.game_type,
            d.parameters.time_limit,
            d.parameters.max_players
        );
        let options = d.parameters.options;
        let own = endpoint.joiner().local_record().flags;
        info!("lobby: the server is player 0, record flags {own:#x}, game options {options:#x}");
        let mut owner = Owner::default();
        let mut hosted = Hosted::default();
        let mut carry = LobbyCarry::default();
        let bound_port = endpoint.listen_addr().map_or(addr.port(), |a| a.port());
        if let Some(signal) = &self.room_signal {
            signal.bound_port.store(bound_port, Ordering::Release);
            signal.max_players.store(
                u16::try_from(d.parameters.max_players.max(0)).unwrap_or(16),
                Ordering::Release,
            );
            signal
                .active_players
                .store(human_player_count(&endpoint), Ordering::Release);
            signal.ready.store(true, Ordering::Release);
        }
        let init_policy = self.policy();
        if let Some(meta) = &mut self.metaserver {
            let port = meta.advertised_port(bound_port);
            let (desc, locked) =
                metaserver_game_snapshot(endpoint.as_host().expect("a host"), &owner, &init_policy);
            meta.on_lobby_open(port, desc, locked);
        }
        loop {
            let end = self.lobby(
                &mut endpoint,
                clock,
                lobby_timeout,
                &mut owner,
                &carry,
                &mut hosted.refused,
            )?;
            let (game, preloaded) = match end {
                LobbyEnd::Start(game, sim) => (game, sim),
                LobbyEnd::StartTfl(game) => {
                    self.games += 1;
                    let (result, next) = self.play_tfl(endpoint, clock, game, &mut owner)?;
                    hosted.games.push(result);
                    match next {
                        Next::Lobby { endpoint: e, .. } => {
                            endpoint = e;
                            carry = LobbyCarry {
                                vets: Some(Vec::new()),
                                start_now: false,
                            };
                            continue;
                        }
                        Next::Leave => return Ok(hosted),
                    }
                }
                LobbyEnd::StartM3(game) => {
                    let start_policy = self.policy();
                    let lobby_players: Vec<PlayerData> = endpoint
                        .as_host()
                        .expect("a host")
                        .topology()
                        .joined()
                        .map(|p| p.data.clone())
                        .collect();
                    if let Some(meta) = &mut self.metaserver {
                        let host = endpoint.as_host().expect("a host");
                        let (desc, locked) = metaserver_game_snapshot(host, &owner, &start_policy);
                        let player_ids = metaserver_player_ids(host);
                        meta.on_game_start(desc, locked, player_ids);
                    }
                    self.games += 1;
                    let (result, next) =
                        self.play_m3(endpoint, clock, *game, lobby_players, &mut owner)?;
                    hosted.games.push(result);
                    match next {
                        Next::Lobby {
                            endpoint: e,
                            vets: v,
                            start_now: now,
                        } => {
                            let lobby_policy = self.policy();
                            if let Some(meta) = &mut self.metaserver {
                                let (desc, locked) = metaserver_game_snapshot(
                                    e.as_host().expect("a host"),
                                    &owner,
                                    &lobby_policy,
                                );
                                meta.on_return_to_lobby(desc, locked);
                            }
                            endpoint = e;
                            carry = LobbyCarry {
                                vets: Some(v),
                                start_now: now,
                            };
                            continue;
                        }
                        Next::Leave => {
                            if let Some(meta) = &mut self.metaserver {
                                meta.on_lobby_close();
                            }
                            return Ok(hosted);
                        }
                    }
                }
                LobbyEnd::TimedOut => {
                    info!("lobby: no start in {lobby_timeout:?}");
                    hosted.timed_out = true;
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_lobby_close();
                    }
                    endpoint.leave();
                    return Ok(hosted);
                }
                LobbyEnd::OwnerLeft => {
                    info!("lobby: the owner left: the game ends for everyone");
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_lobby_close();
                    }
                    endpoint.leave();
                    return Ok(hosted);
                }
                LobbyEnd::Shutdown => {
                    info!("lobby: room stopped by manager");
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_lobby_close();
                    }
                    endpoint.leave();
                    return Ok(hosted);
                }
                LobbyEnd::Refused(why) => {
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_lobby_close();
                    }
                    endpoint.leave();
                    hosted.games.push(GameResult::refused(why));
                    return Ok(hosted);
                }
            };
            let start_policy = self.policy();
            if let Some(meta) = &mut self.metaserver {
                let host = endpoint.as_host().expect("a host");
                let (desc, locked) = metaserver_game_snapshot(host, &owner, &start_policy);
                let player_ids = metaserver_player_ids(host);
                meta.on_game_start(desc, locked, player_ids);
            }
            self.games += 1;
            let (result, next) = self.play(endpoint, clock, game, preloaded, &mut owner)?;
            hosted.games.push(result);
            match next {
                Next::Lobby {
                    endpoint: e,
                    vets: v,
                    start_now: now,
                } => {
                    let lobby_policy = self.policy();
                    if let Some(meta) = &mut self.metaserver {
                        let (desc, locked) = metaserver_game_snapshot(
                            e.as_host().expect("a host"),
                            &owner,
                            &lobby_policy,
                        );
                        meta.on_return_to_lobby(desc, locked);
                    }
                    endpoint = e;
                    carry = LobbyCarry {
                        vets: Some(v),
                        start_now: now,
                    };
                }
                Next::Leave => {
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_lobby_close();
                    }
                    return Ok(hosted);
                }
            }
        }
    }

    fn lobby(
        &mut self,
        endpoint: &mut Endpoint,
        clock: Instant,
        lobby_timeout: Option<Duration>,
        owner: &mut Owner,
        carry: &LobbyCarry,
        refused: &mut Vec<String>,
    ) -> anyhow::Result<LobbyEnd> {
        let vets = &carry.vets;
        let opened = clock.elapsed();
        let policy = self.policy();
        let cooperative = endpoint
            .as_host()
            .is_some_and(|h| h.lobby().description().parameters.options & COOPERATIVE != 0);
        let mut rule = Autohost::new(opened.as_millis() as u64);
        let mut started = false;
        let mut preloaded: Option<(NewGameData, Box<Simulation>)> = None;
        let kind = self.config.kind;
        if carry.start_now {
            let host = endpoint.as_host_mut().expect("a host");
            info!(
                "lobby: Restart: the next game starts at once (vets {} bytes)",
                vets.as_ref().map_or(0, Vec::len)
            );
            match self.start_loaded(host, vets) {
                Ok(loaded) => {
                    preloaded = loaded;
                    started = true;
                }
                Err(why) => refuse_start(host, owner, why, refused),
            }
            endpoint.flush();
        }
        let mut autohost_start: Option<(Vec<i32>, Instant, bool)> = None;
        let mut latencies_logged = Instant::now();
        let desc = endpoint
            .as_host()
            .expect("a host")
            .lobby()
            .description()
            .clone();
        self.sync_host_plugins(endpoint, &desc);
        loop {
            let now = clock.elapsed().as_millis() as u64;
            self.update_room_players(endpoint);
            if self.room_should_stop() {
                return Ok(LobbyEnd::Shutdown);
            }
            if lobby_timeout.is_some_and(|t| clock.elapsed() - opened > t) {
                return Ok(LobbyEnd::TimedOut);
            }
            for event in endpoint.poll(now) {
                match event {
                    Event::Configuration {
                        flags: 0,
                        code: code::START,
                        ..
                    } if started && kind == GameKind::Tfl => {
                        return Ok(match endpoint.joiner().tfl_new_game() {
                            Some(Ok(g)) => LobbyEnd::StartTfl(g),
                            other => {
                                let why = format!("no TFL new-game data at the start: {other:?}");
                                warn!(
                                    "lobby: the start is refused, every player is dropped: {why}"
                                );
                                LobbyEnd::Refused(why)
                            }
                        });
                    }
                    Event::Configuration {
                        flags: 0,
                        code: code::START,
                        ..
                    } if started && kind == GameKind::Myth3 => {
                        return Ok(match endpoint.joiner().m3_new_game() {
                            Some(Ok(g)) => LobbyEnd::StartM3(Box::new(g)),
                            other => {
                                let why =
                                    format!("no Myth III new-game data at the start: {other:?}");
                                warn!(
                                    "lobby: the start is refused, every player is dropped: {why}"
                                );
                                LobbyEnd::Refused(why)
                            }
                        });
                    }
                    Event::Configuration {
                        flags: 0,
                        code: code::START,
                        ..
                    } if started => {
                        let game = match endpoint.joiner().new_game_data() {
                            Some(Ok(g)) => g,
                            other => {
                                let why = format!("no new-game data at the start: {other:?}");
                                warn!(
                                    "lobby: the start is refused, every player is dropped: {why}"
                                );
                                return Ok(LobbyEnd::Refused(why));
                            }
                        };
                        endpoint.joiner_mut().new_map();
                        info!("game: starts, seed {:#x}", game.seed());
                        let sim = match preloaded.take() {
                            Some((g, sim)) if g == game => Some(sim),
                            Some(_) => {
                                warn!(
                                    "game: the start's new-game data isn't the one the map was \
                                     loaded from: it is loaded again"
                                );
                                None
                            }
                            None => None,
                        };
                        return Ok(LobbyEnd::Start(game, sim));
                    }
                    Event::Chat { ref chat, .. }
                        if mandrake_net::player_data::until_nul(&chat.name) == autohost::NAME =>
                    {
                        if let Some((_, _, back)) = &mut autohost_start {
                            *back = true;
                        }
                        log_event(&event);
                    }
                    other => log_event(&other),
                }
            }
            let mut meta_dirty = false;
            let mut plugins_dirty = false;
            let host = endpoint.as_host_mut().expect("a host");
            for e in host.take_events() {
                match e {
                    HostEvent::Ours {
                        from,
                        ours: Ours::Game { kind },
                    } => owner.game(from, kind),
                    HostEvent::Ours {
                        from,
                        ours: Ours::Hello { version },
                    } => {
                        let in_lobby = !started && autohost_start.is_none() && !self.ownerless;
                        owner.hello(host, from, version, in_lobby, self.config.kind);
                        if owner.id().is_some()
                            && let Some(Action::Say(text)) = rule.abort()
                        {
                            info!("lobby: Autohost: {text}");
                            host.chat_as(autohost::NAME, text.as_bytes());
                        }
                        if let Some(url) = self.config.effective_download_url() {
                            host.send_ours(from, Ours::Downloads(url.as_bytes().to_vec()));
                        }
                    }
                    HostEvent::Ours { from, ours } => {
                        if owner.request(host, &self.game_dir, &policy, from, ours) {
                            meta_dirty = true;
                            plugins_dirty = true;
                        }
                    }
                    HostEvent::ConfigurationRequest {
                        from,
                        code: code::START,
                        ..
                    } if owner.is(from) && !started => {
                        let kind = self.config.kind;
                        let unready: Vec<u8> = host
                            .topology()
                            .joined()
                            .filter(|p| {
                                p.id != 0
                                    && p.id != u16::from(from)
                                    && !autohost::counts_ready(kind, p.data.ready)
                            })
                            .map(|p| p.id as u8)
                            .collect();
                        if unready.is_empty() {
                            info!(
                                "lobby: the owner's Start (after a game: {}, vets {} bytes)",
                                vets.is_some(),
                                vets.as_ref().map_or(0, Vec::len)
                            );
                            match self.start_loaded(host, vets) {
                                Ok(loaded) => {
                                    preloaded = loaded;
                                    started = true;
                                }
                                Err(why) => refuse_start(host, owner, why, refused),
                            }
                        } else {
                            warn!("lobby: the owner's Start refused: {unready:?} aren't ready");
                        }
                    }
                    HostEvent::Joined { id, .. } => {
                        meta_dirty = true;
                        if !started
                            && id != 0
                            && let Some(invite) = &self.room_invite
                        {
                            let line = invite.chat_line();
                            info!("lobby: room invite to player {id}: {line}");
                            host.chat_as_to(
                                crate::owner::SERVER_NAME,
                                mandrake_net::lobby::ChatTo::Player(u16::from(id)),
                                line.as_bytes(),
                            );
                        }
                        log_host_event("", &e, None);
                    }
                    HostEvent::PlayerLeft { id, joined, .. } => {
                        let was_owner = owner.left(id);
                        log_host_event("", &e, None);
                        if was_owner {
                            return Ok(LobbyEnd::OwnerLeft);
                        }
                        if joined {
                            meta_dirty = true;
                        }
                    }
                    other => log_host_event("", &other, None),
                }
            }
            let line_passed_on = autohost_start
                .as_ref()
                .is_some_and(|(_, said, back)| *back || said.elapsed() >= AUTOHOST_LINE_WAIT);
            if line_passed_on && let Some((unready, _, _)) = autohost_start.take() {
                for id in unready {
                    info!("lobby: player {id} isn't ready: removed");
                    host.kick(id as u8);
                }
                match self.start_loaded(host, vets) {
                    Ok(loaded) => {
                        preloaded = loaded;
                        started = true;
                        info!("lobby: Start");
                    }
                    Err(why) => {
                        refuse_start(host, owner, why, refused);
                        rule = Autohost::new(clock.elapsed().as_millis() as u64);
                    }
                }
            } else if owner.id().is_none() && !started && autohost_start.is_none() {
                let seats: Vec<Seat> = host
                    .topology()
                    .joined()
                    .map(|p| Seat {
                        id: i32::from(p.id),
                        team: p.data.team,
                        ready: autohost::counts_ready(self.config.kind, p.data.ready),
                    })
                    .collect();
                for action in rule.poll(now, &seats, 0, cooperative) {
                    match action {
                        Action::Say(text) => {
                            info!("lobby: Autohost: {text}");
                            host.chat_as(autohost::NAME, text.as_bytes());
                        }
                        Action::Start { unready } => {
                            autohost_start = Some((unready, Instant::now(), false))
                        }
                    }
                }
            }
            if plugins_dirty {
                let updated_desc = endpoint
                    .as_host()
                    .expect("a host")
                    .lobby()
                    .description()
                    .clone();
                self.sync_host_plugins(endpoint, &updated_desc);
            }
            if let Some(meta) = &mut self.metaserver {
                let (accepting, update) = {
                    let host = endpoint.as_host().expect("a host");
                    let accepting = !started && host.topology().accepting();
                    let update = meta_dirty.then(|| metaserver_game_snapshot(host, owner, &policy));
                    (accepting, update)
                };
                if let Some((desc, locked)) = update {
                    meta.update_game(desc, locked);
                }
                meta.poll(Some(endpoint), accepting);
            }
            endpoint.flush();
            if latencies_logged.elapsed() >= LATENCY_LOG {
                latencies_logged = Instant::now();
                log_round_trips(endpoint);
            }
            endpoint.wait(LOBBY_POLL);
        }
    }

    fn play(
        &mut self,
        endpoint: Endpoint,
        clock: Instant,
        game: NewGameData,
        preloaded: Option<Box<Simulation>>,
        owner: &mut Owner,
    ) -> anyhow::Result<(GameResult, Next)> {
        let mut sim = match preloaded {
            Some(sim) => *sim,
            None => {
                let header = mandrake_net::client::film(game.clone(), &[], 0, b"Network Game");
                let loading = Instant::now();
                match start_sim_with_m3(
                    &header,
                    &self.game_dir,
                    &self.table,
                    self.m3_in_m2_catalog.as_deref(),
                ) {
                    Ok(sim) => {
                        info!(
                            "game: the map is loaded in {} ms",
                            loading.elapsed().as_millis()
                        );
                        sim
                    }
                    Err(e) => {
                        let why = format!("{e:#}");
                        warn!("game: the start is refused, every player is dropped: {why}");
                        endpoint.leave();
                        return Ok((GameResult::refused(why), Next::Leave));
                    }
                }
            }
        };
        sim.recorded_commands = Some(Vec::new());
        let recording_name = format!("Server Game {}", self.games);
        if let Some(meta) = &mut self.metaserver {
            meta.on_sim_loaded(&sim, &game, &self.table, recording_name.as_bytes());
        }
        let mut net = Net::new(endpoint, clock);
        net.core.map_loaded();
        let mut speed = GameSpeed::new(GameMode::Network, false, NORMAL_INDEX);
        let mut polls_clock = PollClock::new(net.core.elapsed());
        let mut film: Option<PathBuf> = None;
        let mut phase = PlayPhase::Active;
        let mut stop = Stop::default();
        let mut owner_notified = false;
        let make_result = |sim: &Simulation,
                           film: Option<PathBuf>,
                           owner_left: bool,
                           stopped: Option<String>| GameResult {
            film,
            end_tick: sim.current_tick,
            out_of_sync: sim.out_of_sync.len(),
            owner_left,
            stopped,
        };
        loop {
            let begun = Instant::now();
            if net.poll(&mut sim, owner) {
                info!("game: begins");
                polls_clock = PollClock::new(net.core.elapsed());
            }
            if let Some(kind) = net.force_end.take() {
                net.owner_force_end(&mut sim, owner, kind, stop.why.is_some());
            }
            let polls = if net.core.started {
                polls_clock.polls(net.core.elapsed())
            } else {
                0
            };
            let mut frame = net.core.frame(
                &mut SimNet(&mut sim),
                &mut Pace {
                    speed: &mut speed,
                    gate: &mut net.gate,
                },
                polls,
            );
            while frame.next_body(&mut SimNet(&mut sim)) {
                log_tick_commands(&sim);
                sim.step();
            }
            let step = frame.step;
            net.after_batch(&mut sim, step);
            self.update_room_players(&net.core.endpoint);
            if let Some(meta) = &mut self.metaserver {
                if let Some(cmds) = sim.recorded_commands.as_deref() {
                    meta.on_sim_commands(cmds);
                }
                meta.poll(None, false);
            }
            if self.room_should_stop() && stop.why.is_none() {
                stop.why = Some("room stopped".to_owned());
                let end = sim.current_tick;
                film = self.write_film(&game, &mut sim, end);
                if let Some(meta) = &mut self.metaserver {
                    meta.on_game_end(&sim, &game, end);
                }
                log_out_of_sync(&sim);
                net.core.endpoint.leave();
                return Ok((
                    make_result(&sim, film, net.owner_left, stop.why),
                    Next::Leave,
                ));
            }
            if self.stop_at_tick.is_some_and(|t| sim.current_tick >= t) && sim.engine_stop.is_none()
            {
                sim.engine_stop = Some(mandrake_sim::engine_rng::Unmodelled::new(
                    0,
                    "a stop given by the test (stop_at_tick)",
                ));
            }
            let game_over = sim.engine.game.game_over;
            let in_barrier = matches!(phase, PlayPhase::Barrier { .. });
            if let (Some(why), None, false) = (&sim.engine_stop, &stop.why, game_over || in_barrier)
            {
                let why = why.to_string();
                warn!(
                    "game: the sim stopped at {why}, tick {}: the game ends for everyone",
                    sim.current_tick
                );
                let sent = phase == PlayPhase::ForcedEnding
                    || (net.core.started && stop.send_forced_end(&mut net));
                stop.why = Some(why);
                if sent {
                    phase = PlayPhase::ForcedEnding;
                } else {
                    warn!("game: no forced end can be sent: every player is dropped");
                    let end = sim.current_tick;
                    film = self.write_film(&game, &mut sim, end);
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_game_end(&sim, &game, end);
                    }
                    log_out_of_sync(&sim);
                    net.core.endpoint.leave();
                    return Ok((make_result(&sim, film, false, stop.why), Next::Leave));
                }
            }
            if phase == PlayPhase::ForcedEnding
                && stop.due(net.forced_end_stamped)
                && !net.core.is_over()
            {
                let end = net
                    .forced_end_tick
                    .map_or(sim.current_tick, |t| t.max(sim.current_tick));
                film = self.write_film(&game, &mut sim, end);
                if let Some(meta) = &mut self.metaserver {
                    meta.on_game_end(&sim, &game, end);
                }
                net.core.map_over();
                phase = PlayPhase::Barrier { deserted: false };
            }
            if net.owner_left && !owner_notified {
                owner_notified = true;
                info!(
                    "game: the owner left at tick {}: the game ends for everyone",
                    sim.current_tick
                );
                if !game_over
                    && phase == PlayPhase::Active
                    && net.core.started
                    && stop.send_forced_end(&mut net)
                {
                    info!("game: the forced end goes out for the owner's leaving");
                    phase = PlayPhase::ForcedEnding;
                }
            }
            if owner_notified && !game_over && phase == PlayPhase::Active {
                let end = sim.current_tick;
                film = self.write_film(&game, &mut sim, end);
                if let Some(meta) = &mut self.metaserver {
                    meta.on_game_end(&sim, &game, end);
                }
                log_out_of_sync(&sim);
                net.core.endpoint.leave();
                return Ok((make_result(&sim, film, true, stop.why), Next::Leave));
            }
            if !matches!(phase, PlayPhase::Barrier { .. }) {
                let deserted =
                    phase == PlayPhase::Active && net.core.started && alone(&net.core.endpoint);
                if game_over || deserted {
                    if deserted {
                        info!(
                            "game: every player has left at tick {}: the game ends",
                            sim.current_tick
                        );
                    }
                    let end = sim.current_tick;
                    film = self.write_film(&game, &mut sim, end);
                    if let Some(meta) = &mut self.metaserver {
                        meta.on_game_end(&sim, &game, end);
                    }
                    net.core.map_over();
                    phase = PlayPhase::Barrier { deserted };
                }
            }
            let done = net.core.ended
                || matches!(
                    phase,
                    PlayPhase::Barrier { deserted }
                        if net.core.end_given_up()
                            || deserted
                            || (stop.sent.is_some() && alone(&net.core.endpoint))
                );
            if done {
                let oos = sim.out_of_sync.len();
                info!(
                    "game: done at tick {}: {} commands received, {} sent, {} out of sync",
                    sim.current_tick, net.core.received, net.core.sent, oos
                );
                log_out_of_sync(&sim);
                let owner_left = net.owner_left;
                let result = make_result(&sim, film, owner_left, stop.why);
                let forced = sim.net.as_ref().map_or(0, |n| n.forced_end);
                let more = self.max_games.is_none_or(|n| self.games < n);
                let (restart, start_now) = if !owner_left
                    && !alone(&net.core.endpoint)
                    && more
                    && forced == FORCED_RESTART
                {
                    info!("game: Restart: no endi, the next game starts at once");
                    (true, true)
                } else {
                    let mut post = Myth2Postgame {
                        net: &mut net,
                        metaserver: self.metaserver.as_mut(),
                        room_signal: self.room_signal.as_deref(),
                    };
                    (
                        run_postgame(
                            &mut post,
                            owner,
                            owner_left,
                            more,
                            self.games,
                            self.autohost_restart,
                        ),
                        false,
                    )
                };
                self.table = sim.monster_initializers();
                if restart {
                    let vets = mandrake_rec::writer::initializer_block(&self.table);
                    return Ok((
                        result,
                        Next::Lobby {
                            endpoint: net.core.endpoint,
                            vets,
                            start_now,
                        },
                    ));
                }
                net.core.endpoint.leave();
                return Ok((result, Next::Leave));
            }
            if let Some(rest) = FRAME.checked_sub(begun.elapsed()) {
                net.core.endpoint.wait(rest);
            }
        }
    }

    fn start_loaded(
        &self,
        host: &mut mandrake_net::endpoint::Host,
        vets: &Option<Vec<u8>>,
    ) -> Result<Option<(NewGameData, Box<Simulation>)>, String> {
        let mut after_game = vets.is_some();
        if self.config.kind == GameKind::Tfl && after_game {
            let mut now: Vec<i16> = host
                .topology()
                .joined()
                .filter(|p| p.id != 0)
                .map(|p| p.id as i16)
                .collect();
            let mut last = self.tfl_last_players.clone();
            now.sort_unstable();
            last.sort_unstable();
            if now != last {
                info!(
                    "lobby: the players aren't the last game's ({last:?}, now {now:?}): no veterans"
                );
                after_game = false;
            }
        }
        host.set_after_game(after_game);
        host.set_vets(vets.clone());
        let ticks = machine_ticks(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default(),
        );
        if self.config.kind == GameKind::Tfl {
            crate::tfl_game::check_description(
                &self.game_dir,
                self.config.tfl_data_words,
                host.lobby().description(),
            )?;
            host.start(ticks);
            return Ok(None);
        }
        if self.config.kind == GameKind::Myth3 {
            crate::m3_game::check_description(
                &self.game_dir,
                self.m3_foundation_checksum,
                host.lobby().description(),
            )?;
            match host.m3_start_preview(ticks) {
                Some(Ok(_)) => {}
                other => {
                    return Err(format!(
                        "no Myth III new-game data for the start: {other:?}"
                    ));
                }
            }
            host.start(ticks);
            return Ok(None);
        }
        let game = match host.start_preview(ticks) {
            Some(Ok(g)) => g,
            other => return Err(format!("no new-game data for the start: {other:?}")),
        };
        let header = mandrake_net::client::film(game.clone(), &[], 0, b"Network Game");
        let loading = Instant::now();
        let sim = start_sim_with_m3(
            &header,
            &self.game_dir,
            &self.table,
            self.m3_in_m2_catalog.as_deref(),
        )
        .map_err(|e| format!("{e:#}"))?;
        info!(
            "lobby: the map is loaded in {} ms, before the Start",
            loading.elapsed().as_millis()
        );
        host.start(ticks);
        Ok(Some((game, Box::new(sim))))
    }

    fn write_film(
        &self,
        game: &NewGameData,
        sim: &mut Simulation,
        end_tick: u32,
    ) -> Option<PathBuf> {
        let commands = sim.recorded_commands.clone().unwrap_or_default();
        let mut recorder = mandrake_rec::writer::Recorder::new(game.clone(), &self.table);
        for c in &commands {
            recorder.record_packet(c);
        }
        let data = recorder.finish(end_tick);
        let name = self.film_name();
        let file = mandrake_rec::writer::film_file(
            name.as_bytes(),
            mandrake_rec::writer::subgroup_for_name(name.as_bytes(), &[]),
            &data,
        );
        self.save_film("m2rec", &file, end_tick, commands.len())
    }

    pub(crate) fn save_film(
        &self,
        ext: &str,
        data: &[u8],
        end_tick: u32,
        commands: usize,
    ) -> Option<PathBuf> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let file_name = match &self.film_prefix {
            Some(prefix) => format!("{prefix}-{:03}-{stamp}.{ext}", self.games),
            None => format!("{:03}-{stamp}.{ext}", self.games),
        };
        let path = self.config.films_dir.join(file_name);
        match std::fs::write(&path, data) {
            Ok(()) => {
                info!(
                    "game: the film ends at tick {end_tick} with {commands} commands: {}",
                    path.display()
                );
                Some(path)
            }
            Err(e) => {
                warn!("game: could not write film {}: {e}", path.display());
                None
            }
        }
    }
}

impl GameResult {
    pub(crate) fn refused(why: String) -> GameResult {
        GameResult {
            film: None,
            end_tick: 0,
            out_of_sync: 0,
            owner_left: false,
            stopped: Some(why),
        }
    }
}

fn refuse_start(
    host: &mut mandrake_net::endpoint::Host,
    owner: &Owner,
    why: String,
    refused: &mut Vec<String>,
) {
    warn!("lobby: the start is refused, the players stay in the lobby: {why}");
    const LINE: &[u8] = b"Cannot start: the map doesn't load on the server.";
    match owner.id() {
        Some(id) => host.chat_as_to(
            crate::owner::SERVER_NAME,
            mandrake_net::lobby::ChatTo::Player(u16::from(id)),
            LINE,
        ),
        None => host.chat_as(autohost::NAME, LINE),
    }
    refused.push(why);
}

#[derive(Default)]
struct Stop {
    why: Option<String>,
    sent: Option<Instant>,
}

impl Stop {
    fn send_forced_end(&mut self, net: &mut Net) -> bool {
        let [hi, lo] = STOP_FORCED_END_KIND.to_be_bytes();
        let sent = net
            .core
            .endpoint
            .joiner_mut()
            .send_command(mandrake_sim::net_game::FORCED_ENDGAME, vec![hi, lo, 0, 0]);
        if sent {
            self.sent = Some(Instant::now());
            net.core.endpoint.flush();
        }
        sent
    }

    fn due(&self, stamped: Option<Instant>) -> bool {
        match (self.sent, stamped) {
            (Some(_), Some(at)) => at.elapsed() >= STOP_END_WAIT,
            (Some(sent), None) => sent.elapsed() >= STOP_FORCED_END_WAIT,
            (None, _) => false,
        }
    }
}

mandrake_session::net_sim_adapters!(pub, Simulation, GameSpeed, NetGate);

struct Net {
    core: NetLoop,
    gate: NetGate,
    owner_left: bool,
    forced_end_stamped: Option<Instant>,
    forced_end_tick: Option<u32>,
    force_end: Option<i16>,
}

impl Net {
    fn new(endpoint: Endpoint, clock: Instant) -> Net {
        Net {
            core: NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "game"),
            gate: NetGate::new_map(),
            owner_left: false,
            forced_end_stamped: None,
            forced_end_tick: None,
            force_end: None,
        }
    }

    fn host_events(&mut self, owner: &mut Owner, tick: Option<u32>) {
        for e in self.host().take_events() {
            match e {
                HostEvent::PlayerLeft { id, .. } => {
                    if owner.left(id) {
                        self.owner_left = true;
                    }
                }
                HostEvent::Ours {
                    from,
                    ours: Ours::ForceEnd { kind },
                } if tick.is_some() => {
                    if owner.is(from) && matches!(kind, 2 | 3) {
                        info!("game: the owner's forced end, kind {kind}, at tick {tick:?}");
                        self.force_end = Some(kind);
                    } else {
                        warn!("game: player {from}'s forced end, kind {kind}, ignored");
                    }
                    continue;
                }
                _ => {}
            }
            log_host_event("", &e, tick);
        }
    }

    fn owner_force_end(&mut self, sim: &mut Simulation, owner: &Owner, kind: i16, stopped: bool) {
        let over = sim.engine.game.game_over;
        let queued = self.core.started && !over && !stopped && sim.force_network_endgame(kind);
        info!(
            "game: the owner's forced end, kind {kind}, at tick {} (queued: {queued})",
            sim.current_tick
        );
        if !queued && let Some(id) = owner.id() {
            let line: &[u8] = if kind == 2 {
                b"Cannot rehost at this time."
            } else {
                b"Cannot restart at this time."
            };
            self.host().chat_as_to(
                crate::owner::SERVER_NAME,
                mandrake_net::lobby::ChatTo::Player(u16::from(id)),
                line,
            );
        }
    }

    fn host(&mut self) -> &mut mandrake_net::endpoint::Host {
        self.core.endpoint.as_host_mut().expect("a host")
    }

    fn poll(&mut self, sim: &mut Simulation, owner: &mut Owner) -> bool {
        let (forced_stamped, forced_tick) =
            (&mut self.forced_end_stamped, &mut self.forced_end_tick);
        let (news, events) = self.core.poll_events(Some(&mut SimNet(sim)), |c| {
            if c.kind == mandrake_sim::net_game::FORCED_ENDGAME {
                info!(
                    "game: forced end from player {} stamped tick {}",
                    c.player, c.tick
                );
                forced_stamped.get_or_insert_with(Instant::now);
                forced_tick.get_or_insert(c.tick.max(0) as u32);
            }
        });
        for event in &events {
            if !matches!(event, Event::Commands { .. } | Event::AllSynced { .. }) {
                log_event(event);
            }
        }
        self.host_events(owner, Some(sim.current_tick));
        self.core.end_poll(Some(&mut SimNet(sim)));
        news.started
    }

    fn after_batch(&mut self, sim: &mut Simulation, step: FrameStep) {
        sim.net_end_of_batch(step.requested);
        let tick = sim.current_tick;
        self.core.send_outgoing(&mut SimNet(sim), Vec::new(), |c| {
            tracing::debug!("game: sent {} at tick {tick}", c.command_type.name())
        });
        if self.core.lead_log_due(tick) {
            info!(
                "game: tick {tick} horizon {} lead {} fill {} starvations {}",
                sim.net_horizon().unwrap_or(0),
                self.gate.lead,
                u8::from(self.gate.fill),
                self.gate.starvations()
            );
        }
    }
}

impl Postgame for Net {
    fn poll(&mut self) -> Vec<HostEvent> {
        let (_, events) = self.core.poll_events(None, |_| {});
        for event in &events {
            log_event(event);
        }
        let host_events = self.host().take_events();
        self.core.end_poll(None);
        host_events
    }

    fn endpoint(&self) -> &Endpoint {
        &self.core.endpoint
    }

    fn endpoint_mut(&mut self) -> &mut Endpoint {
        &mut self.core.endpoint
    }
}

struct Myth2Postgame<'a> {
    net: &'a mut Net,
    metaserver: Option<&'a mut DedicatedMetaserver>,
    room_signal: Option<&'a RoomSignal>,
}

impl Postgame for Myth2Postgame<'_> {
    fn poll(&mut self) -> Vec<HostEvent> {
        let events = <Net as Postgame>::poll(self.net);
        if let Some(signal) = self.room_signal {
            signal
                .active_players
                .store(human_player_count(self.endpoint()), Ordering::Release);
        }
        if let Some(meta) = self.metaserver.as_deref_mut() {
            meta.poll(None, false);
        }
        events
    }

    fn should_stop(&self) -> bool {
        self.room_signal
            .is_some_and(|signal| signal.stop.load(Ordering::Acquire))
    }

    fn endpoint(&self) -> &Endpoint {
        self.net.endpoint()
    }

    fn endpoint_mut(&mut self) -> &mut Endpoint {
        self.net.endpoint_mut()
    }
}

fn metaserver_game_snapshot(
    host: &mandrake_net::endpoint::Host,
    owner: &Owner,
    policy: &Policy,
) -> (GameDescription, bool) {
    let mut desc = host.lobby().description().clone();
    let count = host.topology().joined().count().max(1);
    desc.player_count = count.min(u8::MAX as usize) as u8;
    if owner.has_password(policy) {
        desc.flags |= FLAG_PASSWORD;
    } else {
        desc.flags &= !FLAG_PASSWORD;
    }
    let locked = !host.topology().accepting();
    (desc, locked)
}

fn metaserver_player_ids(host: &mandrake_net::endpoint::Host) -> Vec<u32> {
    host.topology()
        .joined()
        .filter(|p| p.data.metaserver != 0 && p.data.metaserver_id > 0)
        .map(|p| p.data.metaserver_id as u32)
        .collect()
}

pub(crate) trait Postgame {
    fn poll(&mut self) -> Vec<HostEvent>;
    fn should_stop(&self) -> bool {
        false
    }
    fn endpoint(&self) -> &Endpoint;
    fn endpoint_mut(&mut self) -> &mut Endpoint;
}

pub(crate) fn human_player_count(endpoint: &Endpoint) -> usize {
    endpoint
        .as_host()
        .map_or(0, |h| h.topology().joined().filter(|p| p.id != 0).count())
}

pub(crate) fn alone(endpoint: &Endpoint) -> bool {
    endpoint
        .as_host()
        .is_some_and(|h| h.topology().joined().all(|p| p.id == 0))
}

pub(crate) fn run_postgame(
    net: &mut impl Postgame,
    owner: &mut Owner,
    owner_left: bool,
    more_games: bool,
    games: u32,
    autohost_restart: Duration,
) -> bool {
    if owner_left || net.should_stop() {
        info!("game: the owner has left: the server leaves");
        return false;
    }
    if alone(net.endpoint()) || !more_games {
        if !more_games {
            info!("game: the last of {games} games: the server leaves");
        }
        let until = Instant::now() + POSTGAME;
        while Instant::now() < until {
            if net.should_stop() {
                return false;
            }
            for e in net.poll() {
                if let HostEvent::PlayerLeft { id, .. } = e {
                    owner.left(id);
                }
                log_host_event("", &e, None);
            }
            net.endpoint_mut().wait(POSTGAME_POLL);
        }
        return false;
    }
    if owner.id().is_some() {
        postgame_with_owner(net, owner)
    } else {
        postgame_autohost(net, owner, autohost_restart)
    }
}

fn postgame_autohost(net: &mut impl Postgame, owner: &mut Owner, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    let say_at = Instant::now() + ENDI_LINE_DELAY.min(wait);
    let mut said = false;
    while Instant::now() < until {
        if net.should_stop() {
            return false;
        }
        if !said && Instant::now() >= say_at {
            said = true;
            info!(
                "lobby: Autohost: {}",
                String::from_utf8_lossy(AUTOHOST_RESTART_LINE)
            );
            net.endpoint_mut()
                .as_host_mut()
                .expect("a host")
                .chat_as(autohost::NAME, AUTOHOST_RESTART_LINE);
        }
        for e in net.poll() {
            if let HostEvent::PlayerLeft { id, .. } = e {
                owner.left(id);
            }
            log_host_event("", &e, None);
        }
        if alone(net.endpoint()) {
            info!("game: every player has left endi");
            return false;
        }
        net.endpoint_mut().wait(POSTGAME_POLL);
    }
    info!("game: the autohost's Restart Game: everyone back to the lobby");
    net.endpoint_mut()
        .as_host_mut()
        .expect("a host")
        .restart_game();
    net.endpoint_mut().flush();
    true
}

fn postgame_with_owner(net: &mut impl Postgame, owner: &mut Owner) -> bool {
    info!("game: endi: waiting for the owner's Restart Game");
    let until = Instant::now() + OWNER_POSTGAME;
    while Instant::now() < until {
        if net.should_stop() {
            return false;
        }
        for e in net.poll() {
            match e {
                HostEvent::ConfigurationRequest {
                    from,
                    code: code::START,
                    ..
                } if owner.is(from) => {
                    info!("game: the owner's Restart Game: everyone back to the lobby");
                    net.endpoint_mut()
                        .as_host_mut()
                        .expect("a host")
                        .restart_game();
                    net.endpoint_mut().flush();
                    return true;
                }
                HostEvent::PlayerLeft { id, .. } => {
                    let was_owner = owner.left(id);
                    log_host_event("", &e, None);
                    if was_owner {
                        info!("game: the owner left endi: the game ends for everyone");
                        return false;
                    }
                }
                other => log_host_event("", &other, None),
            }
        }
        if alone(net.endpoint()) {
            info!("game: every player has left endi");
            return false;
        }
        net.endpoint_mut().wait(POSTGAME_POLL);
    }
    info!("game: no Restart Game in {OWNER_POSTGAME:?}");
    false
}

pub fn start_sim(film: &[u8], game_dir: &Path) -> anyhow::Result<Simulation> {
    start_sim_with(film, game_dir, &[])
}

pub fn start_sim_with(
    film: &[u8],
    game_dir: &Path,
    carried: &[mandrake_rec::header::MonsterInitializer],
) -> anyhow::Result<Simulation> {
    start_sim_as_with_m3(film, game_dir, carried, NetRole::Host, None)
}

pub fn start_sim_with_m3(
    film: &[u8],
    game_dir: &Path,
    carried: &[mandrake_rec::header::MonsterInitializer],
    m3_catalog: Option<&M3MapsetCatalog>,
) -> anyhow::Result<Simulation> {
    start_sim_as_with_m3(film, game_dir, carried, NetRole::Host, m3_catalog)
}

pub fn start_sim_as(
    film: &[u8],
    game_dir: &Path,
    carried: &[mandrake_rec::header::MonsterInitializer],
    role: NetRole,
) -> anyhow::Result<Simulation> {
    start_sim_as_with_m3(film, game_dir, carried, role, None)
}

pub fn start_sim_as_with_m3(
    film: &[u8],
    game_dir: &Path,
    carried: &[mandrake_rec::header::MonsterInitializer],
    role: NetRole,
    m3_catalog: Option<&M3MapsetCatalog>,
) -> anyhow::Result<Simulation> {
    let rec = Recording::from_bytes(film).map_err(|e| anyhow!("the film header: {e}"))?;
    let m3_match = mandrake_session::m3_in_m2::check_m3_rec_plugins(
        &rec.header.active_plugins,
        m3_catalog.is_some(),
        m3_catalog,
    )
    .map_err(|refusal| anyhow!("{}", refusal.join_notice_str()))?;
    let plugins: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .filter(|p| !mandrake_m3_in_m2::is_m3_virtual_url(&p.url))
        .map(|p| p.name.as_str())
        .collect();
    let files = engine_tag_files(game_dir, &plugins);
    if !files.missing_plugins.is_empty() {
        bail!(
            "the game's plugins {:?} aren't in {}",
            files.missing_plugins,
            game_dir.display()
        );
    }
    if !files.complete() {
        warn!(
            "not the engine's tag set: missing patches {:?}",
            files.missing_patches
        );
    }
    let vfs = NativeVfs::new(".");
    let archives: Vec<TagArchive> = files
        .paths
        .iter()
        .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
        .collect();
    let refs: Vec<&TagArchive> = archives.iter().collect();
    let mesh_id = rec.header.mesh_tag_id;
    let (mesh_data, mesh, mesh_override) = match m3_match {
        mandrake_session::m3_in_m2::M3PluginMatch::Matched(mapset) => {
            let catalog = m3_catalog.expect("Matched implies catalog");
            let base_path = files
                .paths
                .first()
                .ok_or_else(|| anyhow!("no Myth II base archive in {}", game_dir.display()))?;
            let overrides: Vec<TagArchive> = files.paths[1..]
                .iter()
                .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
                .collect();
            let m2_layered = TagArchive::open(&vfs, &base_path.to_string_lossy())
                .map_err(|e| anyhow!("Myth II archive {}: {e}", base_path.display()))?
                .with_overrides(overrides);
            let m3_map = mandrake_m3_in_m2::load_m3_in_m2_map_from_catalog(
                catalog,
                mapset,
                mesh_id,
                &m2_layered,
            )
            .map_err(|e| anyhow!("Myth III map {mesh_id}: {e}"))?;
            (m3_map.patched_m2_bytes, m3_map.patched_m2_mesh, true)
        }
        mandrake_session::m3_in_m2::M3PluginMatch::NotM3 => {
            let data = refs
                .iter()
                .rev()
                .find_map(|a| {
                    a.find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
                        .and_then(|e| a.get_tag_data(e).ok())
                })
                .ok_or_else(|| anyhow!("mesh {mesh_id} isn't in {}", game_dir.display()))?;
            let mesh = MeshTag::from_bytes(&data).map_err(|e| anyhow!("mesh {mesh_id}: {e}"))?;
            (data, mesh, false)
        }
    };
    let tags = |g: [u8; 4], id: FourCC| {
        if mesh_override && g == *b"mesh" && id == mesh_id {
            return Some(mesh_data.clone());
        }
        refs.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };
    let params = GameParameters::from_film(film).unwrap_or(GameParameters::COMMAND_LINE);
    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let (sim, set_up) = Simulation::start_network_game(film, role, carried, &map, &refs)
        .map_err(|e| anyhow!("{e}"))?;
    let draws = set_up.load.as_ref().expect("checked by the start");
    info!(
        "game: map {mesh_id} loaded: {} monsters, {} draws",
        set_up.monsters.as_ref().map_or(0, Vec::len),
        draws.total()
    );
    for (id, reason) in set_up.population.iter().flat_map(|p| &p.movement.missing) {
        warn!("unit {id} keeps the placeholder locomotion: {reason}");
    }
    Ok(sim)
}

pub(crate) fn log_event(event: &Event) {
    match event {
        Event::Player { player, new } => info!(
            "lobby: {} player {} \"{}\" ready {}",
            if *new { "new" } else { "changed" },
            player.id,
            String::from_utf8_lossy(&player.name),
            player.data.ready
        ),
        Event::PlayerLeft { id } => info!("player {id} left"),
        Event::Chat { from, chat } => info!(
            "chat from {from} \"{}\": {}",
            String::from_utf8_lossy(mandrake_net::player_data::until_nul(&chat.name)),
            String::from_utf8_lossy(&chat.text)
        ),
        Event::BeginSync { barrier } => info!("barrier {barrier} begins"),
        Event::Ignored(_) | Event::Malformed(_) | Event::Undecoded(_) | Event::StreamError(_) => {
            warn!("{event:?}")
        }
        Event::Commands { .. } | Event::Latencies(_) => {}
        other => tracing::debug!("{other:?}"),
    }
}

fn log_out_of_sync(sim: &Simulation) {
    for o in &sim.out_of_sync {
        warn!(
            "game: OUT OF SYNC at tick {} ({}:{}, seed {:#x})",
            o.tick, o.file, o.line, o.seed
        );
    }
}

fn log_round_trips(endpoint: &mut Endpoint) {
    let Some(host) = endpoint.as_host_mut() else {
        return;
    };
    let trips = host.take_round_trips();
    if !trips.is_empty() {
        let line: Vec<String> = trips
            .iter()
            .map(|(id, last, most, shown)| {
                format!("player {id}: last {last} ms, most {most} ms, shown {shown} ms")
            })
            .collect();
        info!("lobby: round trips: {}", line.join("; "));
    }
}

fn log_tick_commands(sim: &Simulation) {
    let tick = sim.current_tick;
    for c in sim.commands_by_tick.get(&tick).into_iter().flatten() {
        match c.command_type {
            mandrake_rec::CommandType::DropPlayer => {
                info!("game: tick {tick}: DROP_PLAYER {}", c.player_index)
            }
            mandrake_rec::CommandType::Chat => info!(
                "game: tick {tick}: chat from player {}",
                c.player_index as i8
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn format_room_invite_chat_handles_public_host_and_fallback() {
        assert_eq!(
            format_room_invite_chat("dwarves42", Some("play.example.com")),
            "Room \"dwarves42\" - invite friends: https://play.example.com/join/dwarves42"
        );
        assert_eq!(
            format_room_invite_chat("dwarves42", Some("play.example.com:8443")),
            "Room \"dwarves42\" - invite friends: https://play.example.com:8443/join/dwarves42"
        );
        assert_eq!(
            format_room_invite_chat("dwarves42", None),
            "Room \"dwarves42\" - share room code \"dwarves42\" (/join/dwarves42)"
        );
        assert_eq!(
            format_room_invite_chat("dwarves42", Some("   ")),
            "Room \"dwarves42\" - share room code \"dwarves42\" (/join/dwarves42)"
        );
    }

    fn test_server(room_invite: Option<RoomInviteInfo>, signal: Arc<RoomSignal>) -> Server {
        let mut config =
            Config::parse("data_dir = \".\"\n[game]\nmap = \"85gi\"\n", Path::new("/")).unwrap();
        config.plugins.allow_peer_uploads = false;
        let description = mandrake_session::net::host_description(
            &mandrake_session::Text(b"Myth II Server".to_vec()),
            &mandrake_session::Text::default(),
            0,
        );
        Server {
            config,
            game_dir: PathBuf::from("."),
            description,
            games: 0,
            stop_at_tick: None,
            max_games: None,
            autohost_restart: AUTOHOST_RESTART,
            ownerless: false,
            table: Vec::new(),
            tfl_sync_counter: 0,
            tfl_survivors: Vec::new(),
            tfl_last_players: Vec::new(),
            m3_foundation_checksum: 0,
            m3_sync_counter: 0,
            m3_veterans: Vec::new(),
            m3_in_m2_catalog: None,
            metaserver: None,
            film_prefix: None,
            room_signal: Some(signal),
            room_invite,
            peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache::default(),
        }
    }

    fn test_join_request(name: &[u8]) -> JoinRequest {
        JoinRequest {
            name: name.to_vec(),
            password: Vec::new(),
            player: PlayerData::new(name, b"Team", [0; 8]),
        }
    }

    fn spawn_test_lobby(
        room_invite: Option<RoomInviteInfo>,
    ) -> (
        SocketAddr,
        Arc<RoomSignal>,
        std::thread::JoinHandle<anyhow::Result<Hosted>>,
    ) {
        let signal = Arc::new(RoomSignal::default());
        let mut server = test_server(room_invite, Arc::clone(&signal));
        let handle = std::thread::spawn(move || {
            server.host_one(
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                Some(Duration::from_secs(5)),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !signal.ready.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for test lobby to bind"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let port = signal.bound_port.load(Ordering::Acquire);
        (
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            signal,
            handle,
        )
    }

    fn pump_until_chat(
        endpoints: &mut [&mut Endpoint],
        clock: Instant,
        wait_without_chat: Duration,
    ) -> Vec<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut seen_description = vec![false; endpoints.len()];
        let mut chats = vec![Vec::new(); endpoints.len()];
        let mut desc_at: Option<Instant> = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            for (i, ep) in endpoints.iter_mut().enumerate() {
                for ev in ep.poll(clock.elapsed().as_millis() as u64) {
                    match ev {
                        Event::Description(_) => seen_description[i] = true,
                        Event::Chat { chat, .. } => {
                            let sender = mandrake_net::player_data::until_nul(&chat.name).to_vec();
                            chats[i].push((sender, chat.text));
                        }
                        _ => {}
                    }
                }
            }
            if seen_description.iter().all(|&s| s) {
                let first_desc = *desc_at.get_or_insert_with(Instant::now);
                if chats.iter().all(|c| !c.is_empty()) || first_desc.elapsed() >= wait_without_chat
                {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        chats
    }

    #[test]
    fn lobby_joiner_receives_room_invite_chat_when_configured() {
        let invite = RoomInviteInfo {
            room: "dwarves42".to_owned(),
            public_host: Some("play.example.com".to_owned()),
        };
        let expected =
            b"Room \"dwarves42\" - invite friends: https://play.example.com/join/dwarves42";
        let (addr, signal, handle) = spawn_test_lobby(Some(invite));
        let clock = Instant::now();

        let mut alric = Endpoint::join(addr, test_join_request(b"Alric"), 0).unwrap();
        let chats_1 = pump_until_chat(&mut [&mut alric], clock, Duration::from_millis(300));
        assert_eq!(
            chats_1[0],
            vec![(crate::owner::SERVER_NAME.to_vec(), expected.to_vec())]
        );

        let mut balin = Endpoint::join(addr, test_join_request(b"Balin"), 0).unwrap();
        let chats_2 = pump_until_chat(
            &mut [&mut alric, &mut balin],
            clock,
            Duration::from_millis(300),
        );
        assert!(
            chats_2[0].is_empty(),
            "existing player should not receive duplicate room invite when another player joins"
        );
        assert_eq!(
            chats_2[1],
            vec![(crate::owner::SERVER_NAME.to_vec(), expected.to_vec())]
        );

        signal.stop.store(true, Ordering::Release);
        alric.leave();
        balin.leave();
        assert!(handle.join().unwrap().is_ok());
    }

    #[test]
    fn lobby_joiner_receives_fallback_invite_without_public_host() {
        let invite = RoomInviteInfo {
            room: "thrall-7319".to_owned(),
            public_host: None,
        };
        let expected =
            b"Room \"thrall-7319\" - share room code \"thrall-7319\" (/join/thrall-7319)";
        let (addr, signal, handle) = spawn_test_lobby(Some(invite));
        let clock = Instant::now();

        let mut alric = Endpoint::join(addr, test_join_request(b"Alric"), 0).unwrap();
        let chats = pump_until_chat(&mut [&mut alric], clock, Duration::from_millis(300));
        assert_eq!(
            chats[0],
            vec![(crate::owner::SERVER_NAME.to_vec(), expected.to_vec())]
        );

        signal.stop.store(true, Ordering::Release);
        alric.leave();
        assert!(handle.join().unwrap().is_ok());
    }

    #[test]
    fn lobby_joiner_receives_no_room_invite_in_single_room_mode() {
        let (addr, signal, handle) = spawn_test_lobby(None);
        let clock = Instant::now();

        let mut alric = Endpoint::join(addr, test_join_request(b"Alric"), 0).unwrap();
        let chats = pump_until_chat(&mut [&mut alric], clock, Duration::from_millis(120));
        assert!(
            chats[0].is_empty(),
            "single-room mode must not send room invite chat: {:?}",
            chats[0]
        );

        signal.stop.store(true, Ordering::Release);
        alric.leave();
        assert!(handle.join().unwrap().is_ok());
    }

    #[test]
    fn lobby_suppresses_default_downloads_hint_unless_enabled_or_custom_url() {
        fn collect_downloads(config_toml: &str) -> Vec<Vec<u8>> {
            let signal = Arc::new(RoomSignal::default());
            let mut server = test_server(None, Arc::clone(&signal));
            server.config = Config::parse(config_toml, Path::new("/")).unwrap();
            server.config.plugins.allow_peer_uploads = false;
            let handle = std::thread::spawn(move || {
                server.host_one(
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    Some(Duration::from_secs(5)),
                )
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            while !signal.ready.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            let addr = SocketAddr::from((
                Ipv4Addr::LOCALHOST,
                signal.bound_port.load(Ordering::Acquire),
            ));
            let clock = Instant::now();
            let mut joiner = Endpoint::join(addr, test_join_request(b"Alric"), 0).unwrap();
            let mut downloads = Vec::new();
            let mut owned_at: Option<Instant> = None;
            let wait_deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < wait_deadline {
                for ev in joiner.poll(clock.elapsed().as_millis() as u64) {
                    match ev {
                        Event::Owner => {
                            owned_at.get_or_insert_with(Instant::now);
                        }
                        Event::Downloads(url) => downloads.push(url),
                        _ => {}
                    }
                }
                if owned_at.is_some_and(|t| {
                    !downloads.is_empty() || t.elapsed() >= Duration::from_millis(80)
                }) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            signal.stop.store(true, Ordering::Release);
            joiner.leave();
            assert!(handle.join().unwrap().is_ok());
            downloads
        }

        assert!(
            collect_downloads("data_dir = \".\"\n[game]\nmap = \"85gi\"\n").is_empty(),
            "default allow_downloads=false must not advertise DEFAULT_DOWNLOAD_URL"
        );
        assert_eq!(
            collect_downloads(
                "data_dir = \".\"\n[game]\nmap = \"85gi\"\n[plugins]\nallow_downloads = true\n"
            ),
            vec![crate::config::DEFAULT_DOWNLOAD_URL.as_bytes().to_vec()]
        );
        assert_eq!(
            collect_downloads(
                "data_dir = \".\"\ndownload_url = \"https://cdn.example.com/plugins/\"\n[game]\nmap = \"85gi\"\n"
            ),
            vec![b"https://cdn.example.com/plugins/".to_vec()]
        );
    }

    #[test]
    fn server_new_auto_attaches_default_maps_plugin_when_map_is_in_default_maps() {
        use mandrake_net::game_description::Plugin;
        use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
        use mandrake_tag::tag_files::{TYPE_PATCH, TYPE_PLUGIN};
        use mandrake_tag::tagset::TYPE_FOUNDATION;
        use std::time::{SystemTime, UNIX_EPOCH};

        fn write_synth_archive(
            path: &Path,
            file_type: i16,
            version: u16,
            name: &str,
            description: &str,
            checksum: u32,
            mesh: Option<(&[u8; 4], &str)>,
        ) {
            let entry_count = u16::from(mesh.is_some());
            let header = SBMonoHeader {
                r#type: file_type,
                version,
                name: encode_c_string(name),
                description: encode_c_string(description),
                entry_tag_count: entry_count,
                tag_list_count: entry_count,
                checksum: checksum.to_be_bytes(),
                flags: 1,
                size: 0,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: SBMonoHeader::SIG_MTH2,
            };
            let mut out = Vec::new();
            header.write(&mut out).unwrap();
            if let Some((id, title)) = mesh {
                let mut display_name = [0u8; 32];
                display_name[..title.len()].copy_from_slice(title.as_bytes());
                SBEntryTag {
                    tag_id: FourCC(*id),
                    reserved1: [0; 12],
                    internal_name: encode_c_string(title),
                    display_name,
                    description: [0; 32],
                }
                .write(&mut out)
                .unwrap();
                let mut mesh_bytes = vec![0u8; 0x400];
                mesh_bytes[0x4c..0x50].copy_from_slice(&0x0010_0001u32.to_be_bytes());
                let offset = SBMonoHeader::SIZE + SBEntryTag::SIZE + SBTagHeader::SIZE;
                SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: file_type as i8,
                    name: encode_c_string(title),
                    tag_type: FourCC(*b"mesh"),
                    tag_id: FourCC(*id),
                    tag_data_offset: offset as i32,
                    tag_data_size: mesh_bytes.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                }
                .write(&mut out)
                .unwrap();
                out.extend_from_slice(&mesh_bytes);
            }
            std::fs::write(path, out).unwrap();
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "mandrake-server-default-maps-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = dir.join("tags");
        let plugins_dir = dir.join("plugins");
        let films_dir = dir.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();

        write_synth_archive(
            &tags_dir.join("small install"),
            TYPE_FOUNDATION,
            0,
            "small install",
            "",
            0x1122_3344,
            Some((b"85gi", "Gimble in the Wabe")),
        );
        for (version, patch_name, csum) in [
            (2u16, "Patch 1.2", 0x2200_0002u32),
            (3u16, "Patch 1.3", 0x2200_0003u32),
            (4u16, "Patch 1.4", 0x2200_0004u32),
            (5u16, "Patch 1.5", 0x2200_0005u32),
        ] {
            write_synth_archive(
                &plugins_dir.join(patch_name),
                TYPE_PATCH,
                version,
                patch_name,
                "",
                csum,
                None,
            );
        }
        let default_maps_checksum: u32 = 0x3377_99bb;
        let default_maps_url = "www.projectmagma.net";
        write_synth_archive(
            &plugins_dir.join(mandrake_session::catalog::DEFAULT_MAPS),
            TYPE_PLUGIN,
            0,
            mandrake_session::catalog::DEFAULT_MAPS,
            default_maps_url,
            default_maps_checksum,
            Some((b"50gu", "Going to Town")),
        );

        let stock_cfg = Config::parse(
            &format!(
                "data_dir = {:?}\nfilms_dir = {:?}\nname = \"Dedicated\"\n[game]\nmap = \"85gi\"\n",
                dir.display(),
                films_dir.display()
            ),
            Path::new("/"),
        )
        .unwrap();
        let stock_server = Server::new(stock_cfg).expect("stock map server");
        assert_eq!(stock_server.description.parameters.mesh, *b"85gi");
        assert_eq!(stock_server.description.map_name, b"Gimble in the Wabe");
        assert_eq!(stock_server.description.plugins.0.len(), 1);

        let default_cfg = Config::parse(
            &format!(
                "data_dir = {:?}\nfilms_dir = {:?}\nname = \"Dedicated\"\n[game]\nmap = \"50gu\"\n",
                dir.display(),
                films_dir.display()
            ),
            Path::new("/"),
        )
        .unwrap();
        let default_server = Server::new(default_cfg).expect("Patch 1.8.5 Maps server");
        assert_eq!(default_server.description.parameters.mesh, *b"50gu");
        assert_eq!(default_server.description.map_name, b"Going to Town");
        assert_eq!(default_server.description.parameters.plugin_count, 2);
        assert!(default_server.description.plugins.0.contains(&Plugin {
            checksum: default_maps_checksum,
            name: mandrake_session::catalog::DEFAULT_MAPS.as_bytes().to_vec(),
            url: default_maps_url.as_bytes().to_vec(),
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
