use mandrake_common::FourCC;
use mandrake_rec::header::PluginInfo;
use mandrake_rec::m3::{M3NetworkGameParams, M3NetworkPlayer, M3PlayerInfo, M3RecordingHeader};

use crate::game_description::{
    GameDescription, GameParameters, MAX_PLAYERS, NewGameError, PluginList,
};
use crate::game_kind::M3_GAMEPLAY_VERSION;
use crate::lobby::FLAG_NO_TEAM_CHANGE;
use crate::player_data::{PlayerData, until_nul};
use crate::topology::HOST_NET_ID;

pub const M3_HOST_OBSERVER: u32 = 0x10000;

const NOBODY: u8 = 0xff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataMismatch {
    pub host: u32,
    pub ours: u32,
}

pub fn description(
    parameters: &GameParameters,
    foundation_checksum: u32,
    plugins: PluginList,
    game_name: &[u8],
    map_name: &[u8],
    password: bool,
) -> GameDescription {
    let mut parameters = parameters.clone();
    parameters.flags = 0;
    parameters.build = 0;
    parameters.version = M3_GAMEPLAY_VERSION;
    parameters.field_28 = 0;
    parameters.plugin_count = plugins.0.len() as u16;
    GameDescription {
        parameters,
        plugins,
        foundation_checksum,
        field_230: 0,
        flags: if password {
            crate::game_description::FLAG_PASSWORD
        } else {
            0
        },
        player_count: 1,
        game_name: game_name.to_vec(),
        map_name: map_name.to_vec(),
    }
}

pub fn check_data(
    description: &GameDescription,
    expected_foundation_checksum: u32,
) -> Result<(), DataMismatch> {
    if description.foundation_checksum != expected_foundation_checksum {
        return Err(DataMismatch {
            host: description.foundation_checksum,
            ours: expected_foundation_checksum,
        });
    }
    Ok(())
}

pub fn new_game(
    description: &GameDescription,
    players: &[PlayerData],
    local_net_id: i32,
) -> Result<M3RecordingHeader, NewGameError> {
    if players.is_empty() || players.len() > MAX_PLAYERS {
        return Err(NewGameError::PlayerCount(players.len()));
    }
    let p = &description.parameters;
    let host_observer = p.options & M3_HOST_OBSERVER != 0;
    let first_observer = players
        .iter()
        .find(|pl| {
            pl.flags & FLAG_NO_TEAM_CHANGE != 0
                || (host_observer && pl.net_id == i32::from(HOST_NET_ID))
        })
        .map(|pl| pl.net_id);

    let net_players: Vec<M3NetworkPlayer> = players
        .iter()
        .map(|pl| {
            let mut flags = pl.flags;
            if (host_observer && pl.net_id == i32::from(HOST_NET_ID))
                || first_observer.is_some_and(|obs| pl.team == obs)
            {
                flags |= M3PlayerInfo::OBSERVER_FLAG;
            }
            let c = pl.appearance.colors;
            M3NetworkPlayer {
                net_id: pl.net_id,
                captain: pl.team,
                flags,
                rank: pl.appearance.rank,
                name: mandrake_rec::mac_roman::decode(until_nul(&pl.appearance.name)),
                team_name: mandrake_rec::mac_roman::decode(until_nul(&pl.appearance.team_name)),
                primary_color: [c[0], c[1], c[2]],
                secondary_color: [c[4], c[5], c[6]],
            }
        })
        .collect();

    let active_plugins: Vec<PluginInfo> = description
        .plugins
        .0
        .iter()
        .map(|plug| PluginInfo {
            name: mandrake_rec::mac_roman::decode(until_nul(&plug.name)),
            url: mandrake_rec::mac_roman::decode(until_nul(&plug.url)),
            checksum: plug.checksum,
        })
        .collect();

    let params = M3NetworkGameParams {
        name: mandrake_rec::mac_roman::decode(&description.game_name),
        mesh_tag_id: FourCC(p.mesh),
        game_type: p.game_type,
        game_options_flags: p.options,
        time_limit: p.time_limit as u32,
        difficulty: p.difficulty,
        max_players: p.max_players,
        team_size: p.field_16,
        initial_seed: p.seed,
        planning_time: p.planning_time as u32,
        active_plugins,
    };

    Ok(M3RecordingHeader::new_network(
        &params,
        &net_players,
        local_net_id,
    ))
}

pub fn player_order(description: &GameDescription, players: &[PlayerData]) -> Vec<i32> {
    new_game(description, players, -1)
        .map(|header| header.players.iter().map(|p| p.net_id).collect())
        .unwrap_or_default()
}

pub fn player_index(order: &[i32], byte: u8) -> u8 {
    if byte == NOBODY {
        return byte;
    }
    let id = i32::from(byte as i8);
    order
        .iter()
        .position(|&n| n == id)
        .map_or(byte, |i| i as u8)
}
