//! Setting a film's game up with only the simulation crates, the way `mandrake-client --replay
//! --headless` does (startup.rs, scenery.rs `client_game_on`): shared by the `m2replay` and
//! `m2view` tools of the Apollo V4 port.

use std::path::Path;

use mandrake_common::{FourCC, NativeVfs};
use mandrake_rec::Recording;
pub use mandrake_sim::Simulation;
use mandrake_sim::engine_rng::GameParameters;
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

    let files = engine_tag_files(data, &plugins);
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

    let mesh_data =
        tags(*b"mesh", rec.header.mesh_tag_id).ok_or("the film's mesh tag is missing")?;
    let mesh = MeshTag::from_bytes(&mesh_data).map_err(|e| format!("mesh: {e}"))?;
    let params = GameParameters::from_film(film).unwrap_or(GameParameters::COMMAND_LINE);

    let t0 = std::time::Instant::now();
    let mut sim = Simulation::from_film(film).map_err(|e| format!("film setup: {e}"))?;
    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let role = SetupRole::Game { live: false };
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
    })
}

/// One tick as the client steps a replay: the step, then what the client takes from it.
pub fn step(sim: &mut Simulation) {
    sim.step();
    if let Some(actions) = &mut sim.engine.map_actions {
        actions.camera_actions.clear();
    }
    sim.drain_combat_events();
}
