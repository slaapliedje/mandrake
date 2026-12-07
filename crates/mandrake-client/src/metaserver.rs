use std::collections::BTreeMap;
use std::path::Path;

use mandrake_common::FourCC;
use mandrake_net::metaserver::wire::{
    DEFAULT_LOGIN_PORT, GAME_SCORE_TEAMS, GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket,
    GameScorePlayer, GameScoreTeam,
};
use mandrake_net::player_data::{PLAYER_DATA_SIZE, PlayerData};
use mandrake_rec::CommandPacket;
use mandrake_rec::header::MonsterInitializer;
use mandrake_rec::writer::{
    BlockSizes, MAX_BLOCK_BYTES, NewGameData, RECORDING_GROUP, RECORDING_VERSION,
    initializer_block, recording_header, tag_header,
};
use mandrake_session::Text;
use mandrake_session::metaserver::{
    DEFAULT_SERVER_LABEL, MetaserverConfig, MetaserverPlugin, MetaserverSettings, parse_host_port,
};
use mandrake_sim::Simulation;
use mandrake_tag::TagLookup;
use mandrake_tag::tag_files::{dialog_tag_files_with_metaserver, metaserver_plugins};

pub const INMS: FourCC = FourCC(*b"inms");
pub const INMS_HOST_INDEX: usize = 11;
pub const INMS_ROOM_NAMES_BASE: usize = 39;
pub const RECORDING_HEADER_CHUNK_SIZE: usize = 1024;
pub const RECORDING_COMMAND_CHUNK_SIZE: usize = 1024;

const MAX_INMS_ROOM_NAMES: usize = 128;
const NEW_GAME_TIME_LIMIT_OFFSET: usize = 0x08;
const NEW_GAME_PLAYER_COUNT_OFFSET: usize = 0x22c;
const NEW_GAME_PLAYERS_OFFSET: usize = 0x230;
const MAX_NEW_GAME_PLAYERS: usize = 16;

pub fn parse_inms_host(lines: &[Vec<u8>]) -> Option<(String, u16)> {
    let raw = lines.get(INMS_HOST_INDEX)?;
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port) = parse_host_port(trimmed, DEFAULT_LOGIN_PORT);
    if host.is_empty() {
        None
    } else {
        Some((host, port))
    }
}

pub fn extract_inms_room_names(lines: &[Vec<u8>]) -> BTreeMap<i16, Text> {
    let mut names = BTreeMap::new();
    let end = lines
        .len()
        .min(INMS_ROOM_NAMES_BASE.saturating_add(MAX_INMS_ROOM_NAMES));
    for (idx, line) in lines
        .iter()
        .enumerate()
        .take(end)
        .skip(INMS_ROOM_NAMES_BASE)
    {
        if !line.is_empty() {
            let room_id = (idx - INMS_ROOM_NAMES_BASE) as i16;
            names.insert(room_id, Text(line.clone()));
        }
    }
    names
}

pub fn read_inms_strings(game_dir: &Path, metaserver_plugin: Option<&str>) -> Vec<Vec<u8>> {
    let files = dialog_tag_files_with_metaserver(game_dir, None, metaserver_plugin);
    let lookup = TagLookup::open(&files);
    lookup
        .get(FourCC(*b"stli"), INMS)
        .map(|raw| crate::unit_info::string_list(&raw))
        .unwrap_or_default()
}

pub fn discover_installed_plugins(game_dir: &Path) -> Vec<MetaserverPlugin> {
    metaserver_plugins(game_dir)
        .into_iter()
        .map(|name| {
            let lines = read_inms_strings(game_dir, Some(&name));
            let (host, port) =
                parse_inms_host(&lines).unwrap_or_else(|| (String::new(), DEFAULT_LOGIN_PORT));
            MetaserverPlugin { name, host, port }
        })
        .collect()
}

pub fn resolve_startup_plugin(
    game_dir: &Path,
    cli_plugin: Option<&str>,
    saved: &MetaserverSettings,
) -> Option<String> {
    if let Some(plugin) = cli_plugin.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(plugin.to_owned());
    }
    let saved_name = saved.plugin.trim();
    if saved_name.is_empty() || saved_name.eq_ignore_ascii_case(DEFAULT_SERVER_LABEL) {
        return None;
    }
    let installed = metaserver_plugins(game_dir);
    installed
        .into_iter()
        .find(|p| p.eq_ignore_ascii_case(saved_name))
}

pub fn discover_metaserver_config(
    game_dir: &Path,
    mut settings: MetaserverSettings,
    active_plugin: Option<String>,
    cli_host_override: Option<&str>,
) -> MetaserverConfig {
    if let Some(cli_host) = cli_host_override.map(str::trim).filter(|s| !s.is_empty()) {
        settings.host_override = Some(cli_host.to_owned());
    }
    let installed_plugins = discover_installed_plugins(game_dir);
    let lines = read_inms_strings(game_dir, active_plugin.as_deref());
    let (default_host, default_port) =
        parse_inms_host(&lines).unwrap_or_else(|| (String::new(), DEFAULT_LOGIN_PORT));
    let room_names = extract_inms_room_names(&lines);
    MetaserverConfig {
        settings,
        installed_plugins,
        active_plugin,
        default_host,
        default_port,
        room_names,
    }
}

pub fn compute_foundation_checksum(game_dir: &Path, metaserver_plugin: Option<&str>) -> u32 {
    mandrake_tag::tagset::foundation_checksum_with_metaserver(game_dir, metaserver_plugin)
        .ok()
        .flatten()
        .unwrap_or(0)
}

pub fn validate_http_url(raw: &Text) -> Result<String, String> {
    let text = String::from_utf8_lossy(&raw.0);
    let trimmed = text.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(format!("refusing to open non-HTTP URL: {trimmed}"));
    }
    Ok(trimmed.to_owned())
}

pub fn open_url(raw: &Text) -> Result<(), String> {
    let url = validate_http_url(raw)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        mandrake_common::desktop::open_in_os(Path::new(&url))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = url;
        Ok(())
    }
}

pub fn player_records_from_new_game(game: &NewGameData) -> Vec<PlayerData> {
    let Some(count_bytes) = game
        .0
        .get(NEW_GAME_PLAYER_COUNT_OFFSET..NEW_GAME_PLAYER_COUNT_OFFSET + 2)
    else {
        return Vec::new();
    };
    let count =
        usize::from(u16::from_be_bytes([count_bytes[0], count_bytes[1]])).min(MAX_NEW_GAME_PLAYERS);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = NEW_GAME_PLAYERS_OFFSET + i * PLAYER_DATA_SIZE;
        let Some(slice) = game.0.get(start..start + PLAYER_DATA_SIZE) else {
            break;
        };
        if let Ok(pd) = PlayerData::read(slice) {
            out.push(pd);
        }
    }
    out
}

fn resolve_player_metaserver_id(sim_index: usize, net_id: i32, records: &[PlayerData]) -> i32 {
    if let Some(pd) = records
        .get(sim_index)
        .filter(|p| p.net_id == net_id && p.metaserver != 0)
        .or_else(|| {
            records
                .iter()
                .find(|p| p.net_id == net_id && p.metaserver != 0)
        })
    {
        return pd.metaserver_id;
    }
    0
}

pub fn metaserver_game_player_teams_from_sim(
    game_id: u32,
    sim: &Simulation,
    game: Option<&NewGameData>,
) -> GamePlayerTeams {
    let records = game.map(player_records_from_new_game).unwrap_or_default();
    let mut teams = Vec::new();
    for (idx, pl) in sim.engine.players.players.iter().enumerate() {
        if pl.field_09 != 0 {
            continue;
        }
        let meta_id = resolve_player_metaserver_id(idx, pl.id, &records);
        let player_id = if meta_id > 0 {
            meta_id as u32
        } else if pl.id >= 0 {
            pl.id as u32
        } else {
            continue;
        };
        let team_index = if pl.field_0b >= 0 {
            i16::from(pl.field_0b)
        } else {
            i16::from(pl.team)
        };
        teams.push(GamePlayerTeamEntry {
            player_id,
            team_index,
            unused: 0,
        });
    }
    GamePlayerTeams {
        game_id,
        flags: 0,
        teams,
    }
}

pub fn metaserver_game_score_from_sim(
    game_id: u32,
    sim: &Simulation,
    game: Option<&NewGameData>,
    host_user_id: u32,
) -> GameScorePacket {
    let records = game.map(player_records_from_new_game).unwrap_or_default();
    let time_limit = game
        .and_then(|g| {
            g.0.get(NEW_GAME_TIME_LIMIT_OFFSET..NEW_GAME_TIME_LIMIT_OFFSET + 4)
        })
        .map_or(0, |b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let coop_flag =
        u32::from((sim.engine.game_options & mandrake_common::game_options::COOPERATIVE) != 0);
    let mut packet = GameScorePacket {
        game_id,
        game_type: sim.engine.game_type.max(0) as u16,
        options_or_flags: (sim.engine.game_options & 0xffff) as u16,
        coop_flag,
        time_limit,
        elapsed_time: sim.current_tick as i32,
        host_player_id: if host_user_id > 0 {
            host_user_id as i32
        } else {
            -1
        },
        ..GameScorePacket::default()
    };

    let Some(view) = sim.statistics() else {
        return packet;
    };

    let mut rank_counts: BTreeMap<i16, usize> = BTreeMap::new();
    for tr in &view.statistics.team_rankings {
        if usize::try_from(tr.team).is_ok_and(|t| t < GAME_SCORE_TEAMS) {
            *rank_counts.entry(tr.rank).or_insert(0) += 1;
        }
    }

    let mut team_count = 0u16;
    for tr in &view.statistics.team_rankings {
        let Ok(team_idx) = usize::try_from(tr.team) else {
            continue;
        };
        if team_idx >= GAME_SCORE_TEAMS {
            continue;
        }
        let place_tie = i16::from(rank_counts.get(&tr.rank).copied().unwrap_or(0) > 1);
        let eliminated = u16::from(
            view.players
                .teams
                .get(team_idx)
                .is_some_and(|t| t.flags & 1 != 0),
        );
        packet.teams[team_idx] = GameScoreTeam {
            place: tr.rank,
            place_tie,
            spectators_or_valid: 1,
            eliminated,
            team_score: tr.score,
        };
        team_count = team_count.saturating_add(1);
    }
    packet.team_count = team_count;

    let mut players = Vec::new();
    for (idx, pl) in view.players.players.iter().enumerate() {
        if pl.field_09 != 0 {
            continue;
        }
        let metaserver_id = resolve_player_metaserver_id(idx, pl.id, &records);
        let player_id = if metaserver_id > 0 {
            metaserver_id as u32
        } else if pl.id >= 0 {
            pl.id as u32
        } else {
            0
        };
        let ranking = view
            .statistics
            .player_rankings
            .iter()
            .find(|r| r.player == idx as i16)
            .copied()
            .unwrap_or_default();
        let team_index = if pl.field_0b >= 0 {
            i16::from(pl.field_0b)
        } else {
            i16::from(pl.team)
        };
        players.push(GameScorePlayer {
            team_index,
            dropped: u16::from(pl.flags & 4 != 0),
            player_id,
            units_killed: ranking.kills,
            units_lost: ranking.losses,
            damage_given: ranking.damage_dealt,
            damage_taken: ranking.damage_taken,
            metaserver_id,
        });
    }
    packet.player_count = players.len() as u16;
    packet.players = players;
    packet
}

#[derive(Debug, Default)]
pub struct MetaserverRecordingStream {
    active: bool,
    header_sent: bool,
    streamed_commands: usize,
    block_buf: Vec<u8>,
    block_count: u16,
}

impl MetaserverRecordingStream {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn header_sent(&self) -> bool {
        self.header_sent
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.header_sent = false;
            self.streamed_commands = 0;
            self.block_buf.clear();
            self.block_count = 0;
        }
    }

    pub fn build_header_chunks(
        &mut self,
        game: &NewGameData,
        initializers: &[MonsterInitializer],
        name: &[u8],
    ) -> Vec<Vec<u8>> {
        if !self.active || self.header_sent {
            return Vec::new();
        }
        let init_block = initializer_block(initializers);
        let sizes = BlockSizes {
            initializers: init_block.len(),
            ..BlockSizes::default()
        };
        let tag_hdr = tag_header(name, RECORDING_GROUP, FourCC(*b"film"), RECORDING_VERSION);
        let rec_hdr = recording_header(0, game, 0, sizes, false);
        let mut full = Vec::with_capacity(tag_hdr.len() + rec_hdr.len() + init_block.len());
        full.extend_from_slice(&tag_hdr);
        full.extend_from_slice(&rec_hdr);
        full.extend_from_slice(&init_block);
        self.header_sent = true;
        self.streamed_commands = 0;
        self.block_buf.clear();
        self.block_count = 0;
        full.chunks(RECORDING_HEADER_CHUNK_SIZE)
            .map(|c| c.to_vec())
            .collect()
    }

    pub fn drain_command_chunks(&mut self, commands: &[CommandPacket]) -> Vec<Vec<u8>> {
        if !self.active || !self.header_sent {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(new_commands) = commands.get(self.streamed_commands..) {
            for cmd in new_commands {
                let encoded = cmd.to_bytes();
                let Some(&kind) = encoded.get(2) else {
                    continue;
                };
                if kind == 0 || encoded.len() > MAX_BLOCK_BYTES {
                    continue;
                }
                if self.block_buf.len() + encoded.len() > MAX_BLOCK_BYTES {
                    self.flush_block(&mut out, false);
                }
                self.block_buf.extend_from_slice(&encoded);
                self.block_count = self.block_count.wrapping_add(1);
            }
            self.streamed_commands = commands.len();
        }
        out
    }

    pub fn finish(
        &mut self,
        commands: &[CommandPacket],
        final_tick: u32,
    ) -> (Vec<Vec<u8>>, Option<u32>) {
        if !self.active || !self.header_sent {
            self.set_active(false);
            return (Vec::new(), None);
        }
        let mut out = self.drain_command_chunks(commands);
        self.flush_block(&mut out, true);
        self.set_active(false);
        (out, Some(final_tick))
    }

    fn flush_block(&mut self, out: &mut Vec<Vec<u8>>, last: bool) {
        if self.block_buf.is_empty() && !last {
            return;
        }
        let mut block = Vec::with_capacity(8 + self.block_buf.len());
        block.extend_from_slice(&u32::from(last).to_be_bytes());
        block.extend_from_slice(&(self.block_buf.len() as u16).to_be_bytes());
        block.extend_from_slice(&self.block_count.to_be_bytes());
        block.extend_from_slice(&self.block_buf);
        self.block_buf.clear();
        self.block_count = 0;
        for chunk in block.chunks(RECORDING_COMMAND_CHUNK_SIZE) {
            out.push(chunk.to_vec());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::{self, Read, Write};
    use std::net::{Shutdown, TcpStream, ToSocketAddrs};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use mandrake_net::metaserver::client::{
        ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent, RoomTarget,
    };
    use mandrake_net::metaserver::wire::{
        ChatPacket, GamePlayerTeams, GameScorePacket, MetaserverGameBlob,
    };
    use mandrake_net::transport::Waker;
    use mandrake_session::Text;
    use mandrake_session::metaserver::{MetaserverRequest, MetaserverSessionEvent};

    const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
    const POLL_SLEEP: Duration = Duration::from_millis(10);

    type DialFn = Arc<dyn Fn(&str, u16, &AtomicBool) -> io::Result<TcpStream> + Send + Sync>;

    enum WorkerCommand {
        ConnectLogin {
            host: String,
            port: u16,
            config: LoginConfig,
        },
        ConnectRoom(RoomTarget),
        SendChangeRoom(i16),
        Disconnect,
        SendRoomChat(ChatPacket),
        SendWhisper {
            target_id: u32,
            chat: ChatPacket,
        },
        QueryBuddies,
        QueryOrder,
        UpdateBuddy {
            player_id: u32,
            add: bool,
        },
        SearchPlayers(Vec<u8>),
        QueryPlayerInfo(u32),
        UpdatePlayerInfo {
            city: Vec<u8>,
            state: Vec<u8>,
            country: Vec<u8>,
            quote: Vec<u8>,
        },
        SetInGame(bool),
        SetPlayerMode(u16),
        RequestFullUpdate,
        SyncGameAdd {
            port: u16,
            order_index: u16,
            blob: Box<MetaserverGameBlob>,
        },
        SyncGameUpdate {
            port: u16,
            order_index: u16,
            blob: Box<MetaserverGameBlob>,
        },
        SyncGameRemove,
        ResetScoring,
        SendGamePlayerList {
            game_id: u32,
            player_ids: Vec<u32>,
        },
        SendGamePlayerTeams(GamePlayerTeams),
        SendStartGame {
            game_id: u32,
        },
        SendGameScore(Box<GameScorePacket>),
        SetRecordingStream(bool),
        SendRecordingHeader(Vec<u8>),
        SendRecordingCommand(Vec<u8>),
        SendRecordingEnd {
            final_tick: u32,
        },
        Shutdown,
    }

    pub struct MetaserverConnection {
        cmd_tx: mpsc::Sender<WorkerCommand>,
        evt_rx: mpsc::Receiver<MetaserverSessionEvent>,
        waker: Arc<Mutex<Option<Waker>>>,
        shutdown: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
        active: bool,
    }

    impl Default for MetaserverConnection {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MetaserverConnection {
        pub fn new() -> Self {
            Self::with_dialer(Arc::new(connect_tcp))
        }

        fn with_dialer(dial: DialFn) -> Self {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            let (evt_tx, evt_rx) = mpsc::channel();
            let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
            let worker_waker = waker.clone();
            let shutdown = Arc::new(AtomicBool::new(false));
            let worker_shutdown = shutdown.clone();
            let handle = thread::Builder::new()
                .name("m2-metaserver".to_owned())
                .spawn(move || worker_loop(cmd_rx, evt_tx, worker_waker, worker_shutdown, dial))
                .ok();
            Self {
                cmd_tx,
                evt_rx,
                waker,
                shutdown,
                handle,
                active: false,
            }
        }

        pub fn is_active(&self) -> bool {
            self.active
        }

        pub fn set_waker(&self, waker: Option<Waker>) {
            let mut slot = self.waker.lock().unwrap_or_else(|e| e.into_inner());
            *slot = waker;
        }

        pub fn send_request(&mut self, request: MetaserverRequest) -> Option<MetaserverRequest> {
            let cmd = match request {
                MetaserverRequest::ConnectLogin { host, port, config } => {
                    self.active = true;
                    WorkerCommand::ConnectLogin { host, port, config }
                }
                MetaserverRequest::ConnectRoom(target) => {
                    self.active = true;
                    WorkerCommand::ConnectRoom(target)
                }
                MetaserverRequest::SendChangeRoom(room_id) => {
                    WorkerCommand::SendChangeRoom(room_id)
                }
                MetaserverRequest::Disconnect => {
                    self.active = false;
                    WorkerCommand::Disconnect
                }
                MetaserverRequest::SendRoomChat(chat) => WorkerCommand::SendRoomChat(chat),
                MetaserverRequest::SendWhisper { target_id, chat } => {
                    WorkerCommand::SendWhisper { target_id, chat }
                }
                MetaserverRequest::QueryBuddies => WorkerCommand::QueryBuddies,
                MetaserverRequest::QueryOrder => WorkerCommand::QueryOrder,
                MetaserverRequest::UpdateBuddy { player_id, add } => {
                    WorkerCommand::UpdateBuddy { player_id, add }
                }
                MetaserverRequest::SearchPlayers(query) => WorkerCommand::SearchPlayers(query.0),
                MetaserverRequest::QueryPlayerInfo(id) => WorkerCommand::QueryPlayerInfo(id),
                MetaserverRequest::UpdatePlayerInfo {
                    city,
                    state,
                    country,
                    quote,
                } => WorkerCommand::UpdatePlayerInfo {
                    city: city.0,
                    state: state.0,
                    country: country.0,
                    quote: quote.0,
                },
                MetaserverRequest::SetInGame(in_game) => WorkerCommand::SetInGame(in_game),
                MetaserverRequest::SetPlayerMode(mode) => WorkerCommand::SetPlayerMode(mode),
                MetaserverRequest::RequestFullUpdate => WorkerCommand::RequestFullUpdate,
                MetaserverRequest::SyncGameAdd {
                    port,
                    order_index,
                    blob,
                } => WorkerCommand::SyncGameAdd {
                    port,
                    order_index,
                    blob,
                },
                MetaserverRequest::SyncGameUpdate {
                    port,
                    order_index,
                    blob,
                } => WorkerCommand::SyncGameUpdate {
                    port,
                    order_index,
                    blob,
                },
                MetaserverRequest::SyncGameRemove => WorkerCommand::SyncGameRemove,
                MetaserverRequest::ResetScoring => WorkerCommand::ResetScoring,
                MetaserverRequest::SendGamePlayerList {
                    game_id,
                    player_ids,
                } => WorkerCommand::SendGamePlayerList {
                    game_id,
                    player_ids,
                },
                MetaserverRequest::SendGamePlayerTeams(teams) => {
                    WorkerCommand::SendGamePlayerTeams(teams)
                }
                MetaserverRequest::SendStartGame { game_id } => {
                    WorkerCommand::SendStartGame { game_id }
                }
                MetaserverRequest::SendGameScore(score) => WorkerCommand::SendGameScore(score),
                MetaserverRequest::SetRecordingStream(enabled) => {
                    WorkerCommand::SetRecordingStream(enabled)
                }
                MetaserverRequest::SendRecordingHeader(bytes) => {
                    WorkerCommand::SendRecordingHeader(bytes)
                }
                MetaserverRequest::SendRecordingCommand(bytes) => {
                    WorkerCommand::SendRecordingCommand(bytes)
                }
                MetaserverRequest::SendRecordingEnd { final_tick } => {
                    WorkerCommand::SendRecordingEnd { final_tick }
                }
                other => return Some(other),
            };
            let _ = self.cmd_tx.send(cmd);
            None
        }

        pub fn poll(&mut self) -> Vec<MetaserverSessionEvent> {
            let mut events = Vec::new();
            while let Ok(ev) = self.evt_rx.try_recv() {
                if matches!(
                    ev,
                    MetaserverSessionEvent::Wire(MetaserverEvent::Disconnected)
                        | MetaserverSessionEvent::TransportError { .. }
                ) {
                    self.active = false;
                }
                events.push(ev);
            }
            events
        }
    }

    impl Drop for MetaserverConnection {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    enum PendingConnectKind {
        Login {
            host: String,
            port: u16,
            config: LoginConfig,
        },
        Room {
            host: String,
            port: u16,
        },
    }

    struct PendingConnect {
        rx: mpsc::Receiver<io::Result<TcpStream>>,
        cancel: Arc<AtomicBool>,
        deadline: Instant,
        kind: PendingConnectKind,
    }

    struct WorkerState {
        epoch: Instant,
        client: Option<MetaserverClient>,
        stream: Option<TcpStream>,
        pending_connect: Option<PendingConnect>,
        login_host: String,
        dial: DialFn,
    }

    impl WorkerState {
        fn now_ms(&self) -> u64 {
            self.epoch.elapsed().as_millis() as u64
        }

        fn flush(&mut self) -> io::Result<()> {
            let (Some(client), Some(stream)) = (self.client.as_mut(), self.stream.as_mut()) else {
                return Ok(());
            };
            loop {
                let pending = client.peek_outgoing();
                if pending.is_empty() {
                    return Ok(());
                }
                match stream.write(pending) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "metaserver socket closed on write",
                        ));
                    }
                    Ok(n) => client.consume_outgoing(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
        }

        fn flush_best_effort(&mut self) {
            let _ = self.flush();
        }

        fn close_stream(&mut self) {
            if let Some(stream) = self.stream.take() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }

        fn cancel_pending_connect(&mut self) {
            if let Some(pending) = self.pending_connect.take() {
                pending.cancel.store(true, Ordering::Release);
            }
        }

        fn start_connect(&mut self, host: String, port: u16, kind: PendingConnectKind) {
            self.cancel_pending_connect();
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let dial_cancel = cancel.clone();
            let dial = self.dial.clone();
            let dial_host = host;
            let dial_tx = tx.clone();
            let spawned = thread::Builder::new()
                .name("m2-meta-dial".to_owned())
                .spawn(move || {
                    let result = (dial)(&dial_host, port, &dial_cancel);
                    if dial_cancel.load(Ordering::Acquire) {
                        if let Ok(stream) = result {
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                        return;
                    }
                    let _ = dial_tx.send(result);
                });
            if let Err(err) = spawned {
                let _ = tx.send(Err(err));
            }
            self.pending_connect = Some(PendingConnect {
                rx,
                cancel,
                deadline: Instant::now() + CONNECT_TIMEOUT,
                kind,
            });
        }

        fn poll_pending_connect(
            &mut self,
            evt_tx: &mpsc::Sender<MetaserverSessionEvent>,
            waker: &Arc<Mutex<Option<Waker>>>,
        ) {
            let Some(pending) = self.pending_connect.as_ref() else {
                return;
            };
            let result = match pending.rx.try_recv() {
                Ok(res) => res,
                Err(mpsc::TryRecvError::Disconnected) => Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "metaserver connect aborted",
                )),
                Err(mpsc::TryRecvError::Empty) => {
                    if Instant::now() >= pending.deadline {
                        pending.cancel.store(true, Ordering::Release);
                        Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "timed out connecting to metaserver",
                        ))
                    } else {
                        return;
                    }
                }
            };
            let Some(pending) = self.pending_connect.take() else {
                return;
            };
            let now_ms = self.now_ms();
            match pending.kind {
                PendingConnectKind::Login { host, port, config } => match result {
                    Ok(stream) => {
                        let client = MetaserverClient::new(config, now_ms);
                        self.stream = Some(stream);
                        self.client = Some(client);
                        if let Err(err) = self.flush() {
                            self.close_stream();
                            self.client = None;
                            emit(
                                evt_tx,
                                waker,
                                MetaserverSessionEvent::TransportError {
                                    message: Text(
                                        format!("Metaserver send failed: {err}").into_bytes(),
                                    ),
                                    fatal: false,
                                },
                            );
                        }
                    }
                    Err(err) => {
                        emit(
                            evt_tx,
                            waker,
                            MetaserverSessionEvent::TransportError {
                                message: Text(
                                    format!("Unable to connect to {host}:{port}: {err}")
                                        .into_bytes(),
                                ),
                                fatal: false,
                            },
                        );
                    }
                },
                PendingConnectKind::Room { host, port } => match result {
                    Ok(stream) => {
                        self.stream = Some(stream);
                        if let Err(err) = self.flush() {
                            self.close_stream();
                            if let Some(client) = self.client.as_mut() {
                                let ev = client.connection_lost();
                                emit(evt_tx, waker, MetaserverSessionEvent::Wire(ev));
                            }
                            self.client = None;
                            emit(
                                evt_tx,
                                waker,
                                MetaserverSessionEvent::TransportError {
                                    message: Text(
                                        format!("Room handshake failed: {err}").into_bytes(),
                                    ),
                                    fatal: false,
                                },
                            );
                        }
                    }
                    Err(err) => {
                        self.client = None;
                        emit(
                            evt_tx,
                            waker,
                            MetaserverSessionEvent::TransportError {
                                message: Text(
                                    format!("Unable to connect to room {host}:{port}: {err}")
                                        .into_bytes(),
                                ),
                                fatal: false,
                            },
                        );
                    }
                },
            }
        }
    }

    fn connect_tcp(host: &str, port: u16, cancel: &AtomicBool) -> io::Result<TcpStream> {
        let trimmed = host.trim();
        if trimmed.is_empty() || port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Metaserver address is not configured.",
            ));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "metaserver connect cancelled",
            ));
        }
        let addrs: Vec<_> = (trimmed, port).to_socket_addrs()?.collect();
        if addrs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                format!("Could not resolve metaserver host {trimmed}:{port}"),
            ));
        }
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let mut last_err = None;
        for addr in addrs {
            if cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "metaserver connect cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                last_err = Some(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Timed out connecting to {trimmed}:{port}"),
                ));
                break;
            }
            match TcpStream::connect_timeout(&addr, remaining) {
                Ok(stream) => {
                    if cancel.load(Ordering::Acquire) {
                        let _ = stream.shutdown(Shutdown::Both);
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "metaserver connect cancelled",
                        ));
                    }
                    let _ = stream.set_nodelay(true);
                    stream.set_nonblocking(true)?;
                    return Ok(stream);
                }
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                format!("Could not connect to {trimmed}:{port}"),
            )
        }))
    }

    fn emit(
        evt_tx: &mpsc::Sender<MetaserverSessionEvent>,
        waker: &Arc<Mutex<Option<Waker>>>,
        event: MetaserverSessionEvent,
    ) {
        if evt_tx.send(event).is_ok() {
            let wake = waker.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }

    fn handle_command(
        cmd: WorkerCommand,
        st: &mut WorkerState,
        evt_tx: &mpsc::Sender<MetaserverSessionEvent>,
        waker: &Arc<Mutex<Option<Waker>>>,
    ) -> bool {
        let now_ms = st.now_ms();
        match cmd {
            WorkerCommand::Shutdown => {
                st.cancel_pending_connect();
                if let Some(client) = st.client.as_mut() {
                    client.logout(now_ms);
                }
                st.flush_best_effort();
                st.close_stream();
                st.client = None;
                return false;
            }
            WorkerCommand::Disconnect => {
                st.cancel_pending_connect();
                if let Some(client) = st.client.as_mut() {
                    client.logout(now_ms);
                }
                st.flush_best_effort();
                st.close_stream();
                st.client = None;
            }
            WorkerCommand::ConnectLogin { host, port, config } => {
                st.cancel_pending_connect();
                st.close_stream();
                st.client = None;
                st.login_host = host.clone();
                st.start_connect(
                    host.clone(),
                    port,
                    PendingConnectKind::Login { host, port, config },
                );
            }
            WorkerCommand::ConnectRoom(target) => {
                st.cancel_pending_connect();
                st.flush_best_effort();
                st.close_stream();
                let host = if target.host.trim().is_empty() {
                    st.login_host.clone()
                } else {
                    target.host.clone()
                };
                let prepared = st
                    .client
                    .as_mut()
                    .and_then(|c| c.connect_room(target.room_id, now_ms));
                if prepared.is_none() {
                    st.client = None;
                    emit(
                        evt_tx,
                        waker,
                        MetaserverSessionEvent::TransportError {
                            message: Text(
                                b"Cannot enter room without an active login token.".to_vec(),
                            ),
                            fatal: false,
                        },
                    );
                    return true;
                }
                st.start_connect(
                    host.clone(),
                    target.port,
                    PendingConnectKind::Room {
                        host,
                        port: target.port,
                    },
                );
            }
            WorkerCommand::SendChangeRoom(room_id) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_change_room(room_id, now_ms);
                    st.flush_best_effort();
                }
            }
            WorkerCommand::SendRoomChat(chat) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_room_chat(&chat, now_ms);
                }
            }
            WorkerCommand::SendWhisper { target_id, chat } => {
                if let Some(client) = st.client.as_mut() {
                    client.send_whisper(target_id, &chat, now_ms);
                }
            }
            WorkerCommand::QueryBuddies => {
                if let Some(client) = st.client.as_mut() {
                    client.query_buddies(now_ms);
                }
            }
            WorkerCommand::QueryOrder => {
                if let Some(client) = st.client.as_mut() {
                    client.query_order(now_ms);
                }
            }
            WorkerCommand::UpdateBuddy { player_id, add } => {
                if let Some(client) = st.client.as_mut() {
                    client.update_buddy(player_id, add, now_ms);
                }
            }
            WorkerCommand::SearchPlayers(query) => {
                if let Some(client) = st.client.as_mut() {
                    client.search_players(&query, now_ms);
                }
            }
            WorkerCommand::QueryPlayerInfo(player_id) => {
                if let Some(client) = st.client.as_mut() {
                    client.query_player_info(player_id, now_ms);
                }
            }
            WorkerCommand::UpdatePlayerInfo {
                city,
                state,
                country,
                quote,
            } => {
                if let Some(client) = st.client.as_mut() {
                    client.update_player_info(&city, &state, &country, &quote, now_ms);
                }
            }
            WorkerCommand::SetInGame(in_game) => {
                if let Some(client) = st.client.as_mut() {
                    client.set_in_game(in_game, now_ms);
                }
            }
            WorkerCommand::SetPlayerMode(mode) => {
                if let Some(client) = st.client.as_mut() {
                    client.set_player_mode(mode, now_ms);
                }
            }
            WorkerCommand::RequestFullUpdate => {
                if let Some(client) = st.client.as_mut() {
                    client.request_full_update(now_ms);
                }
            }
            WorkerCommand::SyncGameAdd {
                port,
                order_index,
                blob,
            } => {
                if let Some(client) = st.client.as_mut() {
                    client.add_game(port, order_index, &blob, now_ms);
                }
            }
            WorkerCommand::SyncGameUpdate {
                port,
                order_index,
                blob,
            } => {
                if let Some(client) = st.client.as_mut() {
                    client.update_game(port, order_index, &blob, now_ms);
                }
            }
            WorkerCommand::SyncGameRemove => {
                if let Some(client) = st.client.as_mut() {
                    client.remove_game(now_ms);
                }
            }
            WorkerCommand::ResetScoring => {
                if let Some(client) = st.client.as_mut() {
                    client.reset_game_scoring(now_ms);
                }
            }
            WorkerCommand::SendGamePlayerList {
                game_id,
                player_ids,
            } => {
                if let Some(client) = st.client.as_mut() {
                    client.send_game_player_list(game_id, &player_ids, now_ms);
                }
            }
            WorkerCommand::SendGamePlayerTeams(teams) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_game_player_teams(teams, now_ms);
                }
            }
            WorkerCommand::SendStartGame { game_id } => {
                if let Some(client) = st.client.as_mut() {
                    client.send_start_game(game_id, now_ms);
                }
            }
            WorkerCommand::SendGameScore(score) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_game_score(*score, now_ms);
                }
            }
            WorkerCommand::SetRecordingStream(enabled) => {
                if let Some(client) = st.client.as_mut() {
                    client.set_recording_stream_enabled(enabled);
                }
            }
            WorkerCommand::SendRecordingHeader(bytes) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_recording_header(&bytes, now_ms);
                }
            }
            WorkerCommand::SendRecordingCommand(bytes) => {
                if let Some(client) = st.client.as_mut() {
                    client.send_recording_command(&bytes, now_ms);
                }
            }
            WorkerCommand::SendRecordingEnd { final_tick } => {
                if let Some(client) = st.client.as_mut() {
                    client.send_recording_end(final_tick, now_ms);
                }
            }
        }
        true
    }

    fn worker_loop(
        cmd_rx: mpsc::Receiver<WorkerCommand>,
        evt_tx: mpsc::Sender<MetaserverSessionEvent>,
        waker: Arc<Mutex<Option<Waker>>>,
        shutdown: Arc<AtomicBool>,
        dial: DialFn,
    ) {
        let mut st = WorkerState {
            epoch: Instant::now(),
            client: None,
            stream: None,
            pending_connect: None,
            login_host: String::new(),
            dial,
        };
        let mut read_buf = [0u8; 4096];

        loop {
            if shutdown.load(Ordering::Acquire) {
                st.cancel_pending_connect();
                st.close_stream();
                break;
            }
            if st.stream.is_none() && st.pending_connect.is_none() {
                let Ok(cmd) = cmd_rx.recv() else {
                    break;
                };
                if !handle_command(cmd, &mut st, &evt_tx, &waker) {
                    break;
                }
            } else {
                match cmd_rx.recv_timeout(POLL_SLEEP) {
                    Ok(cmd) => {
                        if !handle_command(cmd, &mut st, &evt_tx, &waker) {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }

            loop {
                match cmd_rx.try_recv() {
                    Ok(cmd) => {
                        if !handle_command(cmd, &mut st, &evt_tx, &waker) {
                            return;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }

            if shutdown.load(Ordering::Acquire) {
                st.cancel_pending_connect();
                st.close_stream();
                break;
            }

            st.poll_pending_connect(&evt_tx, &waker);

            if st.stream.is_none() || st.client.is_none() {
                continue;
            }

            let mut socket_closed = false;
            let mut socket_err: Option<io::Error> = None;

            if let Err(err) = st.flush() {
                socket_err = Some(err);
            }

            if socket_err.is_none()
                && let (Some(stream), Some(client)) = (st.stream.as_mut(), st.client.as_mut())
            {
                loop {
                    match stream.read(&mut read_buf) {
                        Ok(0) => {
                            socket_closed = true;
                            break;
                        }
                        Ok(n) => client.receive(&read_buf[..n]),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            socket_err = Some(e);
                            break;
                        }
                    }
                }
            }

            let now_ms = st.now_ms();
            let events = st
                .client
                .as_mut()
                .map(|c| c.poll(now_ms))
                .unwrap_or_default();
            for ev in events {
                emit(&evt_tx, &waker, MetaserverSessionEvent::Wire(ev));
            }

            if socket_err.is_none()
                && !socket_closed
                && let Err(err) = st.flush()
            {
                socket_err = Some(err);
            }

            if let Some(err) = socket_err {
                st.close_stream();
                if let Some(client) = st.client.as_mut() {
                    let _ = client.connection_lost();
                }
                st.client = None;
                emit(
                    &evt_tx,
                    &waker,
                    MetaserverSessionEvent::TransportError {
                        message: Text(format!("Metaserver connection error: {err}").into_bytes()),
                        fatal: false,
                    },
                );
            } else if socket_closed {
                // Login servers close the login socket immediately after sending the room list;
                // keep the client state alive so the upcoming ConnectRoom can use the token.
                let waiting_for_room_connect = st.client.as_ref().is_some_and(|c| {
                    c.phase() == ClientPhase::LoginReady && c.room_token().is_some()
                });
                st.close_stream();
                if !waiting_for_room_connect {
                    if let Some(client) = st.client.as_mut() {
                        let ev = client.connection_lost();
                        emit(&evt_tx, &waker, MetaserverSessionEvent::Wire(ev));
                    }
                    st.client = None;
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn sample_login_config() -> LoginConfig {
            LoginConfig {
                login_host: "192.0.2.1".to_owned(),
                login_port: 6321,
                login: b"player".to_vec(),
                password: b"secret".to_vec(),
                guest: false,
                update_appearance: false,
                player_data: mandrake_net::metaserver::wire::MetaserverPlayerData {
                    icon_index: 0,
                    caste_index: 0,
                    in_game: 0,
                    colors: [0; 8],
                    unused_14: 0,
                    version: 0,
                    build: 471,
                    unused_1a: [0; 6],
                    name: b"player".to_vec(),
                    team_name: Vec::new(),
                },
                language: 0,
            }
        }

        #[test]
        fn drop_aborts_stalled_connect_promptly() {
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(release_rx));
            let saw_cancel = Arc::new(AtomicBool::new(false));
            let saw_cancel_d = saw_cancel.clone();

            let mut conn = MetaserverConnection::with_dialer(Arc::new(move |_, _, cancel| {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap();
                let _ = rx.recv_timeout(Duration::from_secs(30));
                saw_cancel_d.store(cancel.load(Ordering::Acquire), Ordering::Release);
                Err(io::Error::new(io::ErrorKind::TimedOut, "stalled"))
            }));

            conn.send_request(MetaserverRequest::ConnectLogin {
                host: "192.0.2.1".to_owned(),
                port: 6321,
                config: sample_login_config(),
            });
            started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("dialer should start");

            let drop_started = Instant::now();
            drop(conn);
            let elapsed = drop_started.elapsed();
            let _ = release_tx.send(());

            assert!(
                elapsed < Duration::from_millis(500),
                "MetaserverConnection::drop blocked for {elapsed:?}"
            );
            let deadline = Instant::now() + Duration::from_secs(1);
            while !saw_cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(saw_cancel.load(Ordering::Acquire));
        }

        #[test]
        fn disconnect_cancels_in_flight_connect_without_stale_error() {
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(release_rx));
            let saw_cancel = Arc::new(AtomicBool::new(false));
            let saw_cancel_d = saw_cancel.clone();

            let mut conn = MetaserverConnection::with_dialer(Arc::new(move |_, _, cancel| {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap();
                let _ = rx.recv_timeout(Duration::from_secs(5));
                saw_cancel_d.store(cancel.load(Ordering::Acquire), Ordering::Release);
                Err(io::Error::new(io::ErrorKind::ConnectionRefused, "refused"))
            }));

            conn.send_request(MetaserverRequest::ConnectLogin {
                host: "192.0.2.1".to_owned(),
                port: 6321,
                config: sample_login_config(),
            });
            started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("dialer should start");

            conn.send_request(MetaserverRequest::Disconnect);
            thread::sleep(Duration::from_millis(40));
            let _ = release_tx.send(());
            thread::sleep(Duration::from_millis(40));

            assert!(saw_cancel.load(Ordering::Acquire));
            assert!(
                conn.poll().is_empty(),
                "cancelled connect must not emit stale TransportError"
            );
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_stub {
    use mandrake_net::transport::Waker;
    use mandrake_session::Text;
    use mandrake_session::metaserver::{MetaserverRequest, MetaserverSessionEvent};

    #[derive(Default)]
    pub struct MetaserverConnection {
        pending_events: Vec<MetaserverSessionEvent>,
    }

    impl MetaserverConnection {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn is_active(&self) -> bool {
            false
        }

        pub fn set_waker(&self, _waker: Option<Waker>) {}

        pub fn send_request(&mut self, request: MetaserverRequest) -> Option<MetaserverRequest> {
            match request {
                MetaserverRequest::ConnectLogin { .. } | MetaserverRequest::ConnectRoom(_) => {
                    self.pending_events
                        .push(MetaserverSessionEvent::TransportError {
                            message: Text(
                                b"Metaserver connections are not available in the browser build."
                                    .to_vec(),
                            ),
                            fatal: false,
                        });
                    None
                }
                MetaserverRequest::Disconnect
                | MetaserverRequest::SendChangeRoom(_)
                | MetaserverRequest::SendRoomChat(_)
                | MetaserverRequest::SendWhisper { .. }
                | MetaserverRequest::QueryBuddies
                | MetaserverRequest::QueryOrder
                | MetaserverRequest::UpdateBuddy { .. }
                | MetaserverRequest::SearchPlayers(_)
                | MetaserverRequest::QueryPlayerInfo(_)
                | MetaserverRequest::UpdatePlayerInfo { .. }
                | MetaserverRequest::SetInGame(_)
                | MetaserverRequest::SetPlayerMode(_)
                | MetaserverRequest::RequestFullUpdate
                | MetaserverRequest::SyncGameAdd { .. }
                | MetaserverRequest::SyncGameUpdate { .. }
                | MetaserverRequest::SyncGameRemove
                | MetaserverRequest::ResetScoring
                | MetaserverRequest::SendGamePlayerList { .. }
                | MetaserverRequest::SendGamePlayerTeams(_)
                | MetaserverRequest::SendStartGame { .. }
                | MetaserverRequest::SendGameScore(_)
                | MetaserverRequest::SetRecordingStream(_)
                | MetaserverRequest::SendRecordingHeader(_)
                | MetaserverRequest::SendRecordingCommand(_)
                | MetaserverRequest::SendRecordingEnd { .. } => None,
                other => Some(other),
            }
        }

        pub fn poll(&mut self) -> Vec<MetaserverSessionEvent> {
            std::mem::take(&mut self.pending_events)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::MetaserverConnection;
#[cfg(target_arch = "wasm32")]
pub use wasm_stub::MetaserverConnection;
