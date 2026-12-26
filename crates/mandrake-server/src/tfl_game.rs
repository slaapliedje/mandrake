use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context;
use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, Event};
use mandrake_net::game_description::GameDescription;
use mandrake_net::game_kind::GameKind;
use mandrake_net::tfl::DataChecksums;
use mandrake_rec::tfl::TflNewGame;
use mandrake_rec::{CommandPacket, TickCommands};
use mandrake_session::net_game::NetNews;
use mandrake_tag::TagArchive;
use mandrake_tfl_sim::TflSim;
use mandrake_tfl_sim::net_game::NetGame;
use tracing::{info, warn};

use crate::bot::{BotMatchRoster, TflWorldView};
use crate::game::{GameResult, Next, Server, alone};
use crate::match_loop::{
    DedicatedGameDriver, MatchNet, NetQueue, RestartState, SyncSummary, run_match_loop,
};
use crate::owner::Owner;

const FILM_ID: FourCC = FourCC(*b"lare");

fn load_level(tags: &TagArchive, mesh: FourCC) -> Option<mandrake_session::tfl::TflLevelHeader> {
    let e = tags.find_tag_by_id(FourCC::new(*b"mesh"), mesh)?;
    let data = tags.get_tag_data(e).ok()?;
    mandrake_session::tfl::TflLevelHeader::from_mesh(&data)
}

pub(crate) fn resolve_plugin_for_checksum(
    game_dir: &Path,
    default_plugin_checksum: u32,
    requested_checksum: u32,
) -> Result<Option<PathBuf>, String> {
    if requested_checksum == mandrake_net::tfl::NO_PLUGIN {
        return Ok(None);
    }
    if let Ok(private) = mandrake_tag::tag_files::tfl_private_checksum(game_dir)
        && requested_checksum == private
    {
        return Ok(None);
    }
    if let Some(plugin) =
        mandrake_tag::tag_files::find_tfl_external_plugin_by_checksum(game_dir, requested_checksum)
    {
        return Ok(Some(plugin.path));
    }
    if requested_checksum == default_plugin_checksum {
        return Ok(None);
    }
    Err(String::from_utf8_lossy(
        &mandrake_session::net::tfl_data_text(mandrake_net::tfl::DataMismatch::Plugin {
            host: requested_checksum,
            ours: default_plugin_checksum,
        })
        .0,
    )
    .into_owned())
}

pub(crate) fn check_description_with_name(
    game_dir: &Path,
    words: DataChecksums,
    d: &GameDescription,
) -> Result<Vec<u8>, String> {
    if d.parameters.version != mandrake_net::game_kind::TFL_GAMEPLAY_VERSION
        && d.parameters.version != 0
    {
        return Err(format!(
            "{:?}",
            mandrake_net::lobby::InvalidGame::OtherGame(GameKind::of(d))
        ));
    }
    let host_archive = mandrake_net::tfl::archive_checksum(d);
    if host_archive != words[0] {
        return Err(String::from_utf8_lossy(
            &mandrake_session::net::tfl_data_text(mandrake_net::tfl::DataMismatch::Archive {
                host: host_archive,
                ours: words[0],
            })
            .0,
        )
        .into_owned());
    }
    let plugin_path = resolve_plugin_for_checksum(game_dir, words[1], d.field_230)?;
    let mesh = FourCC::new(d.parameters.mesh);
    mesh_name_with_plugin(game_dir, plugin_path.as_deref(), mesh)
        .ok_or_else(|| format!("the map {mesh} isn't on the server"))
}

pub fn check_description(
    game_dir: &Path,
    words: DataChecksums,
    d: &GameDescription,
) -> Result<(), String> {
    check_description_with_name(game_dir, words, d).map(|_| ())
}

pub fn mesh_name(game_dir: &Path, mesh: FourCC) -> Option<Vec<u8>> {
    mesh_name_with_plugin(game_dir, None, mesh)
}

pub fn mesh_name_with_plugin(
    game_dir: &Path,
    plugin_path: Option<&Path>,
    mesh: FourCC,
) -> Option<Vec<u8>> {
    let tags = mandrake_tag::tag_files::open_tfl_tags_with_plugin(game_dir, plugin_path).ok()?;
    let header = load_level(&tags, mesh)?;
    Some(mandrake_session::tfl::level_name(&tags, mesh, &header))
}

pub fn map_army_slots(
    game_dir: &Path,
    default_plugin_checksum: u32,
    d: &GameDescription,
) -> Result<usize, String> {
    let plugin_path = resolve_plugin_for_checksum(game_dir, default_plugin_checksum, d.field_230)?;
    let tags = mandrake_tag::tag_files::open_tfl_tags_with_plugin(game_dir, plugin_path.as_deref())
        .map_err(|e| format!("TFL tags in {}: {e}", game_dir.display()))?;
    let mesh_id = FourCC::new(d.parameters.mesh);
    let entry = tags
        .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
        .ok_or_else(|| format!("the map {mesh_id} isn't on the server"))?;
    let data = tags
        .get_tag_data(entry)
        .map_err(|e| format!("mesh {mesh_id}: {e}"))?;
    let mesh = mandrake_tag::tfl::TflMesh::from_bytes(&data)
        .map_err(|e| format!("mesh {mesh_id}: {e}"))?;
    let team_count = mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .fold(0i32, |n, p| n.max(i32::from(p.team_index()) + 1));
    Ok(team_count.max(0) as usize)
}

pub fn film(
    game: &TflNewGame,
    words: DataChecksums,
    name: &[u8],
    end_tick: u32,
    veterans: &[u8],
    commands: &[CommandPacket],
) -> Vec<u8> {
    mandrake_rec::tfl::tfl_film(
        game,
        words,
        name,
        FILM_ID,
        end_tick,
        veterans,
        &TickCommands::group(commands),
    )
}

pub fn next_level(game_dir: &Path, mesh: FourCC, end_code: i16) -> Option<FourCC> {
    let tags = mandrake_tag::tag_files::open_tfl_tags(game_dir).ok()?;
    let header = load_level(&tags, mesh)?;
    match end_code {
        1 => header.next,
        2 => header.alternative,
        _ => None,
    }
    .filter(|&n| n != mesh)
}

fn next_level_with_name_with_plugin(
    game_dir: &Path,
    plugin_path: Option<&Path>,
    mesh: FourCC,
    end_code: i16,
) -> Option<(FourCC, Option<Vec<u8>>)> {
    let tags = mandrake_tag::tag_files::open_tfl_tags_with_plugin(game_dir, plugin_path).ok()?;
    let header = load_level(&tags, mesh)?;
    let next = match end_code {
        1 => header.next,
        2 => header.alternative,
        _ => None,
    }
    .filter(|&n| n != mesh)?;
    let name = load_level(&tags, next).map(|h| mandrake_session::tfl::level_name(&tags, next, &h));
    Some((next, name))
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

struct TflDriver {
    sim: TflSim,
    net: NetGame,
    game: TflNewGame,
    words: DataChecksums,
    names: Vec<String>,
    veterans: Vec<u8>,
    plugin_path: Option<PathBuf>,
    next_mesh: Option<(FourCC, Option<Vec<u8>>)>,
    dropped: Vec<usize>,
    bot_roster: BotMatchRoster,
    next_bot_tick: u32,
}

impl DedicatedGameDriver for TflDriver {
    fn game_label(&self) -> &'static str {
        "TFL"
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
        for p in self.sim.dropped_players() {
            if !self.dropped.contains(&p) {
                self.dropped.push(p);
                info!(
                    "game: tick {}: DROP_PLAYER {p} ({})",
                    self.sim.tick,
                    self.names.get(p).map_or("", String::as_str)
                );
            }
        }
        for chat in self.net.take_chats() {
            info!(
                "game: tick {}: chat from player {}",
                self.sim.tick, chat.player
            );
        }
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
        let view = TflWorldView::new(&self.sim);
        let mut sent = false;
        for (bot_net_id, kind, payload) in self.bot_roster.tick_view_wire(&view, &view) {
            sent |= net.host().send_bot_command(bot_net_id, kind, payload);
        }
        sent
    }

    fn on_match_end(&mut self, server: &mut Server, game_over: bool) -> Option<PathBuf> {
        if game_over {
            server.tfl_survivors = match self.sim.map_end_initializers() {
                Ok(v) => v,
                Err(stop) => {
                    warn!("game: the survivors weren't kept: {stop}");
                    Vec::new()
                }
            };
            info!("game: {} survivors kept", server.tfl_survivors.len());
            let mesh = self.game.parameters.mesh;
            self.next_mesh = next_level_with_name_with_plugin(
                &server.game_dir,
                self.plugin_path.as_deref(),
                mesh,
                self.sim.map_actions.game.end_reason,
            );
        } else {
            server.tfl_survivors.clear();
        }
        server.write_tfl_film(
            &self.game,
            self.words,
            &self.veterans,
            &self.net.recorded,
            self.sim.tick,
        )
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
        server.tfl_sync_counter = self.net.sync_counter();
    }

    fn prepare_restart(&mut self, _server: &Server) -> RestartState {
        RestartState {
            next_mesh: self.next_mesh.take(),
            vets: Vec::new(),
        }
    }
}

impl Server {
    pub(crate) fn play_tfl(
        &mut self,
        endpoint: Endpoint,
        clock: Instant,
        game: TflNewGame,
        owner: &mut Owner,
    ) -> anyhow::Result<(GameResult, Next)> {
        let description = endpoint
            .joiner()
            .description()
            .cloned()
            .context("no game description at the start")?;
        let words = mandrake_net::tfl::film_checksums(&description);
        let mut net = MatchNet::new(endpoint, clock);
        net.core.begin_map();
        let names: Vec<String> = game.players.iter().map(|p| p.name.clone()).collect();
        info!(
            "game: TFL, map {}, seed {:#x}, the players {names:?} (the server in none)",
            game.parameters.mesh, game.parameters.seed
        );
        let carried =
            mandrake_tfl_sim::statistics::encode_monster_initializers(&self.tfl_survivors);
        self.record_last_players(&net.core.endpoint);
        let plugin_path = match resolve_plugin_for_checksum(
            &self.game_dir,
            self.config.tfl_data_words[1],
            description.field_230,
        ) {
            Ok(path) => path,
            Err(why) => {
                warn!("game: the start is refused, every player is dropped: {why}");
                net.core.endpoint.leave();
                return Ok((GameResult::refused(why), Next::Leave));
            }
        };
        let loading = Instant::now();
        let set_up = TflSim::network_game_with_plugin(
            &self.game_dir,
            plugin_path.as_deref(),
            &film(&game, words, b"", 0, &carried, &[]),
        );
        let sim = match set_up {
            Ok(sim) => sim,
            Err(stop) => {
                let why = format!("the TFL map doesn't load: {stop}");
                warn!("game: the start is refused, every player is dropped: {why}");
                net.core.endpoint.leave();
                return Ok((GameResult::refused(why), Next::Leave));
            }
        };
        info!(
            "game: the map is loaded in {} ms",
            loading.elapsed().as_millis()
        );
        // The film's block carries the previous game's survivors before map setup flags any as taken.
        let veterans = carried;
        let taken = sim.monster_initializers().iter().filter(|v| v.used).count();
        info!(
            "game: {} veterans carried, {taken} taken",
            sim.monster_initializers().len()
        );
        let bot_ids = net.host().bot_ids();
        let bot_overrides = if bot_ids.is_empty() {
            crate::bot::BotOverrides::default()
        } else {
            let plugin_paths: Vec<PathBuf> = plugin_path.iter().cloned().collect();
            crate::bot::resolve_bot_overrides(
                &self.game_dir,
                game.parameters.mesh,
                &plugin_paths,
                self.config.bot_params.as_deref(),
                self.config.bot_policy.as_deref(),
            )
        };
        let bot_roster = BotMatchRoster::from_world_view_with_overrides(
            &TflWorldView::new(&sim),
            game.parameters.seed,
            &bot_ids,
            GameKind::Tfl,
            self.bot_difficulty,
            &bot_overrides,
        );
        let driver = TflDriver {
            sim,
            net: NetGame::new(0, self.tfl_sync_counter),
            game,
            words,
            names,
            veterans,
            plugin_path,
            next_mesh: None,
            dropped: Vec::new(),
            bot_roster,
            next_bot_tick: 0,
        };
        run_match_loop(self, net, driver, owner)
    }

    fn write_tfl_film(
        &self,
        game: &TflNewGame,
        words: DataChecksums,
        veterans: &[u8],
        recorded: &[CommandPacket],
        end_tick: u32,
    ) -> Option<PathBuf> {
        let ran: Vec<CommandPacket> = recorded
            .iter()
            .filter(|c| c.tick < end_tick)
            .cloned()
            .collect();
        let name = self.film_name();
        let data = film(game, words, name.as_bytes(), end_tick, veterans, &ran);
        self.save_film("tflrec", &data, end_tick, ran.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_of_no_commands_reads_back_with_its_players_and_words() {
        let d = mandrake_session::net::tfl_host_description(
            &mandrake_session::Text(b"TFL".to_vec()),
            &mandrake_session::Text::default(),
            crate::config::DEFAULT_TFL_DATA_WORDS,
        );
        let mut a = mandrake_net::player_data::PlayerData::new(b"alpha", b"A", [0; 8]);
        a.net_id = 1;
        let mut b = mandrake_net::player_data::PlayerData::new(b"beta", b"B", [0; 8]);
        b.net_id = 2;
        let game = mandrake_net::tfl::new_game(&d, &[a, b], 0).unwrap();
        let words = mandrake_net::tfl::film_checksums(&d);
        let bytes = film(&game, words, b"Server Game 1", 300, &[], &[]);
        let rec = mandrake_rec::tfl::TflRecording::from_bytes(&bytes).unwrap();
        assert_eq!(rec.header.new_game(), game);
        assert_eq!(rec.header.checksums, words);
    }
}
