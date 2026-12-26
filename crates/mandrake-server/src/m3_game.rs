use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::anyhow;
use mandrake_common::FourCC;
use mandrake_common::game_options::{CARRY_VETERANS, COOPERATIVE, VETERANS};
use mandrake_m3_sim::net_game::NetGame;
use mandrake_m3_sim::{M3GameOutcomeKind, M3Sim};
use mandrake_net::endpoint::{Endpoint, Event};
use mandrake_net::game_description::{GameDescription, Plugin};
use mandrake_net::game_kind::GameKind;
use mandrake_net::player_data::{PlayerData, until_nul};
use mandrake_rec::m3::{M3Recording, M3RecordingHeader};
use mandrake_rec::{CommandPacket, TickCommands};
use mandrake_session::net_game::NetNews;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{M3MeshTag, M3PluginInfo};
use mandrake_tag::map_action::MeshMapActions;
use tracing::{info, warn};

use crate::bot::{BotMatchRoster, M3WorldView};
use crate::game::{GameResult, Next, Server, alone};
use crate::match_loop::{
    DedicatedGameDriver, MatchNet, NetQueue, RestartState, SyncSummary, run_match_loop,
};
use crate::owner::Owner;

fn validate_m3_plugin_checksums(
    requested: &[Plugin],
    names: &[String],
    installed: &[M3PluginInfo],
) -> Result<(), String> {
    let mut missing = Vec::new();
    let mut mismatched = Vec::new();
    for (req, name) in requested.iter().zip(names) {
        let Some(found) = installed.iter().find(|p| p.matches_name(name)) else {
            missing.push(name.clone());
            continue;
        };
        let actual = u32::from_be_bytes(found.header.checksum);
        if req.checksum != 0 && actual != req.checksum {
            mismatched.push(format!("{name} ({:#010x})", req.checksum));
        }
    }
    if !missing.is_empty() {
        return Err(format!("the plugins {missing:?} aren't on the server"));
    }
    if !mismatched.is_empty() {
        return Err(format!(
            "the server's plugins {mismatched:?} have other checksums"
        ));
    }
    Ok(())
}

pub(crate) fn check_description_with_name(
    game_dir: &Path,
    foundation_checksum: u32,
    d: &GameDescription,
) -> Result<Vec<u8>, String> {
    mandrake_net::lobby::check_as(GameKind::Myth3, d).map_err(|e| format!("{e:?}"))?;
    mandrake_net::m3::check_data(d, foundation_checksum).map_err(|m| {
        String::from_utf8_lossy(&mandrake_session::net::m3_data_text(m).0).into_owned()
    })?;
    if !(0..mandrake_session::m3::M3_GAME_TYPE_COUNT as i16).contains(&d.parameters.game_type) {
        return Err(format!(
            "invalid Myth III game type {}",
            d.parameters.game_type
        ));
    }
    let mut plugins = d.plugins.clone();
    plugins.remove_gameplay_versions();
    let names: Vec<String> = plugins
        .0
        .iter()
        .map(|p| String::from_utf8_lossy(until_nul(&p.name)).into_owned())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let files = mandrake_tag::m3::m3_tag_files_with_plugins(game_dir, &refs);
    if !files.missing_plugins.is_empty() {
        return Err(format!(
            "the plugins {:?} aren't on the server",
            files.missing_plugins
        ));
    }
    if !plugins.0.is_empty() {
        let installed = mandrake_tag::m3::m3_installed_plugins(game_dir);
        validate_m3_plugin_checksums(&plugins.0, &names, &installed)?;
    }
    let archive = mandrake_tag::m3::open_m3_tag_files(game_dir, &files, false)
        .map_err(|e| format!("cannot open Myth III tags: {e}"))?;
    let mesh = FourCC::new(d.parameters.mesh);
    let header = mandrake_session::m3::level_header(&archive, mesh)
        .ok_or_else(|| format!("the map {mesh} isn't on the server"))?;
    Ok(mandrake_session::m3::level_name(&archive, mesh, &header))
}

pub fn check_description(
    game_dir: &Path,
    foundation_checksum: u32,
    d: &GameDescription,
) -> Result<(), String> {
    check_description_with_name(game_dir, foundation_checksum, d).map(|_| ())
}

pub fn mesh_name(game_dir: &Path, mesh: FourCC) -> Option<Vec<u8>> {
    let archive = mandrake_tag::m3::open_m3_tags(game_dir).ok()?;
    let header = mandrake_session::m3::level_header(&archive, mesh)?;
    Some(mandrake_session::m3::level_name(&archive, mesh, &header))
}

fn m3_reserved_teams(actions: &MeshMapActions, game_type: i16) -> u32 {
    let mut mask = 0u32;
    let prta = u32::from_be_bytes(*b"prta");
    for a in actions
        .actions
        .iter()
        .filter(|a| a.identifier != 0 && a.tag == prta)
    {
        for p in &a.parameters {
            if p.kind != 5
                || p.count <= 1
                || p.values.first().copied() != Some(i32::from(game_type))
            {
                continue;
            }
            for &t in p.values.iter().take(p.count as usize).skip(1) {
                if (0..16).contains(&t) {
                    mask |= 1u32 << (t as u32);
                }
            }
        }
    }
    mask
}

pub fn map_army_slots(game_dir: &Path, d: &GameDescription) -> Result<usize, String> {
    let mut plugins = d.plugins.clone();
    plugins.remove_gameplay_versions();
    let names: Vec<String> = plugins
        .0
        .iter()
        .map(|p| String::from_utf8_lossy(until_nul(&p.name)).into_owned())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let files = mandrake_tag::m3::m3_tag_files_with_plugins(game_dir, &refs);
    if !files.missing_plugins.is_empty() {
        return Err(format!(
            "the plugins {:?} aren't on the server",
            files.missing_plugins
        ));
    }
    let archive = mandrake_tag::m3::open_m3_tag_files(game_dir, &files, false)
        .map_err(|e| format!("cannot open Myth III tags: {e}"))?;
    let mesh_id = FourCC::new(d.parameters.mesh);
    let entry = archive
        .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
        .ok_or_else(|| format!("the map {mesh_id} isn't on the server"))?;
    let data = archive
        .get_tag_data(entry)
        .map_err(|e| format!("mesh {mesh_id}: {e}"))?;
    let mesh = M3MeshTag::from_bytes(&data).map_err(|e| format!("mesh {mesh_id}: {e}"))?;
    let palette_team_count = mesh
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3 && (p.flags & 0x10) == 0)
        .filter_map(|p| usize::try_from(p.team_index()).ok())
        .map(|t| t + 1)
        .max()
        .unwrap_or(0)
        .min(16);
    let raw_starts = mesh.header.starting_locations.clamp(0, 16) as usize;
    let starting_slots = if raw_starts > 0 {
        raw_starts
    } else {
        palette_team_count
    };
    let reserved_mask = MeshMapActions::from_mesh_bytes(&data)
        .ok()
        .map_or(0, |actions| {
            m3_reserved_teams(&actions, d.parameters.game_type)
        });
    let open = (0..starting_slots)
        .filter(|&t| (reserved_mask & (1u32 << (t as u32))) == 0)
        .count();
    Ok(open)
}

fn next_level_with_name(archive: &TagArchive, mesh: FourCC) -> Option<(FourCC, Vec<u8>)> {
    let header = mandrake_session::m3::level_header(archive, mesh)?;
    let next = header.next_mesh.filter(|&n| n != mesh)?;
    let next_header = mandrake_session::m3::level_header(archive, next)?;
    Some((
        next,
        mandrake_session::m3::level_name(archive, next, &next_header),
    ))
}

pub fn film(
    header: &M3RecordingHeader,
    name: &str,
    end_tick: u32,
    commands: &[CommandPacket],
) -> anyhow::Result<Vec<u8>> {
    let mut out_header = header.clone();
    out_header.name = name.to_owned();
    out_header.version = 3;
    out_header.mode = 1;
    out_header.end_tick = end_tick;
    let rec = M3Recording {
        header: out_header,
        tick_commands: TickCommands::group(commands),
    };
    rec.to_bytes()
        .map_err(|e| anyhow!("encode Myth III film: {e}"))
}

impl NetQueue for NetGame {
    fn horizon(&self) -> u32 {
        self.horizon
    }

    fn queue_incoming_command(&mut self, packet: CommandPacket) {
        NetGame::queue_incoming_command(self, packet);
    }

    fn take_outgoing_commands(&mut self) -> Vec<CommandPacket> {
        NetGame::take_outgoing_commands(self)
    }
}

struct M3Driver {
    sim: M3Sim,
    net: NetGame,
    archive: TagArchive,
    game: M3RecordingHeader,
    lobby_players: Vec<PlayerData>,
    names: Vec<String>,
    next_mesh: Option<(FourCC, Vec<u8>)>,
    bot_roster: BotMatchRoster,
    next_bot_tick: u32,
}

impl DedicatedGameDriver for M3Driver {
    fn game_label(&self) -> &'static str {
        "Myth III"
    }

    fn tick(&self) -> u32 {
        self.sim.tick
    }

    fn game_over(&self) -> bool {
        self.sim.game_over()
    }

    fn step_frame(
        &mut self,
        net: &mut MatchNet,
        polls: i16,
    ) -> Result<Option<(NetNews, Vec<Event>)>, String> {
        let tick = self.sim.tick;
        let mut seen = None;
        self.net
            .frame(&mut self.sim, polls, false, |q| {
                seen = Some(net.poll_queue(q, tick));
            })
            .map_err(|stop| stop.to_string())?;
        Ok(seen)
    }

    fn poll(&mut self, net: &mut MatchNet) -> NetNews {
        net.poll_and_log(&mut self.net, self.sim.tick)
    }

    fn on_tick_advanced(&mut self) {
        for drop in self.sim.take_drop_events() {
            info!(
                "game: tick {}: DROP_PLAYER {} ({})",
                drop.tick,
                drop.player,
                self.names
                    .get(usize::from(drop.player))
                    .map_or("", String::as_str)
            );
        }
        for chat in self.net.take_chats() {
            info!("game: tick {}: chat from player {}", chat.tick, chat.player);
        }
        let _ = self.net.take_sketches();
        let _ = self.sim.take_alliance_events();
        let _ = self.sim.take_owner_changes();
    }

    fn step_bots(
        &mut self,
        net: &mut MatchNet,
        stop_at_tick: Option<u32>,
        room_stopped: bool,
    ) -> bool {
        if self.bot_roster.is_empty()
            || !net.core.started
            || room_stopped
            || alone(&net.core.endpoint)
            || self.sim.game_over()
            || stop_at_tick.is_some_and(|t| self.sim.tick >= t)
            || self.sim.tick < self.next_bot_tick
        {
            return false;
        }
        self.next_bot_tick = self.sim.tick + 1;
        let view = M3WorldView::new(&self.sim);
        let mut sent = false;
        for (bot_net_id, kind, payload) in self.bot_roster.tick_view_wire(&view, &view) {
            sent |= net.host().send_bot_command(bot_net_id, kind, payload);
        }
        sent
    }

    fn on_match_end(&mut self, server: &mut Server, game_over: bool) -> Option<PathBuf> {
        if game_over {
            let cooperative = (self.game.game_options_flags & COOPERATIVE) != 0;
            if cooperative {
                let victory = self
                    .sim
                    .map_actions
                    .game_outcome
                    .is_some_and(|o| o.kind == M3GameOutcomeKind::Victory);
                server.m3_veterans = self.sim.map_end_veterans(victory);
                if victory {
                    self.next_mesh = next_level_with_name(&self.archive, self.game.mesh_tag_id);
                }
            } else {
                server.m3_veterans = self.sim.build_veterans();
            }
            info!("game: {} veterans kept", server.m3_veterans.len());
        } else {
            server.m3_veterans.clear();
        }
        let film = server.write_m3_film(&self.game, &self.net.recorded, self.sim.tick);
        if let Some(meta) = &mut server.metaserver {
            meta.on_m3_game_end(&self.sim, &self.game, &self.lobby_players);
        }
        film
    }

    fn sync_summary(&self) -> SyncSummary {
        SyncSummary {
            syncs_checked: self.net.syncs_checked,
            out_of_sync: self
                .net
                .out_of_sync
                .iter()
                .map(|o| (o.tick, o.line_text()))
                .collect(),
        }
    }

    fn save_sync_counter(&self, server: &mut Server) {
        server.m3_sync_counter = self.net.sync_counter();
    }

    fn prepare_restart(&mut self, server: &Server) -> RestartState {
        let table: Vec<mandrake_rec::header::MonsterInitializer> =
            server.m3_veterans.iter().cloned().map(Into::into).collect();
        RestartState {
            next_mesh: self.next_mesh.take().map(|(mesh, name)| (mesh, Some(name))),
            vets: mandrake_rec::writer::initializer_block(&table),
        }
    }
}

impl Server {
    pub(crate) fn play_m3(
        &mut self,
        endpoint: Endpoint,
        clock: Instant,
        mut game: M3RecordingHeader,
        lobby_players: Vec<PlayerData>,
        owner: &mut Owner,
    ) -> anyhow::Result<(GameResult, Next)> {
        let mut net = MatchNet::new(endpoint, clock);
        self.record_last_players(&net.core.endpoint);
        net.core.begin_map();
        let names: Vec<String> = game.players.iter().map(|p| p.name.clone()).collect();
        info!(
            "game: Myth III, map {}, seed {:#x}, players {names:?}",
            game.mesh_tag_id, game.initial_seed
        );
        let carry_vets = (game.game_options_flags & CARRY_VETERANS) != 0
            && (game.game_options_flags & VETERANS) != 0;
        if carry_vets {
            game.monster_initializers = self.m3_veterans.clone();
        } else {
            game.monster_initializers.clear();
        }
        let plugin_names: Vec<&str> = game
            .active_plugins
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        let loading = Instant::now();
        let archive =
            match mandrake_tag::m3::open_m3_tags_with_plugins(&self.game_dir, &plugin_names, false)
            {
                Ok(a) => a,
                Err(e) => {
                    let why = format!("cannot open Myth III tags: {e}");
                    warn!("game: the start is refused, every player is dropped: {why}");
                    net.core.endpoint.leave();
                    return Ok((GameResult::refused(why), Next::Leave));
                }
            };
        let sim = match M3Sim::new_network(&archive, game.clone()) {
            Ok(sim) => sim,
            Err(stop) => {
                let why = format!("the Myth III map doesn't load: {stop}");
                warn!("game: the start is refused, every player is dropped: {why}");
                net.core.endpoint.leave();
                return Ok((GameResult::refused(why), Next::Leave));
            }
        };
        info!(
            "game: the map is loaded in {} ms ({} veterans carried)",
            loading.elapsed().as_millis(),
            game.monster_initializers.len()
        );
        if let Some(meta) = &mut self.metaserver {
            meta.on_m3_sim_loaded(&sim, &game, &lobby_players);
        }
        let bot_ids = net.host().bot_ids();
        let bot_overrides = if bot_ids.is_empty() {
            crate::bot::BotOverrides::default()
        } else {
            let plugin_paths: Vec<PathBuf> = if plugin_names.is_empty() {
                Vec::new()
            } else {
                let base_len = mandrake_tag::m3::m3_tag_files(&self.game_dir).len();
                mandrake_tag::m3::m3_tag_files_with_plugins(&self.game_dir, &plugin_names)
                    .paths
                    .into_iter()
                    .skip(base_len)
                    .collect()
            };
            crate::bot::resolve_bot_overrides(
                &self.game_dir,
                game.mesh_tag_id,
                &plugin_paths,
                self.config.bot_params.as_deref(),
                self.config.bot_policy.as_deref(),
            )
        };
        let bot_roster = BotMatchRoster::from_world_view_with_overrides(
            &M3WorldView::new(&sim),
            game.initial_seed,
            &bot_ids,
            GameKind::Myth3,
            self.bot_difficulty,
            &bot_overrides,
        );
        let driver = M3Driver {
            sim,
            net: NetGame::new(0, self.m3_sync_counter),
            archive,
            game,
            lobby_players,
            names,
            next_mesh: None,
            bot_roster,
            next_bot_tick: 0,
        };
        run_match_loop(self, net, driver, owner)
    }

    fn write_m3_film(
        &self,
        header: &M3RecordingHeader,
        recorded: &[CommandPacket],
        end_tick: u32,
    ) -> Option<PathBuf> {
        let ran: Vec<CommandPacket> = recorded
            .iter()
            .filter(|c| c.tick < end_tick)
            .cloned()
            .collect();
        let name = self.film_name();
        match film(header, &name, end_tick, &ran) {
            Ok(data) => self.save_film("m3rec", &data, end_tick, ran.len()),
            Err(e) => {
                warn!("game: could not encode Myth III film: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_net::game_description::PluginList;
    use mandrake_net::m3::M3_HOST_OBSERVER;
    use mandrake_net::player_data::PlayerData;
    use mandrake_tag::SBMonoHeader;

    fn installed_plugin(file_name: &str, checksum: u32) -> M3PluginInfo {
        let stem = Path::new(file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name)
            .to_owned();
        let header = SBMonoHeader {
            r#type: 1,
            version: 2,
            name: [0; 32],
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: checksum.to_be_bytes(),
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        M3PluginInfo {
            path: PathBuf::from(file_name),
            file_name: file_name.to_owned(),
            stem,
            header,
            entry_tags: Vec::new(),
        }
    }

    #[test]
    fn validate_m3_plugin_checksums_fails_closed_when_plugin_missing() {
        let req = vec![Plugin {
            checksum: 0x1122_3344,
            name: b"arena.tag".to_vec(),
            url: Vec::new(),
        }];
        let names = vec!["arena.tag".to_owned()];
        let err = validate_m3_plugin_checksums(&req, &names, &[]).unwrap_err();
        assert!(err.contains("arena.tag"), "got: {err}");

        let zero_req = vec![Plugin {
            checksum: 0,
            name: b"arena.tag".to_vec(),
            url: Vec::new(),
        }];
        assert!(validate_m3_plugin_checksums(&zero_req, &names, &[]).is_err());
    }

    #[test]
    fn validate_m3_plugin_checksums_checks_matching_zero_and_mismatch() {
        let installed = vec![installed_plugin("arena.tag", 0x1122_3344)];
        let names = vec!["arena.tag".to_owned()];

        let matching = vec![Plugin {
            checksum: 0x1122_3344,
            name: b"arena.tag".to_vec(),
            url: Vec::new(),
        }];
        assert!(validate_m3_plugin_checksums(&matching, &names, &installed).is_ok());

        let zero_checksum = vec![Plugin {
            checksum: 0,
            name: b"arena.tag".to_vec(),
            url: Vec::new(),
        }];
        assert!(validate_m3_plugin_checksums(&zero_checksum, &names, &installed).is_ok());

        let mismatched = vec![Plugin {
            checksum: 0xdead_beef,
            name: b"arena.tag".to_vec(),
            url: Vec::new(),
        }];
        let err = validate_m3_plugin_checksums(&mismatched, &names, &installed).unwrap_err();
        assert!(err.contains("0xdeadbeef"), "got: {err}");
    }

    #[test]
    fn film_of_no_commands_round_trips_as_v3_recording() {
        let mut d = mandrake_session::net::m3_host_description(
            &mandrake_session::Text(b"M3".to_vec()),
            &mandrake_session::Text::default(),
            0x1234_5678,
            None,
            PluginList::default(),
        );
        d.parameters.options |= M3_HOST_OBSERVER;
        let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
        server.net_id = 0;
        let mut a = PlayerData::new(b"alpha", b"A", [0; 8]);
        a.net_id = 1;
        let mut b = PlayerData::new(b"beta", b"B", [0; 8]);
        b.net_id = 2;
        let header = mandrake_net::m3::new_game(&d, &[server, a, b], 0).unwrap();
        let bytes = film(&header, "Server Game 1", 300, &[]).unwrap();
        let parsed = M3Recording::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.header.version, 3);
        assert_eq!(parsed.header.mode, 1);
        assert_eq!(parsed.header.end_tick, 300);
        assert_eq!(parsed.header.mesh_tag_id, FourCC(*b"20ca"));
        assert_eq!(parsed.header.players.len(), 3);
        let obs = parsed
            .header
            .players
            .iter()
            .find(|p| p.net_id == 0)
            .unwrap();
        assert!(obs.is_observer());
    }
}
