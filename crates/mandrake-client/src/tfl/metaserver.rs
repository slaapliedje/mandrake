use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_net::metaserver::wire::{
    DEFAULT_LOGIN_PORT, GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, GameScorePlayer,
    NO_METASERVER_ID, TeamResult,
};
use mandrake_net::player_data::TFL_PLAYER_VERSION;
use mandrake_rec::tfl::{TflFilmPlayer, TflNewGame};
use mandrake_session::metaserver::{
    DEFAULT_METASERVER_HOST, MetaserverConfig, MetaserverPlugin, MetaserverSettings,
};
use mandrake_tag::header::SBMonoHeader;
use mandrake_tag::tag_files::{metaserver_plugins, plugin_name};
use mandrake_tag::tagset::TYPE_COMPONENT;
use mandrake_tag::{TagArchive, TagLookup};
use mandrake_tfl_sim::TflSim;
use mandrake_tfl_sim::statistics::Statistics;

use crate::metaserver::{INMS, extract_inms_room_names, parse_inms_host, resolve_startup_plugin};

const INRG: FourCC = FourCC(*b"inrg");

pub fn read_tfl_inms_strings(archive: &TagArchive) -> Vec<Vec<u8>> {
    mandrake_session::tfl::tfl_tag(archive, b"stli", INMS)
        .map(|(_, data)| crate::unit_info::string_list(&data))
        .unwrap_or_default()
}

fn find_tfl_metaserver_plugin_path(game_dir: &Path, name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let vfs = mandrake_common::game_vfs();
    let plugins_dir = game_dir.join("plugins");
    let mut entries: Vec<PathBuf> = vfs
        .list_dir(&plugins_dir.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| vfs.is_file(&p.to_string_lossy()))
        .collect();
    entries.sort();
    let is_component = |path: &Path| -> bool {
        let Ok(mut file) = vfs.open_reader(&path.to_string_lossy()) else {
            return false;
        };
        let Ok(h) = SBMonoHeader::read(&mut file) else {
            return false;
        };
        (h.signature == SBMonoHeader::SIG_DNG2 || h.signature == SBMonoHeader::SIG_MTH2)
            && h.r#type == TYPE_COMPONENT
            && u32::from_be_bytes(h.checksum) != u32::MAX
    };
    if let Some(exact) = entries
        .iter()
        .find(|p| plugin_name(p).as_deref() == Some(trimmed) && is_component(p))
    {
        return Some(exact.clone());
    }
    entries.into_iter().find(|p| {
        plugin_name(p).is_some_and(|n| n.eq_ignore_ascii_case(trimmed)) && is_component(p)
    })
}

fn read_tfl_plugin_inms_strings(game_dir: &Path, metaserver_plugin: &str) -> Vec<Vec<u8>> {
    let Some(path) = find_tfl_metaserver_plugin_path(game_dir, metaserver_plugin) else {
        return Vec::new();
    };
    let lookup = TagLookup::open_paths(&[path]);
    lookup
        .get(FourCC(*b"stli"), INMS)
        .map(|raw| crate::unit_info::string_list(&raw))
        .unwrap_or_default()
}

pub fn discover_tfl_installed_plugins(game_dir: &Path) -> Vec<MetaserverPlugin> {
    metaserver_plugins(game_dir)
        .into_iter()
        .map(|name| {
            let lines = read_tfl_plugin_inms_strings(game_dir, &name);
            let (host, port) =
                parse_inms_host(&lines).unwrap_or_else(|| (String::new(), DEFAULT_LOGIN_PORT));
            MetaserverPlugin { name, host, port }
        })
        .collect()
}

pub fn read_tfl_metaserver_room_art(
    game_dir: &Path,
    metaserver_plugin: Option<&str>,
) -> Option<Vec<u8>> {
    let name = metaserver_plugin.map(str::trim).filter(|s| !s.is_empty())?;
    let path = find_tfl_metaserver_plugin_path(game_dir, name)?;
    let lookup = TagLookup::open_paths(&[path]);
    lookup.get(FourCC(*b".256"), INRG)
}

pub fn discover_tfl_metaserver_config_in_dir(
    game_dir: &Path,
    archive: &TagArchive,
    mut settings: MetaserverSettings,
    cli_plugin: Option<&str>,
    cli_host_override: Option<&str>,
) -> MetaserverConfig {
    if let Some(cli_host) = cli_host_override.map(str::trim).filter(|s| !s.is_empty()) {
        settings.host_override = Some(cli_host.to_owned());
    }
    let installed_plugins = discover_tfl_installed_plugins(game_dir);
    let active_plugin = resolve_startup_plugin(game_dir, cli_plugin, &settings);
    let plugin_room_names = active_plugin
        .as_deref()
        .map(|name| extract_inms_room_names(&read_tfl_plugin_inms_strings(game_dir, name)))
        .unwrap_or_default();
    let room_names = if !plugin_room_names.is_empty() {
        plugin_room_names
    } else {
        extract_inms_room_names(&read_tfl_inms_strings(archive))
    };
    let (default_host, default_port) = (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT);
    MetaserverConfig {
        settings,
        installed_plugins,
        active_plugin,
        default_host,
        default_port,
        room_names,
    }
}

pub fn discover_tfl_metaserver_config(
    archive: &TagArchive,
    mut settings: MetaserverSettings,
    cli_host_override: Option<&str>,
) -> MetaserverConfig {
    if let Some(cli_host) = cli_host_override.map(str::trim).filter(|s| !s.is_empty()) {
        settings.host_override = Some(cli_host.to_owned());
    }
    let lines = read_tfl_inms_strings(archive);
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

pub fn tfl_game_player_teams_from_parts(
    game_id: u32,
    players: &[TflFilmPlayer],
    player_teams: &[i16],
) -> GamePlayerTeams {
    let mut teams = Vec::new();
    for (idx, pl) in players.iter().enumerate() {
        if pl.field_02 != 0 {
            continue;
        }
        let meta_id = pl.metaserver_id as i32;
        let player_id = if meta_id > 0 {
            meta_id as u32
        } else if pl.net_id >= 0 {
            pl.net_id as u32
        } else {
            continue;
        };
        let team_index = player_teams
            .get(idx)
            .copied()
            .filter(|&t| t >= 0)
            .unwrap_or(pl.team);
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

pub fn tfl_game_player_teams_from_sim(
    game_id: u32,
    sim: &TflSim,
    new_game: Option<&TflNewGame>,
) -> GamePlayerTeams {
    let players = new_game.map_or(sim.data.film.header.players.as_slice(), |g| {
        g.players.as_slice()
    });
    let sim_teams = sim
        .statistics_teams()
        .map(|t| t.player_teams)
        .unwrap_or_default();
    tfl_game_player_teams_from_parts(game_id, players, &sim_teams)
}

#[allow(clippy::too_many_arguments)]
pub fn tfl_game_score_from_parts(
    game_id: u32,
    game_type: i16,
    game_options: u32,
    end_reason: i16,
    time_limit: u32,
    elapsed_tick: u32,
    host_user_id: u32,
    stats: &Statistics,
    players: &[TflFilmPlayer],
    player_teams: &[i16],
    dropped_players: &[usize],
) -> GameScorePacket {
    let mut packet = GameScorePacket {
        game_id,
        game_type: game_type.max(0) as u16,
        game_version: u32::from(TFL_PLAYER_VERSION),
        time_limit: time_limit as i32,
        elapsed_time: elapsed_tick as i32,
        host_player_id: if host_user_id > 0 {
            host_user_id as i32
        } else {
            -1
        },
        ..GameScorePacket::default()
    };

    let team_of = |idx: usize, pl: &TflFilmPlayer| {
        player_teams
            .get(idx)
            .copied()
            .filter(|&t| t >= 0)
            .unwrap_or(pl.team)
    };
    let score_id = |pl: &TflFilmPlayer| match pl.metaserver_id as i32 {
        id if id > 0 => id,
        _ => NO_METASERVER_ID,
    };
    let dropped_set: BTreeSet<usize> = dropped_players.iter().copied().collect();
    let mut score_players = Vec::new();
    for (idx, pl) in players.iter().enumerate() {
        if pl.field_02 != 0 {
            continue;
        }
        let ranking = stats
            .players
            .iter()
            .find(|r| r.player == idx as i16)
            .copied()
            .unwrap_or_default();
        let damage_taken = if idx < 16 {
            stats
                .totals
                .rows
                .iter()
                .map(|row| row[idx])
                .fold(0i32, i32::wrapping_add)
        } else {
            0
        };
        score_players.push(GameScorePlayer {
            team_index: team_of(idx, pl),
            finished: u16::from(!dropped_set.contains(&idx) && pl.flags & 4 == 0),
            time_played: elapsed_tick as i32,
            units_killed: ranking.kills,
            units_lost: ranking.losses,
            damage_given: ranking.damage,
            damage_taken,
            metaserver_id: score_id(pl),
        });
    }
    packet.player_count = score_players.len() as u16;
    packet.players = score_players;
    let results = stats
        .teams
        .iter()
        .map(|tr| TeamResult {
            team: tr.team,
            rank: tr.rank,
            eliminated: usize::try_from(tr.team)
                .ok()
                .and_then(|team| stats.team_data.get(team))
                .is_some_and(|t| t.flags & 1 != 0),
            captain: players
                .iter()
                .enumerate()
                .find(|(idx, pl)| {
                    pl.field_02 == 0
                        && team_of(*idx, pl) == tr.team
                        && (pl.captain == -1 || pl.captain == pl.net_id)
                })
                .map(|(_, pl)| score_id(pl)),
        })
        .collect();
    packet.set_teams(results);
    if game_options & mandrake_common::game_options::COOPERATIVE != 0 && end_reason != 1 {
        packet.set_coop_loss();
    }
    packet
}

pub fn tfl_game_score_from_sim(
    game_id: u32,
    sim: &TflSim,
    new_game: Option<&TflNewGame>,
    host_user_id: u32,
) -> GameScorePacket {
    let header = &sim.data.film.header;
    let players = new_game.map_or(header.players.as_slice(), |g| g.players.as_slice());
    let game_type = new_game.map_or(header.game_type, |g| g.parameters.game_type);
    let time_limit = new_game.map_or(header.time_limit, |g| g.parameters.time_limit);
    let sim_teams = sim
        .statistics_teams()
        .map(|t| t.player_teams)
        .unwrap_or_default();
    let dropped = sim.dropped_players();
    tfl_game_score_from_parts(
        game_id,
        game_type,
        sim.game_options,
        sim.map_actions.game.end_reason,
        time_limit,
        sim.tick,
        host_user_id,
        &sim.statistics,
        players,
        &sim_teams,
        &dropped,
    )
}
