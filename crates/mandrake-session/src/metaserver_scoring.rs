use std::collections::BTreeSet;

use mandrake_common::FourCC;
use mandrake_net::metaserver::wire::{
    GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, GameScorePlayer, NO_METASERVER_ID,
    TeamResult,
};
use mandrake_net::player_data::{
    GAMEPLAY_VERSION, M3_PLAYER_VERSION, PLAYER_DATA_SIZE, PlayerData,
};
use mandrake_rec::CommandPacket;
use mandrake_rec::header::MonsterInitializer;
use mandrake_rec::m3::M3PlayerInfo;
use mandrake_rec::writer::{
    BlockSizes, MAX_BLOCK_BYTES, NewGameData, RECORDING_GROUP, RECORDING_VERSION,
    initializer_block, recording_header, tag_header,
};

pub const RECORDING_HEADER_CHUNK_SIZE: usize = 1024;
pub const RECORDING_COMMAND_CHUNK_SIZE: usize = 1024;

const NEW_GAME_TIME_LIMIT_OFFSET: usize = 0x08;
const NEW_GAME_PLAYER_COUNT_OFFSET: usize = 0x22c;
const NEW_GAME_PLAYERS_OFFSET: usize = 0x230;
const MAX_NEW_GAME_PLAYERS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScorePlayerSnapshot {
    pub sim_index: usize,
    pub net_id: i32,
    pub team_index: i16,
    pub is_observer: bool,
    pub dropped: bool,
    pub units_killed: i32,
    pub units_lost: i32,
    pub damage_given: i32,
    pub damage_taken: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScoreTeamRankingSnapshot {
    pub team: i16,
    pub rank: i16,
    pub eliminated: bool,
    /// The captain's `sim_index`.
    pub captain: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameScoreSnapshot {
    pub game_type: i16,
    pub coop_lost: bool,
    pub elapsed_time: i32,
    pub has_statistics: bool,
    pub team_rankings: Vec<ScoreTeamRankingSnapshot>,
    pub players: Vec<ScorePlayerSnapshot>,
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

pub fn resolve_player_metaserver_id(sim_index: usize, net_id: i32, records: &[PlayerData]) -> i32 {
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

/// The id to put in a score packet, which needs to tell an unknown player from user 0.
pub fn score_metaserver_id(sim_index: usize, net_id: i32, records: &[PlayerData]) -> i32 {
    match resolve_player_metaserver_id(sim_index, net_id, records) {
        id if id > 0 => id,
        _ => NO_METASERVER_ID,
    }
}

pub fn build_game_player_teams(
    game_id: u32,
    players: &[ScorePlayerSnapshot],
    game: Option<&NewGameData>,
) -> GamePlayerTeams {
    let records = game.map(player_records_from_new_game).unwrap_or_default();
    let mut teams = Vec::new();
    for pl in players {
        if pl.is_observer {
            continue;
        }
        let meta_id = resolve_player_metaserver_id(pl.sim_index, pl.net_id, &records);
        let player_id = if meta_id > 0 {
            meta_id as u32
        } else if pl.net_id >= 0 {
            pl.net_id as u32
        } else {
            continue;
        };
        teams.push(GamePlayerTeamEntry {
            player_id,
            team_index: pl.team_index,
            unused: 0,
        });
    }
    GamePlayerTeams {
        game_id,
        flags: 0,
        teams,
    }
}

pub fn build_game_score_packet(
    game_id: u32,
    snapshot: &GameScoreSnapshot,
    game: Option<&NewGameData>,
    host_user_id: u32,
) -> GameScorePacket {
    let records = game.map(player_records_from_new_game).unwrap_or_default();
    let time_limit = game
        .and_then(|g| {
            g.0.get(NEW_GAME_TIME_LIMIT_OFFSET..NEW_GAME_TIME_LIMIT_OFFSET + 4)
        })
        .map_or(0, |b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let mut packet = GameScorePacket {
        game_id,
        game_type: snapshot.game_type.max(0) as u16,
        game_version: u32::from(GAMEPLAY_VERSION),
        time_limit,
        elapsed_time: snapshot.elapsed_time,
        host_player_id: if host_user_id > 0 {
            host_user_id as i32
        } else {
            -1
        },
        ..GameScorePacket::default()
    };

    if !snapshot.has_statistics {
        return packet;
    }

    let mut players = Vec::new();
    for pl in &snapshot.players {
        if pl.is_observer {
            continue;
        }
        players.push(GameScorePlayer {
            team_index: pl.team_index,
            finished: u16::from(!pl.dropped),
            time_played: snapshot.elapsed_time,
            units_killed: pl.units_killed,
            units_lost: pl.units_lost,
            damage_given: pl.damage_given,
            damage_taken: pl.damage_taken,
            metaserver_id: score_metaserver_id(pl.sim_index, pl.net_id, &records),
        });
    }
    packet.player_count = players.len() as u16;
    packet.players = players;
    let teams = snapshot
        .team_rankings
        .iter()
        .map(|tr| TeamResult {
            team: tr.team,
            rank: tr.rank,
            eliminated: tr.eliminated,
            captain: tr.captain.and_then(|captain| {
                let pl = snapshot.players.iter().find(|p| p.sim_index == captain)?;
                Some(score_metaserver_id(pl.sim_index, pl.net_id, &records))
            }),
        })
        .collect();
    packet.set_teams(teams);
    if snapshot.coop_lost {
        packet.set_coop_loss();
    }
    packet
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Myth2RawPlayer {
    pub id: i32,
    pub team: i8,
    pub active_team: i8,
    pub observer_flag: u8,
    pub flags: u8,
}

impl Myth2RawPlayer {
    pub const fn resolved_team(self) -> i16 {
        if self.active_team >= 0 {
            self.active_team as i16
        } else {
            self.team as i16
        }
    }

    pub const fn is_observer(self) -> bool {
        self.observer_flag != 0
    }

    pub const fn is_dropped(self) -> bool {
        self.flags & 4 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Myth2RawTeam {
    pub flags: u16,
    pub players: u8,
    pub captain_player: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Myth2RawTeamRanking {
    pub team: i16,
    pub rank: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Myth2RawPlayerRanking {
    pub player: i16,
    pub kills: i32,
    pub losses: i32,
    pub damage_dealt: i32,
    pub damage_taken: i32,
}

#[derive(Debug, Clone, Default)]
pub struct Myth2ScoreInput<'a> {
    pub game_type: i16,
    pub game_options: u32,
    pub end_code: i16,
    pub current_tick: u32,
    pub has_statistics: bool,
    pub statistics_rebuilds: i16,
    pub players: &'a [Myth2RawPlayer],
    pub teams: &'a [Myth2RawTeam],
    pub team_rankings: &'a [Myth2RawTeamRanking],
    pub player_rankings: &'a [Myth2RawPlayerRanking],
}

pub fn build_myth2_game_player_teams(
    game_id: u32,
    players: &[Myth2RawPlayer],
    game: Option<&NewGameData>,
) -> GamePlayerTeams {
    let snapshots: Vec<ScorePlayerSnapshot> = players
        .iter()
        .enumerate()
        .map(|(idx, pl)| ScorePlayerSnapshot {
            sim_index: idx,
            net_id: pl.id,
            team_index: pl.resolved_team(),
            is_observer: pl.is_observer(),
            dropped: pl.is_dropped(),
            ..ScorePlayerSnapshot::default()
        })
        .collect();
    build_game_player_teams(game_id, &snapshots, game)
}

pub fn build_myth2_game_score_packet(
    game_id: u32,
    input: &Myth2ScoreInput<'_>,
    game: Option<&NewGameData>,
    host_user_id: u32,
) -> GameScorePacket {
    let mut snapshot = GameScoreSnapshot {
        game_type: input.game_type,
        coop_lost: input.game_options & mandrake_common::game_options::COOPERATIVE != 0
            && input.end_code != 1,
        elapsed_time: input.current_tick as i32,
        has_statistics: input.has_statistics,
        team_rankings: Vec::new(),
        players: Vec::new(),
    };
    if input.has_statistics {
        let rankings_initialized = !input.team_rankings.is_empty()
            && (input.statistics_rebuilds != 0
                || input.team_rankings.len() <= 1
                || input.team_rankings.iter().any(|tr| tr.team != 0));
        snapshot.team_rankings = if rankings_initialized {
            input
                .team_rankings
                .iter()
                .map(|tr| {
                    let team = usize::try_from(tr.team)
                        .ok()
                        .and_then(|team_idx| input.teams.get(team_idx));
                    ScoreTeamRankingSnapshot {
                        team: tr.team,
                        rank: tr.rank,
                        eliminated: team.is_some_and(|t| t.flags & 1 != 0),
                        captain: team.and_then(|t| usize::try_from(t.captain_player).ok()),
                    }
                })
                .collect()
        } else {
            input
                .teams
                .iter()
                .enumerate()
                .filter(|(_, t)| t.players > 0)
                .map(|(team_idx, t)| ScoreTeamRankingSnapshot {
                    team: team_idx as i16,
                    rank: 0,
                    eliminated: t.flags & 1 != 0,
                    captain: usize::try_from(t.captain_player).ok(),
                })
                .collect()
        };
        snapshot.players = input
            .players
            .iter()
            .enumerate()
            .map(|(idx, pl)| {
                let ranking = input
                    .player_rankings
                    .iter()
                    .find(|r| r.player == idx as i16)
                    .copied()
                    .unwrap_or_default();
                ScorePlayerSnapshot {
                    sim_index: idx,
                    net_id: pl.id,
                    team_index: pl.resolved_team(),
                    is_observer: pl.is_observer(),
                    dropped: pl.is_dropped(),
                    units_killed: ranking.kills,
                    units_lost: ranking.losses,
                    damage_given: ranking.damage_dealt,
                    damage_taken: ranking.damage_taken,
                }
            })
            .collect();
    }
    build_game_score_packet(game_id, &snapshot, game, host_user_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct M3ScorePlayerSnapshot {
    pub slot: usize,
    pub net_id: i32,
    pub team: i16,
    pub is_observer: bool,
    pub is_computer: bool,
    pub dropped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct M3ScoreTeamRankingSnapshot {
    pub team: i16,
    pub rank: i16,
    pub eliminated: bool,
    pub kills: u32,
    pub casualties: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct M3ScoreTeamSnapshot {
    pub team: i16,
    pub occupied: bool,
    pub eliminated: bool,
    pub captain_player: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct M3TeamCombatSnapshot {
    pub team: i16,
    pub kills: u32,
    pub casualties: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Debug, Clone, Default)]
pub struct M3GameScoreInput<'a> {
    pub game_id: u32,
    pub game_type: i16,
    pub game_options: u32,
    pub time_limit: u32,
    pub elapsed_tick: u32,
    pub host_user_id: u32,
    pub team_rankings: &'a [M3ScoreTeamRankingSnapshot],
    pub occupied_teams: &'a [M3ScoreTeamSnapshot],
    pub team_stats: &'a [M3TeamCombatSnapshot],
    pub coop_victory: Option<bool>,
    pub runtime_players: &'a [M3ScorePlayerSnapshot],
    pub header_players: &'a [M3PlayerInfo],
    pub lobby_players: &'a [PlayerData],
    pub dropped_players: &'a [usize],
}

fn resolve_m3_score_players(
    runtime_players: &[M3ScorePlayerSnapshot],
    header_players: &[M3PlayerInfo],
) -> Vec<M3ScorePlayerSnapshot> {
    if !runtime_players.is_empty() {
        runtime_players.to_vec()
    } else {
        header_players
            .iter()
            .map(|p| M3ScorePlayerSnapshot {
                slot: p.slot,
                net_id: p.net_id,
                team: p.team,
                is_observer: p.is_observer(),
                is_computer: p.is_computer(),
                dropped: false,
            })
            .collect()
    }
}

pub fn build_m3_game_player_teams(
    game_id: u32,
    runtime_players: &[M3ScorePlayerSnapshot],
    header_players: &[M3PlayerInfo],
    lobby_players: &[PlayerData],
) -> GamePlayerTeams {
    let players = resolve_m3_score_players(runtime_players, header_players);
    let mut teams = Vec::new();
    for pl in &players {
        if pl.is_observer || pl.is_computer {
            continue;
        }
        let meta_id = resolve_player_metaserver_id(pl.slot, pl.net_id, lobby_players);
        let player_id = if meta_id > 0 {
            meta_id as u32
        } else if pl.net_id >= 0 {
            pl.net_id as u32
        } else {
            continue;
        };
        teams.push(GamePlayerTeamEntry {
            player_id,
            team_index: pl.team,
            unused: 0,
        });
    }
    GamePlayerTeams {
        game_id,
        flags: 0,
        teams,
    }
}

pub fn build_m3_game_score_packet(input: &M3GameScoreInput<'_>) -> GameScorePacket {
    let coop = input.game_options & mandrake_common::game_options::COOPERATIVE != 0;
    let mut packet = GameScorePacket {
        game_id: input.game_id,
        game_type: input.game_type.max(0) as u16,
        game_version: u32::from(M3_PLAYER_VERSION),
        time_limit: input.time_limit as i32,
        elapsed_time: input.elapsed_tick as i32,
        host_player_id: if input.host_user_id > 0 {
            input.host_user_id as i32
        } else {
            -1
        },
        ..GameScorePacket::default()
    };

    let players = resolve_m3_score_players(input.runtime_players, input.header_players);

    let teams: Vec<(i16, i16, bool)> = if !input.team_rankings.is_empty() {
        input
            .team_rankings
            .iter()
            .map(|tr| (tr.team, tr.rank, tr.eliminated))
            .collect()
    } else if coop {
        let lost = !input.coop_victory.unwrap_or(false);
        let playing: BTreeSet<i16> = players
            .iter()
            .filter(|pl| !pl.is_observer && !pl.is_computer)
            .map(|pl| pl.team)
            .collect();
        playing.into_iter().map(|team| (team, 0, lost)).collect()
    } else {
        input
            .occupied_teams
            .iter()
            .filter(|t| t.occupied)
            .map(|t| (t.team, 0, t.eliminated))
            .collect()
    };

    let dropped_set: BTreeSet<usize> = input.dropped_players.iter().copied().collect();
    let mut score_players = Vec::new();
    for pl in &players {
        if pl.is_observer || pl.is_computer {
            continue;
        }
        let stats = input
            .team_rankings
            .iter()
            .find(|tr| tr.team == pl.team)
            .map(|tr| (tr.kills, tr.casualties, tr.damage_dealt, tr.damage_taken))
            .or_else(|| {
                input
                    .team_stats
                    .iter()
                    .find(|st| st.team == pl.team)
                    .map(|st| (st.kills, st.casualties, st.damage_dealt, st.damage_taken))
            })
            .unwrap_or((0, 0, 0, 0));
        score_players.push(GameScorePlayer {
            team_index: pl.team,
            finished: u16::from(!(pl.dropped || dropped_set.contains(&pl.slot))),
            time_played: input.elapsed_tick as i32,
            units_killed: stats.0.min(i32::MAX as u32) as i32,
            units_lost: stats.1.min(i32::MAX as u32) as i32,
            damage_given: stats.2.min(i32::MAX as u32) as i32,
            damage_taken: stats.3.min(i32::MAX as u32) as i32,
            metaserver_id: score_metaserver_id(pl.slot, pl.net_id, input.lobby_players),
        });
    }
    packet.player_count = score_players.len() as u16;
    packet.players = score_players;
    let captain_of = |team: i16| {
        let slot = input
            .occupied_teams
            .iter()
            .find(|t| t.team == team)?
            .captain_player;
        let pl = players.iter().find(|p| i16::try_from(p.slot) == Ok(slot))?;
        Some(score_metaserver_id(pl.slot, pl.net_id, input.lobby_players))
    };
    let results = teams
        .into_iter()
        .map(|(team, rank, eliminated)| TeamResult {
            team,
            rank,
            eliminated,
            captain: captain_of(team),
        })
        .collect();
    packet.set_teams(results);
    if coop && input.coop_victory != Some(true) {
        packet.set_coop_loss();
    }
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

#[cfg(test)]
mod tests {
    use mandrake_net::metaserver::wire::game_ended;

    use super::*;

    fn new_game_with_players(time_limit: i32, players: &[PlayerData]) -> NewGameData {
        let mut raw = vec![0u8; NEW_GAME_PLAYERS_OFFSET + players.len() * PLAYER_DATA_SIZE];
        raw[NEW_GAME_TIME_LIMIT_OFFSET..NEW_GAME_TIME_LIMIT_OFFSET + 4]
            .copy_from_slice(&time_limit.to_be_bytes());
        raw[NEW_GAME_PLAYER_COUNT_OFFSET..NEW_GAME_PLAYER_COUNT_OFFSET + 2]
            .copy_from_slice(&(players.len() as u16).to_be_bytes());
        for (i, pd) in players.iter().enumerate() {
            let start = NEW_GAME_PLAYERS_OFFSET + i * PLAYER_DATA_SIZE;
            raw[start..start + PLAYER_DATA_SIZE].copy_from_slice(&pd.to_bytes());
        }
        NewGameData(raw)
    }

    #[test]
    fn resolves_metaserver_ids_and_builds_teams_and_score_packets() {
        let mut p0 = PlayerData::new(b"Alice", b"Red", [0; 8]);
        p0.net_id = 1;
        p0.metaserver = 1;
        p0.metaserver_id = 1001;

        let mut p1 = PlayerData::new(b"Player2", b"Blue", [0; 8]);
        p1.net_id = 2;
        p1.metaserver = 0;
        p1.metaserver_id = 9999;

        let mut p2 = PlayerData::new(b"Carol", b"Blue", [0; 8]);
        p2.net_id = 3;
        p2.metaserver = 1;
        p2.metaserver_id = 3003;

        let game = new_game_with_players(18_000, &[p0, p1, p2]);
        let records = player_records_from_new_game(&game);
        assert_eq!(records.len(), 3);
        assert_eq!(resolve_player_metaserver_id(0, 1, &records), 1001);
        assert_eq!(resolve_player_metaserver_id(1, 2, &records), 0);
        assert_eq!(resolve_player_metaserver_id(0, 3, &records), 3003);

        let players = vec![
            ScorePlayerSnapshot {
                sim_index: 0,
                net_id: 1,
                team_index: 0,
                is_observer: false,
                dropped: false,
                units_killed: 5,
                units_lost: 2,
                damage_given: 450,
                damage_taken: 120,
            },
            ScorePlayerSnapshot {
                sim_index: 1,
                net_id: 2,
                team_index: 1,
                is_observer: false,
                dropped: true,
                units_killed: 1,
                units_lost: 4,
                damage_given: 80,
                damage_taken: 300,
            },
            ScorePlayerSnapshot {
                sim_index: 2,
                net_id: 3,
                team_index: 1,
                is_observer: true,
                dropped: false,
                units_killed: 0,
                units_lost: 0,
                damage_given: 0,
                damage_taken: 0,
            },
        ];

        let teams = build_game_player_teams(77, &players, Some(&game));
        assert_eq!(teams.game_id, 77);
        assert_eq!(
            teams.teams,
            vec![
                GamePlayerTeamEntry {
                    player_id: 1001,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 2,
                    team_index: 1,
                    unused: 0,
                },
            ]
        );

        let snapshot = GameScoreSnapshot {
            game_type: 2,
            coop_lost: false,
            elapsed_time: 1234,
            has_statistics: true,
            team_rankings: vec![
                ScoreTeamRankingSnapshot {
                    team: 0,
                    rank: 1,
                    eliminated: false,
                    captain: Some(0),
                },
                ScoreTeamRankingSnapshot {
                    team: 1,
                    rank: 1,
                    eliminated: true,
                    captain: Some(1),
                },
            ],
            players,
        };

        let score = build_game_score_packet(77, &snapshot, Some(&game), 555);
        assert_eq!(score.game_id, 77);
        assert_eq!(score.game_type, 2);
        assert_eq!(score.ended_code, game_ended::NORMALLY);
        assert_eq!(score.time_limit, 18_000);
        assert_eq!(score.elapsed_time, 1234);
        assert_eq!(score.host_player_id, 555);
        assert_eq!(score.team_count, 2);
        assert_eq!(score.teams[0].place, 0);
        assert_eq!(score.teams[0].captain_index, 0);
        assert!(score.is_tied(0));
        assert_eq!(score.teams[0].eliminated, 0);
        assert_eq!(score.teams[1].place, 0);
        assert_eq!(score.teams[1].captain_index, 1);
        assert_eq!(score.teams[1].eliminated, 1);
        assert_eq!(score.player_count, 2);
        assert_eq!(score.players[0].finished, 1);
        assert_eq!(score.players[0].metaserver_id, 1001);
        assert_eq!(score.players[0].units_killed, 5);
        assert_eq!(score.players[1].metaserver_id, NO_METASERVER_ID);
        assert_eq!(score.players[1].finished, 0);
    }

    #[test]
    fn recording_stream_chunks_header_commands_and_end() {
        let game = NewGameData::solo(&mandrake_rec::writer::SoloNewGame {
            mesh: FourCC(*b"02wi"),
            difficulty: 2,
            seed: 0x1234_5678,
            options: 0,
            plugins: Vec::new(),
        });
        let mut stream = MetaserverRecordingStream::new();
        assert!(stream.build_header_chunks(&game, &[], b"Test").is_empty());

        stream.set_active(true);
        let hdr = stream.build_header_chunks(&game, &[], b"Session Film");
        assert!(!hdr.is_empty());
        assert!(stream.header_sent());
        assert!(hdr.iter().all(|c| c.len() <= RECORDING_HEADER_CHUNK_SIZE));

        let cmd = CommandPacket::parse(1, 0, 1, &[1, 2, 3, 4]);
        let _mid = stream.drain_command_chunks(std::slice::from_ref(&cmd));
        let (final_chunks, final_tick) = stream.finish(&[cmd], 456);
        assert!(!final_chunks.is_empty());
        assert_eq!(final_tick, Some(456));
        assert!(!stream.is_active());
    }

    #[test]
    fn myth2_score_falls_back_to_active_teams_at_rank_zero_before_first_rebuild() {
        let mut p0 = PlayerData::new(b"Alric", b"Light", [0; 8]);
        p0.net_id = 0;
        p0.metaserver = 1;
        p0.metaserver_id = 101;
        let mut p1 = PlayerData::new(b"Balor", b"Dark", [0; 8]);
        p1.net_id = 1;
        p1.metaserver = 1;
        p1.metaserver_id = 202;
        let game = new_game_with_players(9_000, &[p0, p1]);

        let players = [
            Myth2RawPlayer {
                id: 0,
                team: 0,
                active_team: 0,
                observer_flag: 0,
                flags: 1,
            },
            Myth2RawPlayer {
                id: 1,
                team: 1,
                active_team: 1,
                observer_flag: 0,
                flags: 1,
            },
        ];
        let teams = [
            Myth2RawTeam {
                flags: 0,
                players: 1,
                captain_player: 0,
            },
            Myth2RawTeam {
                flags: 0,
                players: 1,
                captain_player: 1,
            },
        ];
        let uninitialized_rankings = [Myth2RawTeamRanking::default(); 2];
        let input = Myth2ScoreInput {
            game_type: 2,
            game_options: 0,
            end_code: 0,
            current_tick: 0,
            has_statistics: true,
            statistics_rebuilds: 0,
            players: &players,
            teams: &teams,
            team_rankings: &uninitialized_rankings,
            player_rankings: &[],
        };

        let score = build_myth2_game_score_packet(500, &input, Some(&game), 101);
        assert_eq!(score.team_count, 2);
        assert_eq!(score.teams[0].place, 0);
        assert_eq!(score.teams[1].place, 0);
        assert!(score.is_tied(0));
        assert_eq!(score.teams[0].captain_index, 0);
        assert_eq!(score.teams[1].captain_index, 1);
        assert_eq!(score.player_count, 2);
        assert_eq!(score.players[0].metaserver_id, 101);
        assert_eq!(score.players[1].metaserver_id, 202);
    }

    #[test]
    fn m3_builders_respect_dropped_players_and_coop_outcomes() {
        let mut p0 = PlayerData::new(b"Connacht", b"Light", [0; 8]);
        p0.net_id = 1;
        p0.metaserver = 1;
        p0.metaserver_id = 101;
        let mut p1 = PlayerData::new(b"Damas", b"Wolf", [0; 8]);
        p1.net_id = 2;
        p1.metaserver = 1;
        p1.metaserver_id = 202;
        let lobby = [p0, p1];

        let runtime = [
            M3ScorePlayerSnapshot {
                slot: 0,
                net_id: 1,
                team: 0,
                is_observer: false,
                is_computer: false,
                dropped: false,
            },
            M3ScorePlayerSnapshot {
                slot: 1,
                net_id: 2,
                team: 1,
                is_observer: false,
                is_computer: false,
                dropped: false,
            },
            M3ScorePlayerSnapshot {
                slot: 2,
                net_id: 3,
                team: 0,
                is_observer: true,
                is_computer: false,
                dropped: false,
            },
        ];
        let teams_pkt = build_m3_game_player_teams(88, &runtime, &[], &lobby);
        assert_eq!(teams_pkt.teams.len(), 2);
        assert_eq!(teams_pkt.teams[0].player_id, 101);
        assert_eq!(teams_pkt.teams[1].player_id, 202);

        let occupied = [
            M3ScoreTeamSnapshot {
                team: 0,
                occupied: true,
                eliminated: false,
                captain_player: 0,
            },
            M3ScoreTeamSnapshot {
                team: 1,
                occupied: true,
                eliminated: false,
                captain_player: 1,
            },
        ];
        let stats = [
            M3TeamCombatSnapshot {
                team: 0,
                kills: 4,
                casualties: 1,
                damage_dealt: 300,
                damage_taken: 80,
            },
            M3TeamCombatSnapshot {
                team: 1,
                kills: 1,
                casualties: 4,
                damage_dealt: 80,
                damage_taken: 300,
            },
        ];
        let score = build_m3_game_score_packet(&M3GameScoreInput {
            game_id: 88,
            game_type: 0,
            game_options: 0,
            time_limit: 9_000,
            elapsed_tick: 600,
            host_user_id: 101,
            team_rankings: &[],
            occupied_teams: &occupied,
            team_stats: &stats,
            coop_victory: None,
            runtime_players: &runtime,
            header_players: &[],
            lobby_players: &lobby,
            dropped_players: &[1],
        });
        assert_eq!(score.team_count, 2);
        assert!(score.is_tied(0));
        assert_eq!(score.player_count, 2);
        assert_eq!(score.players[0].finished, 1);
        assert_eq!(score.players[0].units_killed, 4);
        assert_eq!(score.players[1].finished, 0);
        assert_eq!(score.players[1].units_lost, 4);
    }
}
