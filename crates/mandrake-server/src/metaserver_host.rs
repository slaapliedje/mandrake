use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use mandrake_m3_sim::scoring::{M3PlayerRuntime, M3TeamRuntime, M3TeamScoreSnapshot};
use mandrake_m3_sim::{M3GameOutcomeKind, M3Sim, TeamCombatStats};
use mandrake_net::endpoint::Endpoint;
use mandrake_net::game_description::GameDescription;
use mandrake_net::game_kind::GameKind;
pub use mandrake_net::is_private_or_special_ip;
use mandrake_net::metaserver::client::{
    ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent,
};
use mandrake_net::metaserver::wire::{
    GameListEntry, GamePlayerTeams, GameScorePacket, HostProxyConnect, MetaserverGameBlob,
    MetaserverPlayerData, message_code, player_mode, verb,
};
use mandrake_net::player_data::{APPEARANCE_SIZE, Appearance, PlayerData, until_nul};
use mandrake_net::transport::CONNECT_TIMEOUT;
use mandrake_rec::CommandPacket;
use mandrake_rec::header::MonsterInitializer;
use mandrake_rec::m3::{M3PlayerInfo, M3RecordingHeader};
use mandrake_rec::writer::NewGameData;
use mandrake_session::metaserver::{
    build_hosted_game_blob as session_build_hosted_game_blob, normalized_wire_game_name,
};
use mandrake_session::metaserver_scoring::{
    M3GameScoreInput, M3ScorePlayerSnapshot, M3ScoreTeamRankingSnapshot, M3ScoreTeamSnapshot,
    M3TeamCombatSnapshot, Myth2RawPlayer, Myth2RawPlayerRanking, Myth2RawTeam, Myth2RawTeamRanking,
    Myth2ScoreInput, build_m3_game_player_teams, build_m3_game_score_packet,
    build_myth2_game_player_teams, build_myth2_game_score_packet,
};
pub use mandrake_session::metaserver_scoring::{
    MetaserverRecordingStream, RECORDING_HEADER_CHUNK_SIZE, player_records_from_new_game,
};
use mandrake_sim::Simulation;
use tracing::{debug, info, warn};

use crate::config::MetaserverHostConfig;

pub const INITIAL_RECONNECT_BACKOFF: Duration = Duration::from_secs(2);
pub const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(60);
pub const MAX_PENDING_PROXY_DIALS: usize = 8;

const METASERVER_DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PROXY_DIAL_ADDRS: usize = 4;
const MAX_METASERVER_READ_BYTES_PER_POLL: usize = 128 * 1024;
const RECORDING_STREAM_ROOM_MASK: u16 = 3;

pub fn proxy_target_allowed(ip: IpAddr, allow_private: bool) -> bool {
    allow_private || !is_private_or_special_ip(ip)
}

pub fn build_hosted_game_blob(
    description: &GameDescription,
    room_id: i16,
    locked: bool,
    in_progress: bool,
) -> MetaserverGameBlob {
    build_hosted_game_blob_for_kind(
        description,
        room_id,
        locked,
        in_progress,
        GameKind::of(description),
    )
}

pub fn build_hosted_game_blob_for_kind(
    description: &GameDescription,
    room_id: i16,
    locked: bool,
    in_progress: bool,
    game_kind: GameKind,
) -> MetaserverGameBlob {
    session_build_hosted_game_blob(description, room_id, game_kind, locked, in_progress)
}

fn myth2_raw_players_from_sim(sim: &Simulation) -> Vec<Myth2RawPlayer> {
    sim.engine
        .players
        .players
        .iter()
        .map(|pl| Myth2RawPlayer {
            id: pl.id,
            team: pl.team,
            active_team: pl.field_0b,
            observer_flag: pl.field_09,
            flags: pl.flags,
        })
        .collect()
}

pub fn game_player_teams_from_sim(
    game_id: u32,
    sim: &Simulation,
    game: Option<&NewGameData>,
) -> GamePlayerTeams {
    let players = myth2_raw_players_from_sim(sim);
    build_myth2_game_player_teams(game_id, &players, game)
}

pub fn game_score_from_sim(
    game_id: u32,
    sim: &Simulation,
    game: Option<&NewGameData>,
    host_user_id: u32,
) -> GameScorePacket {
    let players = myth2_raw_players_from_sim(sim);
    let view = sim.statistics();
    let (rebuilds, teams, team_rankings, player_rankings) = match view.as_ref() {
        Some(v) => (
            v.statistics.rebuilds,
            v.players
                .teams
                .iter()
                .map(|t| Myth2RawTeam {
                    flags: t.flags,
                    players: t.players,
                    captain_player: t.player,
                })
                .collect::<Vec<_>>(),
            v.statistics
                .team_rankings
                .iter()
                .map(|tr| Myth2RawTeamRanking {
                    team: tr.team,
                    rank: tr.rank,
                })
                .collect::<Vec<_>>(),
            v.statistics
                .player_rankings
                .iter()
                .map(|pr| Myth2RawPlayerRanking {
                    player: pr.player,
                    kills: pr.kills,
                    losses: pr.losses,
                    damage_dealt: pr.damage_dealt,
                    damage_taken: pr.damage_taken,
                })
                .collect::<Vec<_>>(),
        ),
        None => (0, Vec::new(), Vec::new(), Vec::new()),
    };
    let input = Myth2ScoreInput {
        game_type: sim.engine.game_type,
        game_options: sim.engine.game_options,
        end_code: sim.engine.game.end_code,
        current_tick: sim.current_tick,
        has_statistics: view.is_some(),
        statistics_rebuilds: rebuilds,
        players: &players,
        teams: &teams,
        team_rankings: &team_rankings,
        player_rankings: &player_rankings,
    };
    build_myth2_game_score_packet(game_id, &input, game, host_user_id)
}

fn map_m3_runtime_players(runtime_players: &[M3PlayerRuntime]) -> Vec<M3ScorePlayerSnapshot> {
    runtime_players
        .iter()
        .map(|p| M3ScorePlayerSnapshot {
            slot: p.slot,
            net_id: p.net_id,
            team: p.team,
            is_observer: p.is_observer,
            is_computer: p.is_computer,
            dropped: p.dropped,
        })
        .collect()
}

pub fn m3_game_player_teams_from_parts(
    game_id: u32,
    runtime_players: &[M3PlayerRuntime],
    header_players: &[M3PlayerInfo],
    lobby_players: &[PlayerData],
) -> GamePlayerTeams {
    let players = map_m3_runtime_players(runtime_players);
    build_m3_game_player_teams(game_id, &players, header_players, lobby_players)
}

pub fn game_player_teams_from_m3_sim(
    game_id: u32,
    sim: &M3Sim,
    header: &M3RecordingHeader,
    lobby_players: &[PlayerData],
) -> GamePlayerTeams {
    let runtime_players = if sim.mp_state.enabled {
        sim.mp_state.players.as_slice()
    } else {
        &[]
    };
    m3_game_player_teams_from_parts(game_id, runtime_players, &header.players, lobby_players)
}

#[allow(clippy::too_many_arguments)]
pub fn m3_game_score_from_parts(
    game_id: u32,
    game_type: i16,
    game_options: u32,
    time_limit: u32,
    elapsed_tick: u32,
    host_user_id: u32,
    team_rankings: &[M3TeamScoreSnapshot],
    occupied_teams: &[M3TeamRuntime],
    team_stats: &HashMap<i16, TeamCombatStats>,
    coop_victory: Option<bool>,
    runtime_players: &[M3PlayerRuntime],
    header_players: &[M3PlayerInfo],
    lobby_players: &[PlayerData],
    dropped_players: &[usize],
) -> GameScorePacket {
    let rankings: Vec<M3ScoreTeamRankingSnapshot> = team_rankings
        .iter()
        .map(|tr| M3ScoreTeamRankingSnapshot {
            team: tr.team,
            rank: tr.rank,
            eliminated: tr.eliminated,
            kills: tr.kills,
            casualties: tr.casualties,
            damage_dealt: tr.damage_dealt,
            damage_taken: tr.damage_taken,
        })
        .collect();
    let teams: Vec<M3ScoreTeamSnapshot> = occupied_teams
        .iter()
        .map(|t| M3ScoreTeamSnapshot {
            team: t.team,
            occupied: t.occupied,
            eliminated: t.eliminated,
            captain_player: t.captain_player,
        })
        .collect();
    let stats: Vec<M3TeamCombatSnapshot> = team_stats
        .iter()
        .map(|(&team, st)| M3TeamCombatSnapshot {
            team,
            kills: st.kills,
            casualties: st.casualties,
            damage_dealt: st.damage_dealt,
            damage_taken: st.damage_taken,
        })
        .collect();
    let players = map_m3_runtime_players(runtime_players);
    build_m3_game_score_packet(&M3GameScoreInput {
        game_id,
        game_type,
        game_options,
        time_limit,
        elapsed_tick,
        host_user_id,
        team_rankings: &rankings,
        occupied_teams: &teams,
        team_stats: &stats,
        coop_victory,
        runtime_players: &players,
        header_players,
        lobby_players,
        dropped_players,
    })
}

pub fn game_score_from_m3_sim(
    game_id: u32,
    sim: &M3Sim,
    header: &M3RecordingHeader,
    lobby_players: &[PlayerData],
    host_user_id: u32,
) -> GameScorePacket {
    game_score_from_m3_sim_with_dropped(game_id, sim, header, lobby_players, host_user_id, &[])
}

pub fn game_score_from_m3_sim_with_dropped(
    game_id: u32,
    sim: &M3Sim,
    header: &M3RecordingHeader,
    lobby_players: &[PlayerData],
    host_user_id: u32,
    dropped_players: &[usize],
) -> GameScorePacket {
    let runtime_players = if sim.mp_state.enabled {
        sim.mp_state.players.as_slice()
    } else {
        &[]
    };
    let coop_victory = sim
        .map_actions
        .game_outcome
        .map(|o| o.kind == M3GameOutcomeKind::Victory);
    m3_game_score_from_parts(
        game_id,
        header.game_type,
        header.game_options_flags,
        header.time_limit,
        sim.tick,
        host_user_id,
        &sim.mp_state.team_rankings,
        &sim.mp_state.teams,
        &sim.team_stats,
        coop_victory,
        runtime_players,
        &header.players,
        lobby_players,
        dropped_players,
    )
}

struct ActiveDialGuard(Arc<AtomicUsize>);

impl ActiveDialGuard {
    fn try_acquire(counter: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(counter.clone()))
    }
}

impl Drop for ActiveDialGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ActiveGame {
    port: u16,
    description: GameDescription,
    locked: bool,
    in_progress: bool,
    game_id: u32,
    player_metaserver_ids: Vec<u32>,
    player_teams: Option<GamePlayerTeams>,
    score_sent: bool,
}

struct PendingProxyDial {
    target: String,
    rx: mpsc::Receiver<io::Result<TcpStream>>,
    deadline: Instant,
}

enum ConnState {
    Idle {
        next_attempt: Instant,
        in_backoff: bool,
    },
    ConnectingLogin {
        rx: mpsc::Receiver<io::Result<TcpStream>>,
        deadline: Instant,
    },
    ConnectingRoom {
        rx: mpsc::Receiver<io::Result<TcpStream>>,
        deadline: Instant,
        client: Box<MetaserverClient>,
        room_flags: u16,
    },
    Connected {
        stream: TcpStream,
        client: Box<MetaserverClient>,
        room_flags: u16,
    },
}

pub struct DedicatedMetaserver {
    config: MetaserverHostConfig,
    game_kind: GameKind,
    server_name: String,
    epoch: Instant,
    initial_backoff: Duration,
    max_backoff: Duration,
    current_backoff: Duration,
    conn: ConnState,
    user_id: Option<u32>,
    room_flags: u16,
    active_game: Option<ActiveGame>,
    recording_stream: MetaserverRecordingStream,
    pending_proxy_dials: Vec<PendingProxyDial>,
    active_proxy_dials: Arc<AtomicUsize>,
}

impl DedicatedMetaserver {
    pub fn new(config: MetaserverHostConfig, server_name: &str, game_kind: GameKind) -> Self {
        let mut this = Self {
            config,
            game_kind,
            server_name: server_name.to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Idle {
                next_attempt: Instant::now(),
                in_backoff: false,
            },
            user_id: None,
            room_flags: 0,
            active_game: None,
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };
        this.begin_login_connect();
        this
    }

    pub fn game_kind(&self) -> GameKind {
        self.game_kind
    }

    pub fn active_proxy_dial_count(&self) -> usize {
        self.active_proxy_dials.load(Ordering::Acquire)
    }

    pub fn set_reconnect_backoff(&mut self, initial: Duration, max: Duration) {
        self.initial_backoff = initial;
        self.max_backoff = max.max(initial);
        self.current_backoff = self.initial_backoff;
    }

    pub fn user_id(&self) -> Option<u32> {
        self.user_id
    }

    pub fn game_id(&self) -> Option<u32> {
        self.active_game
            .as_ref()
            .map(|g| g.game_id)
            .filter(|&id| id != 0)
    }

    pub fn is_in_room(&self) -> bool {
        matches!(
            &self.conn,
            ConnState::Connected { client, .. } if matches!(client.phase(), ClientPhase::InRoom { .. })
        )
    }

    pub fn in_backoff(&self) -> bool {
        matches!(
            self.conn,
            ConnState::Idle {
                in_backoff: true,
                ..
            }
        )
    }

    pub fn advertised_port(&self, bound_port: u16) -> u16 {
        self.config.advertised_port.unwrap_or(bound_port)
    }

    pub fn wait_initial_login(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.is_in_room() && !self.in_backoff() && Instant::now() < deadline {
            self.poll(None, false);
            if self.is_in_room() || self.in_backoff() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn on_lobby_open(&mut self, port: u16, description: GameDescription, locked: bool) {
        self.pending_proxy_dials.clear();
        self.recording_stream.set_active(false);
        self.active_game = Some(ActiveGame {
            port,
            description,
            locked,
            in_progress: false,
            game_id: 0,
            player_metaserver_ids: Vec::new(),
            player_teams: None,
            score_sent: false,
        });
        let now_ms = self.now_ms();
        let room_id = self.config.room_id;
        let game_kind = self.game_kind;
        let failed = match (&mut self.conn, &self.active_game) {
            (ConnState::Connected { stream, client, .. }, Some(active))
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                let blob = build_hosted_game_blob_for_kind(
                    &active.description,
                    room_id,
                    active.locked,
                    false,
                    game_kind,
                );
                client.set_in_game(true, now_ms);
                client.add_game(active.port, 0, &blob, now_ms);
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error advertising lobby: {err}"));
        }
    }

    pub fn update_game(&mut self, description: GameDescription, locked: bool) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        active.description = description;
        active.locked = locked;
        if locked {
            self.pending_proxy_dials.clear();
        }
        let now_ms = self.now_ms();
        let room_id = self.config.room_id;
        let game_kind = self.game_kind;
        let failed = match (&mut self.conn, &self.active_game) {
            (ConnState::Connected { stream, client, .. }, Some(active))
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                let blob = build_hosted_game_blob_for_kind(
                    &active.description,
                    room_id,
                    active.locked,
                    active.in_progress,
                    game_kind,
                );
                if client.is_hosting_game() {
                    client.update_game(active.port, 0, &blob, now_ms);
                } else {
                    client.add_game(active.port, 0, &blob, now_ms);
                }
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error updating game: {err}"));
        }
    }

    pub fn on_game_start(
        &mut self,
        description: GameDescription,
        locked: bool,
        player_metaserver_ids: Vec<u32>,
    ) {
        self.pending_proxy_dials.clear();
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        active.description = description;
        active.locked = locked;
        active.in_progress = true;
        active.player_metaserver_ids = player_metaserver_ids;
        active.player_teams = None;
        active.score_sent = false;

        let now_ms = self.now_ms();
        let room_id = self.config.room_id;
        let game_kind = self.game_kind;
        let stream_allowed = self.game_kind == GameKind::Myth2
            && (self.room_flags & RECORDING_STREAM_ROOM_MASK) == RECORDING_STREAM_ROOM_MASK;
        self.recording_stream
            .set_active(stream_allowed && self.is_in_room());

        let failed = match (&mut self.conn, &self.active_game) {
            (ConnState::Connected { stream, client, .. }, Some(active))
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                let blob = build_hosted_game_blob_for_kind(
                    &active.description,
                    room_id,
                    active.locked,
                    true,
                    game_kind,
                );
                if client.is_hosting_game() {
                    client.update_game(active.port, 0, &blob, now_ms);
                } else {
                    client.add_game(active.port, 0, &blob, now_ms);
                }
                client.set_player_mode(player_mode::DEAF, now_ms);
                client.reset_game_scoring(now_ms);
                client.send_game_player_list(active.game_id, &active.player_metaserver_ids, now_ms);
                client.send_start_game(active.description.time_limit_secs(), now_ms);
                client.set_recording_stream_enabled(stream_allowed);
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error starting game: {err}"));
        }
    }

    pub fn on_sim_loaded(
        &mut self,
        sim: &Simulation,
        game: &NewGameData,
        initializers: &[MonsterInitializer],
    ) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        let teams = game_player_teams_from_sim(active.game_id, sim, Some(game));
        active.player_teams = Some(teams.clone());
        let header_chunks = if self.recording_stream.is_active() {
            self.recording_stream
                .build_header_chunks(game, initializers)
        } else {
            Vec::new()
        };
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.send_game_player_teams(teams, now_ms);
                for chunk in &header_chunks {
                    client.send_recording_header(chunk, now_ms);
                }
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!(
                "write error sending teams/recording header: {err}"
            ));
        }
    }

    pub fn on_sim_commands(&mut self, commands: &[CommandPacket]) {
        if !self.recording_stream.is_active() {
            return;
        }
        let chunks = self.recording_stream.drain_command_chunks(commands);
        if chunks.is_empty() {
            return;
        }
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                for chunk in &chunks {
                    client.send_recording_command(chunk, now_ms);
                }
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error streaming recording commands: {err}"));
        }
    }

    pub fn on_game_end(&mut self, sim: &Simulation, game: &NewGameData, final_tick: u32) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        if active.score_sent {
            return;
        }
        active.score_sent = true;
        let score = game_score_from_sim(active.game_id, sim, Some(game), self.user_id.unwrap_or(0));
        let (final_chunks, ended_tick) = if self.recording_stream.is_active() {
            let cmds = sim.recorded_commands.as_deref().unwrap_or_default();
            self.recording_stream.finish(cmds, final_tick)
        } else {
            (Vec::new(), None)
        };
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.send_game_score(score, now_ms);
                for chunk in &final_chunks {
                    client.send_recording_command(chunk, now_ms);
                }
                if let Some(tick) = ended_tick {
                    client.send_recording_end(tick, now_ms);
                    client.set_recording_stream_enabled(false);
                }
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error sending game score: {err}"));
        }
    }

    pub fn on_m3_sim_loaded(
        &mut self,
        sim: &M3Sim,
        game: &M3RecordingHeader,
        lobby_players: &[PlayerData],
    ) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        let teams = game_player_teams_from_m3_sim(active.game_id, sim, game, lobby_players);
        active.player_teams = Some(teams.clone());
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.send_game_player_teams(teams, now_ms);
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error sending Myth III teams: {err}"));
        }
    }

    pub fn on_m3_game_end(
        &mut self,
        sim: &M3Sim,
        game: &M3RecordingHeader,
        lobby_players: &[PlayerData],
    ) {
        self.on_m3_game_end_with_dropped(sim, game, lobby_players, &[]);
    }

    pub fn on_m3_game_end_with_dropped(
        &mut self,
        sim: &M3Sim,
        game: &M3RecordingHeader,
        lobby_players: &[PlayerData],
        dropped_players: &[usize],
    ) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        if active.score_sent {
            return;
        }
        active.score_sent = true;
        let score = game_score_from_m3_sim_with_dropped(
            active.game_id,
            sim,
            game,
            lobby_players,
            self.user_id.unwrap_or(0),
            dropped_players,
        );
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.send_game_score(score, now_ms);
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error sending Myth III game score: {err}"));
        }
    }

    pub fn on_return_to_lobby(&mut self, description: GameDescription, locked: bool) {
        self.recording_stream.set_active(false);
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        active.description = description;
        active.locked = locked;
        active.in_progress = false;
        active.player_metaserver_ids.clear();
        active.player_teams = None;
        active.score_sent = false;

        let now_ms = self.now_ms();
        let room_id = self.config.room_id;
        let game_kind = self.game_kind;
        let failed = match (&mut self.conn, &self.active_game) {
            (ConnState::Connected { stream, client, .. }, Some(active))
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.set_recording_stream_enabled(false);
                client.set_player_mode(player_mode::NORMAL, now_ms);
                let blob = build_hosted_game_blob_for_kind(
                    &active.description,
                    room_id,
                    active.locked,
                    false,
                    game_kind,
                );
                if client.is_hosting_game() {
                    client.update_game(active.port, 0, &blob, now_ms);
                } else {
                    client.add_game(active.port, 0, &blob, now_ms);
                }
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error returning to lobby: {err}"));
        }
    }

    pub fn on_lobby_close(&mut self) {
        self.active_game = None;
        self.pending_proxy_dials.clear();
        self.recording_stream.set_active(false);
        let now_ms = self.now_ms();
        let failed = match &mut self.conn {
            ConnState::Connected { stream, client, .. }
                if matches!(client.phase(), ClientPhase::InRoom { .. }) =>
            {
                client.set_recording_stream_enabled(false);
                client.remove_game(now_ms);
                client.set_player_mode(player_mode::NORMAL, now_ms);
                client.set_in_game(false, now_ms);
                flush_stream(stream, client).err()
            }
            _ => None,
        };
        if let Some(err) = failed {
            self.schedule_reconnect(&format!("write error closing lobby: {err}"));
        }
    }

    pub fn poll(&mut self, mut endpoint: Option<&mut Endpoint>, lobby_accepting: bool) {
        self.poll_proxy_dials(endpoint.as_deref_mut(), lobby_accepting);
        let can_accept_proxy = lobby_accepting && endpoint.is_some();

        let now = Instant::now();
        match &mut self.conn {
            ConnState::Idle { next_attempt, .. } => {
                if now >= *next_attempt {
                    self.begin_login_connect();
                }
            }
            ConnState::ConnectingLogin { rx, deadline } => match rx.try_recv() {
                Ok(Ok(stream)) => {
                    if let Err(err) = configure_stream(&stream) {
                        self.schedule_reconnect(&format!("configure login socket failed: {err}"));
                        return;
                    }
                    let cfg = self.login_config();
                    let now_ms = self.now_ms();
                    let mut client = Box::new(MetaserverClient::new(cfg, now_ms));
                    let mut stream = stream;
                    if let Err(err) = flush_stream(&mut stream, &mut client) {
                        self.schedule_reconnect(&format!("initial login write failed: {err}"));
                        return;
                    }
                    self.conn = ConnState::Connected {
                        stream,
                        client,
                        room_flags: 0,
                    };
                }
                Ok(Err(err)) => {
                    self.schedule_reconnect(&format!("login connect failed: {err}"));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.schedule_reconnect("login dial worker aborted");
                }
                Err(mpsc::TryRecvError::Empty) if now >= *deadline => {
                    self.schedule_reconnect("login connect timed out");
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            ConnState::ConnectingRoom { rx, deadline, .. } => match rx.try_recv() {
                Ok(Ok(stream)) => {
                    if let Err(err) = configure_stream(&stream) {
                        self.schedule_reconnect(&format!("configure room socket failed: {err}"));
                        return;
                    }
                    let ConnState::ConnectingRoom {
                        mut client,
                        room_flags,
                        ..
                    } = std::mem::replace(
                        &mut self.conn,
                        ConnState::Idle {
                            next_attempt: Instant::now(),
                            in_backoff: false,
                        },
                    )
                    else {
                        return;
                    };
                    let mut stream = stream;
                    if let Err(err) = flush_stream(&mut stream, &mut client) {
                        self.schedule_reconnect(&format!("initial room write failed: {err}"));
                        return;
                    }
                    self.conn = ConnState::Connected {
                        stream,
                        client,
                        room_flags,
                    };
                }
                Ok(Err(err)) => {
                    self.schedule_reconnect(&format!("room connect failed: {err}"));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.schedule_reconnect("room dial worker aborted");
                }
                Err(mpsc::TryRecvError::Empty) if now >= *deadline => {
                    self.schedule_reconnect("room connect timed out");
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            ConnState::Connected { .. } => {
                self.poll_connected(can_accept_proxy);
            }
        }
    }

    fn poll_connected(&mut self, can_accept_proxy: bool) {
        let now_ms = self.now_ms();
        let (events, read_err, eof, phase_after, room_flags) = {
            let ConnState::Connected {
                stream,
                client,
                room_flags,
            } = &mut self.conn
            else {
                return;
            };
            let mut buf = [0u8; 8192];
            let mut total_read = 0usize;
            let mut eof = false;
            let mut read_err = None;
            while total_read < MAX_METASERVER_READ_BYTES_PER_POLL {
                let cap = (MAX_METASERVER_READ_BYTES_PER_POLL - total_read).min(buf.len());
                match stream.read(&mut buf[..cap]) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) => {
                        total_read += n;
                        client.receive(&buf[..n]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        read_err = Some(e);
                        break;
                    }
                }
            }
            let events = client.poll(now_ms);
            (events, read_err, eof, client.phase(), *room_flags)
        };

        let mut transition_to_room: Option<(String, u16, u16)> = None;
        let mut disconnect_reason: Option<String> = None;

        for event in events {
            match event {
                MetaserverEvent::LoggedIn { user_id, .. } => {
                    self.user_id = Some(user_id);
                    info!("metaserver: logged in as user {user_id}");
                }
                MetaserverEvent::RoomList(_) => {
                    if phase_after == ClientPhase::LoginReady {
                        let ConnState::Connected { client, .. } = &mut self.conn else {
                            break;
                        };
                        if let Some(target) = client.connect_room(self.config.room_id, now_ms) {
                            transition_to_room =
                                Some((target.host, target.port, target.room_flags));
                        } else {
                            disconnect_reason = Some(format!(
                                "room {} not found in metaserver room list",
                                self.config.room_id
                            ));
                        }
                        break;
                    }
                }
                MetaserverEvent::RoomEntered {
                    room_id, user_id, ..
                } => {
                    self.user_id = Some(user_id);
                    self.room_flags = room_flags;
                    self.current_backoff = self.initial_backoff;
                    info!("metaserver: entered room {room_id} as user {user_id}");
                    self.restore_active_game_in_room(room_id, now_ms);
                }
                MetaserverEvent::GameList(entries) => {
                    self.update_game_id_from_list(&entries);
                }
                MetaserverEvent::HostProxyConnect(proxy) => {
                    self.handle_proxy_connect(proxy, can_accept_proxy);
                }
                MetaserverEvent::ServerMessage { code, text } => {
                    let msg = String::from_utf8_lossy(until_nul(&text));
                    if code != message_code::ROOM_LOGIN_OK
                        && matches!(
                            phase_after,
                            ClientPhase::LoginAuthWait | ClientPhase::RoomLoginWait { .. }
                        )
                    {
                        disconnect_reason =
                            Some(format!("metaserver rejected login (code {code}): {msg}"));
                        break;
                    }
                    debug!("metaserver: server message {code}: {msg}");
                }
                MetaserverEvent::ProtocolError(err) => {
                    warn!("metaserver: protocol error: {err}");
                }
                MetaserverEvent::Disconnected => {
                    disconnect_reason = Some("metaserver client disconnected".to_owned());
                    break;
                }
                _ => {}
            }
        }

        if let Some((host, port, next_room_flags)) = transition_to_room {
            let ConnState::Connected { stream, client, .. } = std::mem::replace(
                &mut self.conn,
                ConnState::Idle {
                    next_attempt: Instant::now(),
                    in_backoff: false,
                },
            ) else {
                return;
            };
            let _ = stream.shutdown(Shutdown::Both);
            let rx = spawn_tcp_dial(host, port, METASERVER_DIAL_TIMEOUT);
            self.conn = ConnState::ConnectingRoom {
                rx,
                deadline: Instant::now() + METASERVER_DIAL_TIMEOUT + Duration::from_secs(1),
                client,
                room_flags: next_room_flags,
            };
            return;
        }

        if let Some(reason) = disconnect_reason {
            self.schedule_reconnect(&reason);
            return;
        }

        if let ConnState::Connected { stream, client, .. } = &mut self.conn
            && let Err(err) = flush_stream(stream, client)
        {
            self.schedule_reconnect(&format!("metaserver write error: {err}"));
            return;
        }

        if let Some(err) = read_err {
            self.schedule_reconnect(&format!("metaserver read error: {err}"));
        } else if eof {
            if let ConnState::Connected { client, .. } = &mut self.conn {
                let _ = client.connection_lost();
            }
            self.schedule_reconnect("metaserver connection closed");
        }
    }

    fn restore_active_game_in_room(&mut self, room_id: i16, now_ms: u64) {
        let ConnState::Connected { client, .. } = &mut self.conn else {
            return;
        };
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        active.game_id = 0;
        let blob = build_hosted_game_blob_for_kind(
            &active.description,
            room_id,
            active.locked,
            active.in_progress,
            self.game_kind,
        );
        client.set_in_game(true, now_ms);
        client.add_game(active.port, 0, &blob, now_ms);
        if active.in_progress {
            client.set_player_mode(player_mode::DEAF, now_ms);
            client.reset_game_scoring(now_ms);
            client.send_game_player_list(0, &active.player_metaserver_ids, now_ms);
            if let Some(mut teams) = active.player_teams.clone() {
                teams.game_id = 0;
                client.send_game_player_teams(teams, now_ms);
            }
            client.send_start_game(active.description.time_limit_secs(), now_ms);
        }
    }

    fn update_game_id_from_list(&mut self, entries: &[GameListEntry]) {
        let Some(active) = self.active_game.as_mut() else {
            return;
        };
        let host_user_id = self.user_id.filter(|&id| id != 0);
        let expected_name = normalized_wire_game_name(&active.description.game_name);
        let mut fallback_id = None;
        for entry in entries {
            match u16::from(entry.aux.verb) {
                verb::ADD | verb::CHANGE => {
                    if active.game_id != 0 || entry.aux.port != active.port {
                        continue;
                    }
                    if let Some(uid) = host_user_id
                        && entry.aux.creating_player_id != 0
                        && entry.aux.creating_player_id != uid
                    {
                        continue;
                    }
                    let Ok(blob) = entry.game_blob() else {
                        continue;
                    };
                    if blob.game_kind() == self.game_kind
                        && normalized_wire_game_name(&blob.game_name) == expected_name
                    {
                        if host_user_id.is_none_or(|uid| entry.aux.creating_player_id == uid) {
                            active.game_id = entry.aux.game_id;
                            fallback_id = None;
                            debug!(
                                "metaserver: learned own game_id {} for \"{}\"",
                                active.game_id,
                                String::from_utf8_lossy(&active.description.game_name)
                            );
                        } else if fallback_id.is_none() {
                            fallback_id = Some(entry.aux.game_id);
                        }
                    }
                }
                verb::DELETE => {
                    if active.game_id != 0 && active.game_id == entry.aux.game_id {
                        active.game_id = 0;
                    }
                    if fallback_id == Some(entry.aux.game_id) {
                        fallback_id = None;
                    }
                }
                _ => {}
            }
        }
        if active.game_id == 0
            && let Some(id) = fallback_id
        {
            active.game_id = id;
            debug!(
                "metaserver: learned own game_id {} for \"{}\"",
                active.game_id,
                String::from_utf8_lossy(&active.description.game_name)
            );
        }
    }

    fn handle_proxy_connect(&mut self, proxy: HostProxyConnect, can_accept_proxy: bool) {
        let raw_host = String::from_utf8_lossy(until_nul(&proxy.host))
            .trim()
            .to_owned();
        let host = raw_host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&raw_host)
            .to_owned();
        if !can_accept_proxy {
            debug!(
                "metaserver: ignoring 0x0016 reverse-connect to {}:{} (lobby not accepting)",
                host, proxy.port
            );
            return;
        }
        if host.is_empty() || proxy.port == 0 {
            warn!(
                "metaserver: ignoring malformed 0x0016 reverse-connect ({host:?}:{})",
                proxy.port
            );
            return;
        }
        if let Ok(ip) = host.parse::<IpAddr>()
            && !proxy_target_allowed(ip, self.config.allow_private_proxy_connect)
        {
            warn!(
                "metaserver: blocked 0x0016 reverse-connect to private/special address {ip}:{}",
                proxy.port
            );
            return;
        }
        let Some(dial_guard) =
            ActiveDialGuard::try_acquire(&self.active_proxy_dials, MAX_PENDING_PROXY_DIALS)
        else {
            warn!(
                "metaserver: ignoring 0x0016 reverse-connect to {}:{}: max {} live dials reached",
                host, proxy.port, MAX_PENDING_PROXY_DIALS
            );
            return;
        };
        let target = format!("{host}:{}", proxy.port);
        let allow_private = self.config.allow_private_proxy_connect;
        let port = proxy.port;
        let (tx, rx) = mpsc::channel();
        let dial_host = host;
        if let Err(err) = thread::Builder::new()
            .name("m2-srv-proxy-dial".to_owned())
            .spawn(move || {
                let _guard = dial_guard;
                let res = dial_proxy_peer(&dial_host, port, allow_private);
                let _ = tx.send(res);
            })
        {
            warn!("metaserver: failed to spawn reverse-connect dial thread for {target}: {err}");
            return;
        }
        self.pending_proxy_dials.push(PendingProxyDial {
            target,
            rx,
            deadline: Instant::now() + CONNECT_TIMEOUT + Duration::from_secs(1),
        });
    }

    fn poll_proxy_dials(&mut self, endpoint: Option<&mut Endpoint>, lobby_accepting: bool) {
        if !lobby_accepting || endpoint.is_none() {
            self.pending_proxy_dials.clear();
            return;
        }
        if self.pending_proxy_dials.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut still_pending = Vec::new();
        let mut ready = Vec::new();
        for dial in self.pending_proxy_dials.drain(..) {
            match dial.rx.try_recv() {
                Ok(Ok(stream)) => ready.push((dial.target, stream)),
                Ok(Err(err)) => {
                    warn!(
                        "metaserver: reverse-connect to {} failed: {err}",
                        dial.target
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    warn!(
                        "metaserver: reverse-connect dial worker for {} exited early",
                        dial.target
                    );
                }
                Err(mpsc::TryRecvError::Empty) if now >= dial.deadline => {
                    warn!("metaserver: reverse-connect to {} timed out", dial.target);
                }
                Err(mpsc::TryRecvError::Empty) => still_pending.push(dial),
            }
        }
        self.pending_proxy_dials = still_pending;
        if let Some(ep) = endpoint {
            for (target, stream) in ready {
                if ep.accept_outbound_stream(stream) {
                    info!("metaserver: accepted reverse-connect peer {target}");
                } else {
                    warn!("metaserver: host rejected reverse-connect peer {target}");
                }
            }
        }
    }

    fn begin_login_connect(&mut self) {
        let host = self.config.host.clone();
        let port = self.config.port;
        let rx = spawn_tcp_dial(host, port, METASERVER_DIAL_TIMEOUT);
        self.conn = ConnState::ConnectingLogin {
            rx,
            deadline: Instant::now() + METASERVER_DIAL_TIMEOUT + Duration::from_secs(1),
        };
    }

    fn schedule_reconnect(&mut self, reason: &str) {
        let prev = std::mem::replace(
            &mut self.conn,
            ConnState::Idle {
                next_attempt: Instant::now() + self.current_backoff,
                in_backoff: true,
            },
        );
        if let ConnState::Connected { stream, .. } = prev {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(active) = self.active_game.as_mut() {
            active.game_id = 0;
        }
        self.recording_stream.set_active(false);
        let delay = self.current_backoff;
        self.current_backoff = next_backoff(self.current_backoff, self.max_backoff);
        warn!(
            "metaserver: {reason}; reconnecting in {} ms",
            delay.as_millis()
        );
    }

    fn login_config(&self) -> LoginConfig {
        let guest = self.config.login.trim().is_empty();
        let login_bytes = if guest {
            if self.server_name.is_empty() {
                b"Guest".to_vec()
            } else {
                self.server_name.as_bytes().to_vec()
            }
        } else {
            self.config.login.as_bytes().to_vec()
        };
        let display_name = if self.server_name.is_empty() {
            login_bytes.clone()
        } else {
            self.server_name.as_bytes().to_vec()
        };
        let mut appearance = Appearance::read(&[0u8; APPEARANCE_SIZE]);
        let name_len = display_name.len().min(appearance.name.len() - 1);
        appearance.name[..name_len].copy_from_slice(&display_name[..name_len]);
        let team_len = display_name.len().min(appearance.team_name.len() - 1);
        appearance.team_name[..team_len].copy_from_slice(&display_name[..team_len]);
        let mut player_data = MetaserverPlayerData::from_appearance_for_kind(
            &appearance,
            self.active_game.is_some(),
            self.game_kind,
        );
        player_data.name = display_name.clone();
        player_data.team_name = display_name;
        LoginConfig {
            login_host: self.config.host.clone(),
            login_port: self.config.port,
            login: login_bytes,
            password: if guest {
                Vec::new()
            } else {
                self.config.password.as_bytes().to_vec()
            },
            guest,
            update_appearance: false,
            player_data,
            language: 0,
            ..LoginConfig::default()
        }
        .with_game_kind(self.game_kind)
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
}

impl Drop for DedicatedMetaserver {
    fn drop(&mut self) {
        if self.active_game.is_some() {
            self.on_lobby_close();
        }
        let now_ms = self.now_ms();
        if let ConnState::Connected { stream, client, .. } = &mut self.conn {
            client.logout(now_ms);
            let _ = flush_stream(stream, client);
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

pub fn next_backoff(current: Duration, max: Duration) -> Duration {
    current.saturating_mul(2).min(max)
}

fn configure_stream(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_nonblocking(true)?;
    Ok(())
}

fn flush_stream(stream: &mut TcpStream, client: &mut MetaserverClient) -> io::Result<()> {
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

fn spawn_tcp_dial(
    host: String,
    port: u16,
    timeout: Duration,
) -> mpsc::Receiver<io::Result<TcpStream>> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("m2-srv-meta-dial".to_owned())
        .spawn(move || {
            let res = connect_tcp(&host, port, timeout);
            let _ = tx.send(res);
        });
    rx
}

fn connect_tcp_addrs(addrs: &[SocketAddr], timeout: Duration) -> io::Result<TcpStream> {
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "no addresses resolved",
        ));
    }
    let deadline = Instant::now() + timeout;
    let mut last_err = None;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "connection timed out")
            }));
        }
        match TcpStream::connect_timeout(addr, remaining) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("connection failed")))
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("no addresses resolved for {host}:{port}"),
        ));
    }
    connect_tcp_addrs(&addrs, timeout)
}

fn dial_proxy_peer(host: &str, port: u16, allow_private: bool) -> io::Result<TcpStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()?
        .take(MAX_PROXY_DIAL_ADDRS)
        .collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("no addresses resolved for {host}:{port}"),
        ));
    }
    let mut last_err = None;
    let mut blocked_any = false;
    for addr in addrs {
        if !proxy_target_allowed(addr.ip(), allow_private) {
            blocked_any = true;
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            last_err = Some(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("reverse-connect to {host}:{port} timed out"),
            ));
            break;
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    if let Some(err) = last_err {
        Err(err)
    } else if blocked_any {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("blocked reverse-connect to private/special address for {host}:{port}"),
        ))
    } else {
        Err(io::Error::other("reverse-connect failed"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_net::game_description::{FLAG_CLOSED, FLAG_IN_PROGRESS};
    use mandrake_net::metaserver::wire::GamePlayerTeamEntry;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn ssrf_guard_blocks_private_loopback_link_local_and_mapped_v6() {
        let blocked = [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 5, 4)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::BROADCAST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V6("fe80::1".parse().unwrap()),
            IpAddr::V6("fc00::1".parse().unwrap()),
            IpAddr::V6("fec0::1".parse().unwrap()),
            IpAddr::V6("2001:db8::1".parse().unwrap()),
            IpAddr::V6("2001::1".parse().unwrap()),
            IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
            IpAddr::V6("::ffff:10.0.0.1".parse().unwrap()),
            IpAddr::V6("::ffff:93.184.216.34".parse().unwrap()),
            IpAddr::V6("::ffff:0:10.0.0.1".parse().unwrap()),
            IpAddr::V6("::127.0.0.1".parse().unwrap()),
            IpAddr::V6("64:ff9b::127.0.0.1".parse().unwrap()),
            IpAddr::V6("64:ff9b:1::10.0.0.1".parse().unwrap()),
            IpAddr::V6("2002:7f00:0001::1".parse().unwrap()),
        ];
        for ip in blocked {
            assert!(
                !proxy_target_allowed(ip, false),
                "expected {ip} to be blocked when allow_private=false"
            );
            assert!(
                proxy_target_allowed(ip, true),
                "expected {ip} to be allowed when allow_private=true"
            );
        }

        let public = [
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()),
        ];
        for ip in public {
            assert!(
                proxy_target_allowed(ip, false),
                "expected public {ip} to be allowed"
            );
        }
    }

    #[test]
    fn active_dial_guard_tracks_live_threads_across_cap_and_drop() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut guards = Vec::new();
        for i in 0..MAX_PENDING_PROXY_DIALS {
            let g = ActiveDialGuard::try_acquire(&counter, MAX_PENDING_PROXY_DIALS)
                .unwrap_or_else(|| panic!("expected slot {i}"));
            guards.push(g);
        }
        assert_eq!(counter.load(Ordering::Acquire), MAX_PENDING_PROXY_DIALS);
        assert!(ActiveDialGuard::try_acquire(&counter, MAX_PENDING_PROXY_DIALS).is_none());

        drop(guards.pop());
        assert_eq!(counter.load(Ordering::Acquire), MAX_PENDING_PROXY_DIALS - 1);
        let replacement = ActiveDialGuard::try_acquire(&counter, MAX_PENDING_PROXY_DIALS);
        assert!(replacement.is_some());
        drop(replacement);
        drop(guards);
        assert_eq!(counter.load(Ordering::Acquire), 0);

        let mut host = DedicatedMetaserver {
            config: MetaserverHostConfig {
                host: "127.0.0.1".to_owned(),
                port: 6321,
                login: String::new(),
                password: String::new(),
                room_id: 0,
                advertised_port: None,
                allow_private_proxy_connect: true,
            },
            game_kind: GameKind::Myth2,
            server_name: "GuardTest".to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Idle {
                next_attempt: Instant::now() + Duration::from_secs(60),
                in_backoff: false,
            },
            user_id: None,
            room_flags: 0,
            active_game: None,
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let mut handles = Vec::new();
        for _ in 0..MAX_PENDING_PROXY_DIALS {
            let guard =
                ActiveDialGuard::try_acquire(&host.active_proxy_dials, MAX_PENDING_PROXY_DIALS)
                    .unwrap();
            let rx = release_rx.clone();
            handles.push(thread::spawn(move || {
                let _guard = guard;
                let _ = rx.lock().unwrap().recv();
            }));
        }
        assert!(host.pending_proxy_dials.is_empty());
        assert_eq!(host.active_proxy_dial_count(), MAX_PENDING_PROXY_DIALS);
        host.handle_proxy_connect(
            HostProxyConnect {
                port: 3453,
                host: b"127.0.0.1".to_vec(),
            },
            true,
        );
        assert!(
            host.pending_proxy_dials.is_empty(),
            "cap must still block spawns while live dial threads hold RAII guards"
        );
        drop(release_tx);
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(host.active_proxy_dial_count(), 0);
    }

    #[test]
    fn update_game_id_from_list_does_not_overwrite_already_bound_id() {
        use mandrake_net::game_description::{GameParameters, PARAMETERS_SIZE, PluginList};
        use mandrake_net::metaserver::wire::GameAuxData;

        let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
        params.max_players = 4;
        let desc = GameDescription {
            parameters: params,
            plugins: PluginList::default(),
            foundation_checksum: 0,
            field_230: 0,
            flags: 0,
            player_count: 1,
            game_name: b"Shared Name".to_vec(),
            map_name: b"Map".to_vec(),
        };
        let blob = build_hosted_game_blob(&desc, 0, false, false);
        let raw_data = blob.to_bytes();

        let make_entry = |game_id: u32, verb_code: u16| GameListEntry {
            aux: GameAuxData {
                game_id,
                host_ip: u32::from(Ipv4Addr::LOCALHOST),
                port: 3453,
                verb: verb_code as u8,
                game_version: 0,
                seconds_remaining: 0,
                creating_player_id: 0,
                game_data_length: raw_data.len() as u16,
                unused_16: [0; 2],
                unused_18: [0; 8],
            },
            raw_data: raw_data.clone(),
        };

        let mut host = DedicatedMetaserver {
            config: MetaserverHostConfig {
                host: "127.0.0.1".to_owned(),
                port: 6321,
                login: String::new(),
                password: String::new(),
                room_id: 0,
                advertised_port: None,
                allow_private_proxy_connect: false,
            },
            game_kind: GameKind::Myth2,
            server_name: "Test".to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Idle {
                next_attempt: Instant::now() + Duration::from_secs(60),
                in_backoff: false,
            },
            user_id: None,
            room_flags: 0,
            active_game: Some(ActiveGame {
                port: 3453,
                description: desc,
                locked: false,
                in_progress: false,
                game_id: 0,
                player_metaserver_ids: Vec::new(),
                player_teams: None,
                score_sent: false,
            }),
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };

        host.update_game_id_from_list(&[make_entry(101, verb::ADD)]);
        assert_eq!(host.game_id(), Some(101));

        host.update_game_id_from_list(&[make_entry(202, verb::ADD)]);
        assert_eq!(
            host.game_id(),
            Some(101),
            "another host with same port and name must not hijack bound game_id"
        );

        host.update_game_id_from_list(&[make_entry(202, verb::DELETE)]);
        assert_eq!(host.game_id(), Some(101));

        host.update_game_id_from_list(&[make_entry(101, verb::DELETE)]);
        assert_eq!(host.game_id(), None);

        host.update_game_id_from_list(&[make_entry(303, verb::ADD)]);
        assert_eq!(host.game_id(), Some(303));
    }

    #[test]
    fn update_game_id_from_list_truncates_long_names_and_prefers_creating_player_id() {
        use mandrake_net::game_description::{GameParameters, PARAMETERS_SIZE, PluginList};
        use mandrake_net::metaserver::wire::GameAuxData;

        let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
        params.max_players = 4;
        let long_name = b"Dedicated Tournament Match With Name Longer Than 31 Bytes".to_vec();
        let desc = GameDescription {
            parameters: params,
            plugins: PluginList::default(),
            foundation_checksum: 0,
            field_230: 0,
            flags: 0,
            player_count: 1,
            game_name: long_name,
            map_name: b"Map".to_vec(),
        };
        let blob = build_hosted_game_blob(&desc, 0, false, false);
        let raw_data = blob.to_bytes();
        assert_eq!(
            MetaserverGameBlob::read(&raw_data).unwrap().game_name.len(),
            31
        );

        let make_entry = |game_id: u32, creating_player_id: u32| GameListEntry {
            aux: GameAuxData {
                game_id,
                host_ip: u32::from(Ipv4Addr::LOCALHOST),
                port: 3453,
                verb: verb::ADD as u8,
                game_version: 0,
                seconds_remaining: 0,
                creating_player_id,
                game_data_length: raw_data.len() as u16,
                unused_16: [0; 2],
                unused_18: [0; 8],
            },
            raw_data: raw_data.clone(),
        };

        let mut host = DedicatedMetaserver {
            config: MetaserverHostConfig {
                host: "127.0.0.1".to_owned(),
                port: 6321,
                login: String::new(),
                password: String::new(),
                room_id: 0,
                advertised_port: None,
                allow_private_proxy_connect: false,
            },
            game_kind: GameKind::Myth2,
            server_name: "Test".to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Idle {
                next_attempt: Instant::now() + Duration::from_secs(60),
                in_backoff: false,
            },
            user_id: Some(777),
            room_flags: 0,
            active_game: Some(ActiveGame {
                port: 3453,
                description: desc,
                locked: false,
                in_progress: false,
                game_id: 0,
                player_metaserver_ids: Vec::new(),
                player_teams: None,
                score_sent: false,
            }),
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };

        host.update_game_id_from_list(&[make_entry(111, 888)]);
        assert_eq!(
            host.game_id(),
            None,
            "entry created by a different player_id must not bind"
        );

        host.update_game_id_from_list(&[
            make_entry(111, 888),
            make_entry(222, 0),
            make_entry(333, 777),
        ]);
        assert_eq!(
            host.game_id(),
            Some(333),
            "exact creating_player_id match must win over creator=0 fallback"
        );
    }

    #[test]
    fn connect_tcp_addrs_falls_through_dead_addr_and_connects_to_live() {
        use std::net::TcpListener;

        let dead = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);

        let live = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let live_addr = live.local_addr().unwrap();

        // Windows Winsock retries SYN to a closed loopback port for ~2-2.5 s before returning WSAECONNREFUSED.
        let stream = connect_tcp_addrs(&[dead_addr, live_addr], Duration::from_secs(10)).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), live_addr);
    }

    #[test]
    fn poll_connected_caps_bytes_read_per_poll_to_128_kib() {
        use mandrake_net::metaserver::client::LoginConfig;
        use std::net::TcpListener;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let client_stream = TcpStream::connect(addr).unwrap();
        let (mut server_stream, _) = listener.accept().unwrap();
        configure_stream(&client_stream).unwrap();

        let keepalive = mandrake_net::metaserver::wire::encode_frame(
            mandrake_net::metaserver::wire::kind::KEEPALIVE,
            &[],
            None,
        )
        .unwrap();
        let mut flood = Vec::with_capacity(MAX_METASERVER_READ_BYTES_PER_POLL + 32 * 1024);
        while flood.len() < MAX_METASERVER_READ_BYTES_PER_POLL + 32 * 1024 {
            flood.extend_from_slice(&keepalive);
        }
        let writer = thread::spawn(move || {
            let _ = server_stream.write_all(&flood);
            server_stream
        });

        let mut host = DedicatedMetaserver {
            config: MetaserverHostConfig {
                host: "127.0.0.1".to_owned(),
                port: 6321,
                login: String::new(),
                password: String::new(),
                room_id: 0,
                advertised_port: None,
                allow_private_proxy_connect: false,
            },
            game_kind: GameKind::Myth2,
            server_name: "FloodTest".to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Connected {
                stream: client_stream,
                client: Box::new(MetaserverClient::new(
                    LoginConfig {
                        game_kind: mandrake_net::game_kind::GameKind::Myth2,
                        login_host: "127.0.0.1".to_owned(),
                        login_port: 6321,
                        login: b"FloodTest".to_vec(),
                        password: Vec::new(),
                        guest: true,
                        update_appearance: false,
                        player_data: MetaserverPlayerData::default(),
                        language: 0,
                    },
                    0,
                )),
                room_flags: 0,
            },
            user_id: None,
            room_flags: 0,
            active_game: None,
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };

        let _server = writer.join().unwrap();
        host.poll_connected(false);
        assert!(matches!(host.conn, ConnState::Connected { .. }));

        let ConnState::Connected { stream, .. } = &mut host.conn else {
            panic!("expected still connected");
        };
        let mut leftover = [0u8; 4096];
        let n = stream
            .read(&mut leftover)
            .expect("expected leftover bytes after 128 KiB cap");
        assert!(n > 0);
    }

    #[test]
    fn backoff_doubles_and_caps_at_max() {
        let mut d = INITIAL_RECONNECT_BACKOFF;
        assert_eq!(d, Duration::from_secs(2));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(4));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(8));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(16));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(32));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(60));
        d = next_backoff(d, MAX_RECONNECT_BACKOFF);
        assert_eq!(d, Duration::from_secs(60));
    }

    #[test]
    fn recording_stream_chunks_header_commands_and_end() {
        let game = NewGameData::solo(&mandrake_rec::writer::SoloNewGame {
            mesh: mandrake_common::FourCC(*b"02wi"),
            difficulty: 2,
            seed: 0x1234_5678,
            options: 0,
            plugins: Vec::new(),
        });
        let mut stream = MetaserverRecordingStream::new();
        assert!(stream.build_header_chunks(&game, &[]).is_empty());

        stream.set_active(true);
        let hdr = stream.build_header_chunks(&game, &[]);
        assert!(!hdr.is_empty());
        assert!(stream.header_sent());
        assert!(hdr.iter().all(|c| c.len() <= RECORDING_HEADER_CHUNK_SIZE));

        let first = CommandPacket::parse(1, 0, 1, &[1, 2, 3, 4]);
        let second = CommandPacket::parse(2, 0, 1, &[5, 6, 7, 8]);
        let mid = stream.drain_command_chunks(std::slice::from_ref(&first));
        assert_eq!(mid, vec![first.to_bytes()]);
        let (final_chunks, final_tick) = stream.finish(&[first, second.clone()], 123);
        assert_eq!(final_chunks, vec![second.to_bytes()]);
        assert_eq!(final_tick, Some(123));
        assert!(!stream.is_active());
    }

    #[test]
    fn myth3_login_config_blob_and_recording_stream_suppression() {
        use mandrake_net::game_description::PluginList;
        use mandrake_net::game_kind::M3_GAMEPLAY_VERSION;
        use mandrake_net::player_data::{M3_BUILD_NUMBER, M3_PLAYER_VERSION};

        let mut host = DedicatedMetaserver {
            config: MetaserverHostConfig {
                host: "127.0.0.1".to_owned(),
                port: 6321,
                login: "m3host".to_owned(),
                password: "pw".to_owned(),
                room_id: 1,
                advertised_port: None,
                allow_private_proxy_connect: false,
            },
            game_kind: GameKind::Myth3,
            server_name: "M3 Dedicated".to_owned(),
            epoch: Instant::now(),
            initial_backoff: INITIAL_RECONNECT_BACKOFF,
            max_backoff: MAX_RECONNECT_BACKOFF,
            current_backoff: INITIAL_RECONNECT_BACKOFF,
            conn: ConnState::Idle {
                next_attempt: Instant::now() + Duration::from_secs(60),
                in_backoff: false,
            },
            user_id: Some(101),
            room_flags: RECORDING_STREAM_ROOM_MASK,
            active_game: None,
            recording_stream: MetaserverRecordingStream::new(),
            pending_proxy_dials: Vec::new(),
            active_proxy_dials: Arc::new(AtomicUsize::new(0)),
        };

        let cfg = host.login_config();
        assert_eq!(cfg.game_kind, GameKind::Myth3);
        assert_eq!(cfg.player_data.version, M3_PLAYER_VERSION);
        assert_eq!(cfg.player_data.build, M3_BUILD_NUMBER);
        assert_eq!(cfg.player_data.name, b"M3 Dedicated");

        let desc = mandrake_session::net::m3_host_description(
            &mandrake_session::Text(b"M3 Dedicated".to_vec()),
            &mandrake_session::Text::default(),
            0x1234_5678,
            None,
            PluginList::default(),
        );
        let blob = build_hosted_game_blob_for_kind(&desc, 1, true, true, GameKind::Myth3);
        assert_eq!(blob.game_kind(), GameKind::Myth3);
        assert_eq!(blob.parameters.version, M3_GAMEPLAY_VERSION);
        assert_eq!(blob.parameters.field_28, 1);
        assert_ne!(blob.flags & FLAG_CLOSED, 0);
        assert_ne!(blob.flags & FLAG_IN_PROGRESS, 0);

        host.on_lobby_open(3453, desc.clone(), false);
        host.on_game_start(desc, false, vec![101, 202]);
        assert!(
            !host.recording_stream.is_active(),
            "Myth III dedicated hosts must not stream Myth II .m2rec recordings"
        );
    }

    #[test]
    fn m3_player_teams_and_score_packets_cover_mp_ties_and_coop() {
        let mut p1 = PlayerData::new(b"Alric", b"Light", [0; 8]);
        p1.net_id = 1;
        p1.metaserver = 1;
        p1.metaserver_id = 101;
        let mut p2 = PlayerData::new(b"Shiver", b"Dark", [0; 8]);
        p2.net_id = 2;
        p2.metaserver = 1;
        p2.metaserver_id = 202;
        let mut obs = PlayerData::new(b"Server", b"Server", [0; 8]);
        obs.net_id = 0;
        obs.metaserver = 1;
        obs.metaserver_id = 999;
        let lobby = vec![obs, p1, p2];

        let runtime = vec![
            M3PlayerRuntime {
                slot: 0,
                net_id: 1,
                captain: 1,
                team: 0,
                initial_team: 0,
                flags: 0,
                is_observer: false,
                is_computer: false,
                dropped: false,
                name: "Alric".to_owned(),
                team_name: "Light".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
            M3PlayerRuntime {
                slot: 1,
                net_id: 2,
                captain: 2,
                team: 1,
                initial_team: 1,
                flags: 0,
                is_observer: false,
                is_computer: false,
                dropped: true,
                name: "Shiver".to_owned(),
                team_name: "Dark".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
            M3PlayerRuntime {
                slot: 2,
                net_id: 0,
                captain: 0,
                team: -1,
                initial_team: -1,
                flags: M3PlayerInfo::OBSERVER_FLAG,
                is_observer: true,
                is_computer: false,
                dropped: false,
                name: "Server".to_owned(),
                team_name: "Server".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
        ];

        let teams = m3_game_player_teams_from_parts(42, &runtime, &[], &lobby);
        assert_eq!(teams.game_id, 42);
        assert_eq!(
            teams.teams,
            vec![
                GamePlayerTeamEntry {
                    player_id: 101,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 202,
                    team_index: 1,
                    unused: 0,
                },
            ]
        );

        let rankings = vec![
            M3TeamScoreSnapshot {
                team: 0,
                rank: 0,
                score: 12,
                flags_held: 1,
                flag_time: 100,
                eliminated: false,
                occupied: true,
                active_players: 1,
                kills: 7,
                casualties: 2,
                damage_dealt: 900,
                damage_taken: 250,
                survivors: 5,
            },
            M3TeamScoreSnapshot {
                team: 1,
                rank: 1,
                score: 4,
                flags_held: 0,
                flag_time: 10,
                eliminated: true,
                occupied: true,
                active_players: 0,
                kills: 2,
                casualties: 7,
                damage_dealt: 250,
                damage_taken: 900,
                survivors: 0,
            },
        ];
        let stats = HashMap::new();
        let score = m3_game_score_from_parts(
            42,
            13,
            0,
            18_000,
            4_500,
            999,
            &rankings,
            &[],
            &stats,
            None,
            &runtime,
            &[],
            &lobby,
            &[],
        );
        assert_eq!(score.game_id, 42);
        assert_eq!(score.game_type, 13);
        assert_eq!(score.ended_code, 0);
        assert_eq!(score.time_limit, 18_000);
        assert_eq!(score.elapsed_time, 4_500);
        assert_eq!(score.host_player_id, 999);
        assert_eq!(score.team_count, 2);
        assert_eq!(score.teams[0].place, 0);
        assert_eq!(score.teams[0].captain_index, 0);
        assert!(!score.is_tied(0));
        assert_eq!(score.teams[0].eliminated, 0);
        assert_eq!(score.teams[1].place, 1);
        assert_eq!(score.teams[1].captain_index, 1);
        assert_eq!(score.teams[1].eliminated, 1);
        assert_eq!(score.player_count, 2);
        assert_eq!(score.players[0].finished, 1);
        assert_eq!(score.players[0].metaserver_id, 101);
        assert_eq!(score.players[0].units_killed, 7);
        assert_eq!(score.players[0].damage_given, 900);
        assert_eq!(score.players[1].metaserver_id, 202);
        assert_eq!(score.players[1].finished, 0);

        let header_players = vec![M3PlayerInfo {
            slot: 0,
            team: 0,
            field_02: 0,
            flags: 0,
            captain: 1,
            net_id: 1,
            name: "Alric".to_owned(),
            team_name: "Light".to_owned(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        }];
        let coop_score = m3_game_score_from_parts(
            43,
            0,
            mandrake_common::game_options::COOPERATIVE,
            0,
            1_200,
            999,
            &[],
            &[],
            &stats,
            Some(true),
            &[],
            &header_players,
            &lobby,
            &[],
        );
        assert_eq!(coop_score.team_count, 1);
        assert_eq!(coop_score.teams[0].place, 0);
        assert_eq!(coop_score.teams[0].eliminated, 0);
        assert_eq!(coop_score.player_count, 1);
        assert_eq!(coop_score.players[0].metaserver_id, 101);

        for outcome in [None, Some(false)] {
            let lost = m3_game_score_from_parts(
                43,
                0,
                mandrake_common::game_options::COOPERATIVE,
                0,
                1_200,
                999,
                &[],
                &[],
                &stats,
                outcome,
                &[],
                &header_players,
                &lobby,
                &[],
            );
            assert_eq!(lost.teams[0].place, 1);
        }

        let dropped_via_slot = m3_game_score_from_parts(
            44,
            0,
            mandrake_common::game_options::COOPERATIVE,
            0,
            1_200,
            999,
            &[],
            &[],
            &stats,
            Some(true),
            &[],
            &header_players,
            &lobby,
            &[0],
        );
        assert_eq!(dropped_via_slot.players[0].finished, 0);
    }

    #[test]
    fn myth2_coop_score_from_sim_treats_non_victory_as_loss() {
        use mandrake_net::game_description::{
            GameDescription, GameParameters, PARAMETERS_SIZE, PluginList, new_game_data,
        };
        use mandrake_sim::players::{Player, Team};
        use mandrake_sim::statistics::{PlayerRanking, TeamRanking};

        let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
        params.options = mandrake_common::game_options::COOPERATIVE;
        let desc = GameDescription {
            parameters: params,
            plugins: PluginList::default(),
            foundation_checksum: 0,
            field_230: 0,
            flags: 0,
            player_count: 1,
            game_name: b"Co-op".to_vec(),
            map_name: b"Willow Creek".to_vec(),
        };
        let mut p0 = PlayerData::new(b"Alric", b"Light", [0; 8]);
        p0.net_id = 0;
        p0.metaserver = 1;
        p0.metaserver_id = 101;
        let ngd = new_game_data(&desc, &[p0], 0).expect("new_game_data");

        let build_sim = |game_options: u32, end_code: i16| {
            let mut sim = Simulation::new(0x1234);
            sim.current_tick = 900;
            sim.engine.game_type = 0;
            sim.engine.game_options = game_options;
            sim.engine.game.end_code = end_code;
            sim.engine.players.players = vec![Player {
                flags: 1,
                field_09: 0,
                team: 0,
                field_0b: 0,
                id: 0,
            }];
            sim.engine.players.teams = vec![Team {
                flags: 0,
                players: 1,
                player: 0,
            }];
            sim.engine.statistics.team_rankings = vec![TeamRanking {
                team: 0,
                rank: 0,
                score: 10,
                ..Default::default()
            }];
            sim.engine.statistics.player_rankings = vec![PlayerRanking {
                player: 0,
                parent: -1,
                kills: 5,
                ..Default::default()
            }];
            sim
        };

        let coop = mandrake_common::game_options::COOPERATIVE;
        let win = game_score_from_sim(901, &build_sim(coop, 1), Some(&ngd), 999);
        assert_eq!(win.team_count, 1);
        assert_eq!(win.teams[0].place, 0);

        for end_code in [0, 2, 3] {
            let loss = game_score_from_sim(901, &build_sim(coop, end_code), Some(&ngd), 999);
            assert_eq!(
                loss.teams[0].place, 1,
                "dedicated co-op end_code {end_code} should place second"
            );
        }

        for end_code in [0, 2, 3] {
            let mp = game_score_from_sim(902, &build_sim(0, end_code), Some(&ngd), 999);
            assert_eq!(
                mp.teams[0].place, 0,
                "dedicated non-co-op end_code {end_code} should keep first place"
            );
        }
    }
}
