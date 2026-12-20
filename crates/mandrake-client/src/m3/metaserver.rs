use std::collections::HashMap;

use mandrake_m3_sim::scoring::{M3PlayerRuntime, M3TeamRuntime, M3TeamScoreSnapshot};
use mandrake_m3_sim::{M3GameOutcomeKind, M3Sim, TeamCombatStats};
use mandrake_net::metaserver::wire::{DEFAULT_LOGIN_PORT, GamePlayerTeams, GameScorePacket};
use mandrake_net::player_data::PlayerData;
use mandrake_rec::m3::{M3PlayerInfo, M3RecordingHeader};
use mandrake_session::Text;
use mandrake_session::metaserver::{DEFAULT_METASERVER_HOST, MetaserverConfig, MetaserverSettings};
use mandrake_session::metaserver_scoring::{
    M3GameScoreInput, M3ScorePlayerSnapshot, M3ScoreTeamRankingSnapshot, M3ScoreTeamSnapshot,
    M3TeamCombatSnapshot, build_m3_game_player_teams, build_m3_game_score_packet,
};
use mandrake_session::net::NetSettings;
use mandrake_tag::TagArchive;

use crate::metaserver::{INMS, extract_inms_room_names};

pub fn read_m3_inms_strings(archive: &TagArchive) -> Vec<Vec<u8>> {
    mandrake_session::m3::m3_string_lines(archive, INMS)
}

pub fn discover_m3_metaserver_config(
    archive: &TagArchive,
    mut settings: MetaserverSettings,
    cli_host_override: Option<&str>,
) -> MetaserverConfig {
    if let Some(cli_host) = cli_host_override.map(str::trim).filter(|s| !s.is_empty()) {
        settings.host_override = Some(cli_host.to_owned());
    }
    let lines = read_m3_inms_strings(archive);
    let (default_host, default_port) = (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT);
    let room_names = extract_inms_room_names(&lines);
    MetaserverConfig {
        settings,
        installed_plugins: Vec::new(),
        active_plugin: None,
        default_host,
        default_port,
        room_names,
    }
}

pub fn default_m3_game_name(net: &NetSettings) -> Text {
    crate::metaserver::default_metaserver_game_name(net)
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

pub fn m3_game_player_teams_from_sim(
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

pub fn m3_game_score_from_sim(
    game_id: u32,
    host_user_id: u32,
    sim: &M3Sim,
    header: &M3RecordingHeader,
    lobby_players: &[PlayerData],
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

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;
    use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
    use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};

    fn synthetic_m3_inms_archive(host_line: &str, rooms: &[&str]) -> TagArchive {
        let mut lines: Vec<String> = (0..39).map(|i| format!("line-{i}")).collect();
        lines[11] = host_line.to_owned();
        for room in rooms {
            lines.push((*room).to_owned());
        }
        let mut raw = Vec::new();
        for line in lines {
            raw.extend_from_slice(line.as_bytes());
            raw.push(b'\r');
        }
        raw.push(0);

        let mono_header = SBMonoHeader {
            r#type: 3,
            version: 0,
            name: encode_c_string("small"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tag = MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("inms"),
                tag_type: FourCC::new(*b"stli"),
                tag_id: INMS,
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: raw,
        };
        let bytes = write_monolith(&mono_header, &[], &[tag]).unwrap();
        TagArchive::from_bytes(bytes).unwrap()
    }

    #[test]
    fn discover_m3_metaserver_config_reads_inms_and_applies_overrides() {
        let archive = synthetic_m3_inms_archive("balor.playmyth.net", &["Ash", "Bagrada"]);
        let base = discover_m3_metaserver_config(&archive, MetaserverSettings::default(), None);
        assert_eq!(base.default_host, DEFAULT_METASERVER_HOST);
        assert_eq!(base.default_port, DEFAULT_LOGIN_PORT);
        assert_eq!(base.room_names.get(&0), Some(&Text(b"Ash".to_vec())));
        assert_eq!(base.room_names.get(&1), Some(&Text(b"Bagrada".to_vec())));
        assert_eq!(
            base.active_endpoint(),
            (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT)
        );

        let saved = MetaserverSettings {
            host_override: Some("saved.m3.test:6330".to_owned()),
            ..MetaserverSettings::default()
        };
        let from_saved = discover_m3_metaserver_config(&archive, saved.clone(), None);
        assert_eq!(
            from_saved.active_endpoint(),
            ("saved.m3.test".to_owned(), 6330)
        );

        let from_cli = discover_m3_metaserver_config(&archive, saved, Some("127.0.0.1:6400"));
        assert_eq!(from_cli.active_endpoint(), ("127.0.0.1".to_owned(), 6400));
    }

    #[test]
    fn m3_game_player_teams_and_score_builders_cover_competitive_and_coop() {
        let mut p0 = PlayerData::new(b"Connacht", b"West", [0; 8]);
        p0.net_id = 0;
        p0.metaserver = 1;
        p0.metaserver_id = 101;
        let mut p1 = PlayerData::new(b"Moagim", b"Dark", [0; 8]);
        p1.net_id = 1;
        p1.metaserver = 1;
        p1.metaserver_id = 202;
        let mut obs = PlayerData::new(b"Watcher", b"Obs", [0; 8]);
        obs.net_id = 2;
        obs.metaserver = 1;
        obs.metaserver_id = 303;
        let lobby = vec![p0, p1, obs];

        let runtime = vec![
            M3PlayerRuntime {
                slot: 0,
                net_id: 0,
                captain: 0,
                team: 0,
                initial_team: 0,
                flags: 0,
                is_observer: false,
                is_computer: false,
                dropped: false,
                name: "Connacht".to_owned(),
                team_name: "West".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
            M3PlayerRuntime {
                slot: 1,
                net_id: 1,
                captain: 1,
                team: 1,
                initial_team: 1,
                flags: 0,
                is_observer: false,
                is_computer: false,
                dropped: false,
                name: "Moagim".to_owned(),
                team_name: "Dark".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
            M3PlayerRuntime {
                slot: 2,
                net_id: 2,
                captain: 2,
                team: -1,
                initial_team: -1,
                flags: M3PlayerInfo::OBSERVER_FLAG,
                is_observer: true,
                is_computer: false,
                dropped: false,
                name: "Watcher".to_owned(),
                team_name: "Obs".to_owned(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
        ];

        let teams = m3_game_player_teams_from_parts(77, &runtime, &[], &lobby);
        assert_eq!(teams.game_id, 77);
        assert_eq!(teams.teams.len(), 2);
        assert_eq!(teams.teams[0].player_id, 101);
        assert_eq!(teams.teams[0].team_index, 0);
        assert_eq!(teams.teams[1].player_id, 202);
        assert_eq!(teams.teams[1].team_index, 1);

        let rankings = vec![
            M3TeamScoreSnapshot {
                team: 0,
                rank: 1,
                score: 500,
                flags_held: 0,
                flag_time: 0,
                eliminated: false,
                occupied: true,
                active_players: 1,
                kills: 12,
                casualties: 3,
                damage_dealt: 900,
                damage_taken: 250,
                survivors: 5,
            },
            M3TeamScoreSnapshot {
                team: 1,
                rank: 2,
                score: 120,
                flags_held: 0,
                flag_time: 0,
                eliminated: true,
                occupied: true,
                active_players: 0,
                kills: 3,
                casualties: 12,
                damage_dealt: 250,
                damage_taken: 900,
                survivors: 0,
            },
        ];

        let score = m3_game_score_from_parts(
            77,
            0,
            0,
            18_000,
            4500,
            101,
            &rankings,
            &[],
            &HashMap::new(),
            None,
            &runtime,
            &[],
            &lobby,
            &[1],
        );
        assert_eq!(score.game_id, 77);
        assert_eq!(score.host_player_id, 101);
        assert_eq!(score.team_count, 2);
        assert_eq!(score.teams[0].place, 0);
        assert_eq!(score.teams[0].captain_index, 0);
        assert!(!score.is_tied(0));
        assert_eq!(score.teams[0].eliminated, 0);
        assert_eq!(score.teams[1].place, 1);
        assert_eq!(score.teams[1].captain_index, 1);
        assert_eq!(score.teams[1].eliminated, 1);
        assert_eq!(score.player_count, 2);
        assert_eq!(score.players[0].metaserver_id, 101);
        assert_eq!(score.players[0].finished, 1);
        assert_eq!(score.players[0].units_killed, 12);
        assert_eq!(score.players[1].metaserver_id, 202);
        assert_eq!(score.players[1].finished, 0);
        assert_eq!(score.players[1].units_lost, 12);

        let coop = m3_game_score_from_parts(
            88,
            0,
            mandrake_common::game_options::COOPERATIVE,
            0,
            1200,
            101,
            &[],
            &[],
            &HashMap::new(),
            Some(true),
            &runtime[..1],
            &[],
            &lobby,
            &[],
        );
        assert_eq!(coop.team_count, 1);
        assert_eq!(coop.teams[0].place, 0);
        assert_eq!(coop.teams[0].eliminated, 0);
    }
}
