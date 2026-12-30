//! Setting a film's game up with only the simulation crates, the way `mandrake-client --replay
//! --headless` does (startup.rs, scenery.rs `client_game_on`): shared by the `m2replay` and
//! `m2view` tools of the Apollo V4 port.

use std::path::Path;

use mandrake_common::{FourCC, NativeVfs};
use mandrake_rec::Recording;
pub use mandrake_sim::Simulation;
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::players::{SoloGame, SoloStart, solo_game_options};
use mandrake_sim::{MapSource, SetupRole};
use mandrake_sprites::scenery::{SceneryObjects, scenery_objects};
use mandrake_sprites::team_colours::{TeamColours, core_permutations, with_custom_core_draws};
use mandrake_tag::{MeshConnectorList, MeshTag, TagArchive, engine_tag_files};

/// A film's game, set up and ready to step, with the tag files it was set up from.
pub struct Game {
    pub sim: Simulation,
    pub mesh_data: Vec<u8>,
    pub mesh: MeshTag,
    pub archives: Vec<TagArchive>,
    /// The two installs with every plugin over them, which the client's sprites come from.
    pub small: TagArchive,
    pub large: TagArchive,
    pub connectors: MeshConnectorList,
    /// The scenery as the map load left it, with the team colours (scenery.rs `client_game_on`).
    pub scenery: SceneryObjects,
    pub setup_ms: u128,
    /// The film's plugins, in its order.
    pub plugins: Vec<String>,
    /// The sim's random state just before the map load: the units' names come from it.
    pub rng_at_start: mandrake_math::BungieRng,
}

impl Game {
    /// A tag's data from the engine's tag files (the last one that has it).
    pub fn tag(&self, group: [u8; 4], id: FourCC) -> Option<Vec<u8>> {
        find_tag(&self.archives, group, id)
    }
}

fn find_tag(archives: &[TagArchive], group: [u8; 4], id: FourCC) -> Option<Vec<u8>> {
    archives.iter().rev().find_map(|a| {
        a.find_tag_by_id(FourCC::new(group), id)
            .and_then(|e| a.get_tag_data(e).ok())
    })
}

/// Set the game of `film` (the film file's bytes) up from the Myth II 1.8.5 folder `data`,
/// printing what the client prints.
pub fn load(data: &Path, film: &[u8]) -> Result<Game, String> {
    let rec = Recording::from_bytes(film).map_err(|e| format!("film: {e}"))?;
    if rec.header.is_saved_game() {
        return Err("a saved game, not a film".into());
    }
    let plugins: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    println!(
        "film: {} ticks recorded, plugins {plugins:?}",
        rec.tick_commands.len()
    );

    let params = GameParameters::from_film(film).unwrap_or(GameParameters::COMMAND_LINE);
    let sim = Simulation::from_film(film).map_err(|e| format!("film setup: {e}"))?;
    set_up(data, &plugins, sim, rec.header.mesh_tag_id, params)
}

/// Set a network game up from its film header (`mandrake_net::client::film` of the host's
/// new-game data), as the client's `start_network_level` does: the sim in network mode as `role`.
pub fn load_network(
    data: &Path,
    film: &[u8],
    role: mandrake_sim::net_game::NetRole,
) -> Result<Game, String> {
    let rec = Recording::from_bytes(film).map_err(|e| format!("network game: {e}"))?;
    let plugins: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    println!("network game: plugins {plugins:?}");
    let params = GameParameters::from_film(film).unwrap_or(GameParameters::COMMAND_LINE);
    let sim = Simulation::network_game(film, role)
        .map_err(|e| format!("the network game's start: {e}"))?;
    set_up(data, &plugins, sim, rec.header.mesh_tag_id, params)
}

/// A saved game set up to be restored: the game as its film starts, the tick the save ends at,
/// and its header (where the observer was).
pub struct Saved {
    pub game: Game,
    pub end_tick: u32,
    pub header: Option<mandrake_rec::saved_game::SavedGameHeader>,
}

/// Set the saved game `save` (the file's bytes) up, as the client's startup does for one: the game
/// its film starts, to be replayed to the save's end by [`restore`].
pub fn load_saved(data: &Path, save: &[u8]) -> Result<Saved, String> {
    let rec = Recording::from_bytes(save).map_err(|e| format!("saved game: {e}"))?;
    if !rec.header.is_saved_game() {
        return Err("a film, not a saved game".into());
    }
    let plugins: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let end_tick = rec.header.end_tick;
    println!("saved game: ends at tick {end_tick}, plugins {plugins:?}");
    let header = mandrake_rec::saved_game::SavedGame::from_bytes(save)
        .ok()
        .map(|s| s.header);
    let params = GameParameters::from_film(save).unwrap_or(GameParameters::COMMAND_LINE);
    let sim = Simulation::from_film(save).map_err(|e| format!("saved game setup: {e}"))?;
    let game = set_up(data, &plugins, sim, rec.header.mesh_tag_id, params)?;
    Ok(Saved {
        game,
        end_tick,
        header,
    })
}

/// Replays a saved game's film to its end and hands the game to the player, as the client's
/// `restore_step` and `finish_restore` do: the sim then runs live, the observer it was saved with
/// in `save_loaded_observer`. Returns the ticks stepped.
pub fn restore(
    sim: &mut Simulation,
    end_tick: u32,
    header: Option<&mandrake_rec::saved_game::SavedGameHeader>,
) -> u32 {
    let mut r = Restore::new(end_tick, header);
    while !r.step(sim, None) {}
    r.ticks
}

/// A saved game's replay done a slice at a time (the client's `restore_step`), so a progress
/// screen can be drawn between slices.
pub struct Restore {
    pub end_tick: u32,
    observer: mandrake_sim::save_restore::SaveLoaded,
    queued: bool,
    /// The ticks stepped so far.
    pub ticks: u32,
    /// Those ticks' events that mark the ground.
    pub marks: Vec<mandrake_sprites::corpse::LandscapeEdit>,
}

impl Restore {
    pub fn new(end_tick: u32, header: Option<&mandrake_rec::saved_game::SavedGameHeader>) -> Self {
        let observer = header
            .map(|h| mandrake_sim::save_restore::SaveLoaded {
                x: h.observer_x,
                y: h.observer_y,
                facing: h.observer_facing,
                zoom: h.observer_zoom,
            })
            .unwrap_or_default();
        Self {
            end_tick,
            observer,
            queued: false,
            ticks: 0,
            marks: Vec::new(),
        }
    }

    fn queue(&mut self, sim: &mut Simulation) {
        sim.end_saved_game_replay(self.observer);
        sim.command_lead = mandrake_sim::LOCAL_COMMAND_LEAD;
        sim.halt_on_stop = true;
        self.queued = true;
    }

    /// Steps ticks until `budget` has passed (at least one tick; all of them with `None`).
    /// True once the game is handed to the player.
    pub fn step(&mut self, sim: &mut Simulation, budget: Option<std::time::Duration>) -> bool {
        let stopped = |sim: &Simulation| sim.ticks_stopped() || sim.engine_stop.is_some();
        let started = std::time::Instant::now();
        let mut stepped = 0;
        loop {
            if sim.current_tick >= self.end_tick && !self.queued {
                self.queue(sim);
            }
            if stopped(sim) || (self.queued && sim.save_loaded()) {
                if !self.queued {
                    self.queue(sim);
                }
                sim.keep_object_history = true;
                return true;
            }
            if stepped > 0 && budget.is_some_and(|b| started.elapsed() >= b) {
                return false;
            }
            // Only drawing reads the history, so only the last ticks need to keep it.
            sim.keep_object_history = self.queued || sim.current_tick + 1 >= self.end_tick;
            let events = step(sim);
            self.marks.extend(
                events
                    .iter()
                    .filter_map(|e| mandrake_sprites::drawn_world::landscape_edit(e, sim)),
            );
            self.ticks += 1;
            stepped += 1;
        }
    }
}

/// Set a solo game of the map whose mesh tag is `mesh` up, as `mandrake-client --play` does
/// (startup.rs `solo_simulation`): no plugins, the player's own units to command.
/// What a campaign carries into a level: how it starts and the surviving veterans and rankings.
#[derive(Debug, Clone)]
pub struct Carried {
    pub start: SoloStart,
    pub veterans: Vec<mandrake_rec::header::MonsterInitializer>,
    pub rankings: Vec<mandrake_sim::statistics::PermanentRanking>,
}

impl Default for Carried {
    fn default() -> Self {
        Self {
            start: SoloStart::Map { restart: false },
            veterans: Vec::new(),
            rankings: Vec::new(),
        }
    }
}

pub fn load_solo(
    data: &Path,
    mesh: FourCC,
    difficulty: i16,
    seed: u32,
    carried: Carried,
) -> Result<Game, String> {
    let game = SoloGame {
        seed,
        difficulty,
        options: solo_game_options(carried.start, mesh.0),
    };
    println!(
        "solo mission {mesh}: difficulty {difficulty}, seed {seed}, options {:#x}",
        game.options
    );
    let mut sim = Simulation::solo_game(game);
    sim.carried_initializers = carried.veterans;
    sim.carried_rankings = carried.rankings;
    let mut g = set_up(data, &[], sim, mesh, GameParameters::solo(difficulty))?;
    g.sim.halt_on_stop = true;
    Ok(g)
}

/// The maps (mesh tags) of the Myth II 1.8.5 folder `data`, with their names.
pub fn maps(data: &Path) -> Vec<(FourCC, String)> {
    let files = engine_tag_files(data, &[]);
    let vfs = NativeVfs::default_cwd();
    let mut out: Vec<(FourCC, String)> = Vec::new();
    for p in &files.paths {
        let Ok(a) = TagArchive::open(&vfs, &p.to_string_lossy()) else {
            continue;
        };
        for e in a.find_tags_by_type(FourCC::new(*b"mesh")) {
            if !out.iter().any(|(id, _)| *id == e.tag_id) {
                out.push((e.tag_id, e.name.clone()));
            }
        }
    }
    out
}

fn set_up(
    data: &Path,
    plugins: &[&str],
    mut sim: Simulation,
    mesh_id: FourCC,
    params: GameParameters,
) -> Result<Game, String> {
    let files = engine_tag_files(data, plugins);
    if !files.complete() {
        println!(
            "warning: not the engine's tag set (missing patches {:?}, plugins {:?})",
            files.missing_patches, files.missing_plugins
        );
    }
    let vfs = NativeVfs::default_cwd();
    let open = |p: &Path| TagArchive::open(&vfs, &p.to_string_lossy()).ok();
    let archives: Vec<TagArchive> = files.paths.iter().filter_map(|p| open(p)).collect();
    println!(
        "{} of {} tag files opened",
        archives.len(),
        files.paths.len()
    );
    let tags = |g: [u8; 4], id: FourCC| find_tag(&archives, g, id);

    let mesh_data = tags(*b"mesh", mesh_id).ok_or(format!("the mesh tag {mesh_id} is missing"))?;
    let mesh = MeshTag::from_bytes(&mesh_data).map_err(|e| format!("mesh: {e}"))?;

    let t0 = std::time::Instant::now();
    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let role = SetupRole::Game { live: false };
    let rng_at_start = sim.rng;
    let (loaded, custom_core_draws) = with_custom_core_draws(|| sim.load_map(&map, role));
    loaded.map_err(|e| format!("map load: {e:?}"))?;
    let mut scenery = scenery_objects(&sim.engine.scenery, &sim.engine.flag_data);
    scenery.team_colours = std::sync::Arc::new(TeamColours::of_load(
        &sim.engine,
        &mesh,
        &custom_core_draws,
        &|unit| core_permutations(&tags, unit),
    ));
    let monsters = sim.engine.monsters.clone();
    sim.populate_map(&map, role, Some(&monsters));

    // Combat definitions come from the two installs with every plugin over them (startup.rs).
    let foundation = data.join("tags");
    let overrides = || -> Vec<TagArchive> {
        files
            .paths
            .iter()
            .filter(|p| !p.starts_with(&foundation))
            .filter_map(|p| open(p))
            .collect()
    };
    let install = |name: &str| open(&foundation.join(name)).map(|a| a.with_overrides(overrides()));
    let large = install("large install").ok_or("tags/large install missing")?;
    let small = install("small install").ok_or("tags/small install missing")?;
    sim.load_combat_definitions(&[&large, &small]);
    let setup_ms = t0.elapsed().as_millis();
    let connectors = MeshConnectorList::from_mesh_bytes(&mesh_data).unwrap_or_default();
    Ok(Game {
        sim,
        mesh_data,
        mesh,
        archives,
        small,
        large,
        connectors,
        scenery,
        setup_ms,
        plugins: plugins.iter().map(|p| p.to_string()).collect(),
        rng_at_start,
    })
}

/// One tick as the client steps a replay: the step, then what the client takes from it. Returns the
/// tick's events (their sounds and their marks on the ground are the caller's).
pub fn step(sim: &mut Simulation) -> Vec<mandrake_sim::combat::CombatEvent> {
    sim.step();
    if let Some(actions) = &mut sim.engine.map_actions {
        actions.camera_actions.clear();
    }
    sim.drain_combat_events()
}
