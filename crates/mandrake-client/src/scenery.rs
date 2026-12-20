//! Starting a game for the client: tag files, the simulation and its first scenery state. The
//! scenery visuals are in mandrake_sprites::scenery, re-exported here.

use std::path::Path;

use mandrake_common::FourCC;
use mandrake_sim::engine_rng::{self, GameParameters};
use mandrake_tag::{MeshTag, TagArchive};
use tracing::{info, warn};

use mandrake_sim::{MapSource, SetupRole, Simulation};

pub use mandrake_sprites::scenery::*;

pub const DEFAULT_GAME_SEED: u32 = mandrake_sim::players::REFERENCE_COMMAND_LINE_SEED;

#[derive(Clone, Copy, Debug)]
pub struct GameStart<'a> {
    pub film: Option<&'a [u8]>,
    pub seed: u32,
    pub params: GameParameters,
}

pub struct ClientGame {
    pub sim: Simulation,
    pub scenery: SceneryObjects,
    pub monsters: Option<Vec<engine_rng::EngineMonster>>,
    pub movement: Option<mandrake_sim::MovementLoad>,
    pub rng_at_start: Option<mandrake_math::BungieRng>,
    pub(crate) opened_archives: Vec<TagArchive>,
}

impl std::fmt::Debug for ClientGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientGame")
            .field("units", &self.sim.units.len())
            .field("engine_stop", &self.sim.engine_stop)
            .finish()
    }
}

pub fn tag_lookup<'a>(
    archives: &'a [&'a TagArchive],
) -> impl Fn([u8; 4], FourCC) -> Option<Vec<u8>> + 'a {
    move |group, id| {
        archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(group), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    }
}

fn log_movement(sim: &Simulation, load: &mandrake_sim::MovementLoad) {
    info!(
        "Engine movement model: {} of {} units attached, {} on the placeholder locomotion \
         (cells from the map load: {})",
        load.attached,
        sim.units.len(),
        load.missing.len(),
        load.cells_from_map_load
    );
    for (id, reason) in &load.missing {
        warn!("Unit {id} keeps the placeholder locomotion: {reason}");
    }
}

fn push_m2_local_archive(opened: &mut Vec<TagArchive>, game_dir: &Path) {
    match mandrake_tag::m2_local_archive(game_dir) {
        Ok(local) if local.tag_count() > 0 => {
            info!(
                "Loaded {} loose tag override(s) from Myth II local/",
                local.tag_count()
            );
            opened.push(local);
        }
        Ok(_) => {}
        Err(e) => warn!("Failed to load Myth II local/ overrides: {e}"),
    }
}

pub(crate) fn open_engine_tag_files(
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    include_local: bool,
) -> Vec<TagArchive> {
    let vfs = mandrake_common::game_vfs();
    let Some(game_dir) = archive_path.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    let files = mandrake_tag::engine_tag_files_with_metaserver(game_dir, plugins, metaserver);
    if !files.complete() && !files.paths.is_empty() {
        warn!(
            "Map load: not the engine's tag set (missing patches {:?}, plugins {:?})",
            files.missing_patches, files.missing_plugins
        );
    }
    let mut opened: Vec<TagArchive> = files
        .paths
        .iter()
        .filter_map(|p| TagArchive::open(vfs, &p.to_string_lossy()).ok())
        .collect();
    if include_local {
        push_m2_local_archive(&mut opened, game_dir);
    }
    opened
}

pub fn open_override_tag_files_with_metaserver(
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    include_local: bool,
) -> (Vec<TagArchive>, Vec<String>) {
    let vfs = mandrake_common::game_vfs();
    let Some(game_dir) = archive_path.parent().and_then(Path::parent) else {
        return (Vec::new(), plugins.iter().map(|p| p.to_string()).collect());
    };
    let files = mandrake_tag::engine_tag_files_with_metaserver(game_dir, plugins, metaserver);
    let foundation = game_dir.join("tags");
    let mut opened: Vec<TagArchive> = files
        .paths
        .iter()
        .filter(|p| !p.starts_with(&foundation))
        .filter_map(|p| TagArchive::open(vfs, &p.to_string_lossy()).ok())
        .collect();
    if include_local {
        push_m2_local_archive(&mut opened, game_dir);
    }
    (opened, files.missing_plugins)
}

#[allow(clippy::too_many_arguments)]
pub fn client_game_with_metaserver(
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    fallback: &[&TagArchive],
    mesh_id: FourCC,
    client_mesh: &MeshTag,
    start: GameStart<'_>,
    spawn_units: bool,
    include_local: bool,
) -> ClientGame {
    client_game_on_with_metaserver(
        start_simulation(&start),
        archive_path,
        plugins,
        metaserver,
        fallback,
        mesh_id,
        client_mesh,
        start.params,
        spawn_units,
        include_local,
    )
}

fn start_simulation(start: &GameStart<'_>) -> Simulation {
    match start.film.map(Simulation::from_film) {
        Some(Ok(sim)) => sim,
        Some(Err(e)) => {
            warn!("Film not readable for the simulation ({e}); starting the -mesh game");
            Simulation::command_line_game(start.seed)
        }
        None => Simulation::command_line_game(start.seed),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn client_game_on_with_metaserver(
    sim: Simulation,
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    fallback: &[&TagArchive],
    mesh_id: FourCC,
    client_mesh: &MeshTag,
    params: GameParameters,
    spawn_units: bool,
    include_local: bool,
) -> ClientGame {
    client_game_on_with_mesh_override(
        sim,
        archive_path,
        plugins,
        metaserver,
        fallback,
        mesh_id,
        client_mesh,
        None,
        params,
        spawn_units,
        include_local,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn client_game_on_with_mesh_override(
    mut sim: Simulation,
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    fallback: &[&TagArchive],
    mesh_id: FourCC,
    client_mesh: &MeshTag,
    mesh_override: Option<&[u8]>,
    params: GameParameters,
    spawn_units: bool,
    include_local: bool,
) -> ClientGame {
    let opened = open_engine_tag_files(archive_path, plugins, metaserver, include_local);
    let mut engine_load_seed = None;
    let mut scenery = SceneryObjects::default();
    let mut monsters = None;
    let mut movement = None;
    {
        let archives: Vec<&TagArchive> = if opened.is_empty() {
            fallback.to_vec()
        } else {
            opened.iter().collect()
        };
        let base_tags = tag_lookup(&archives);
        let tags = |group: [u8; 4], id: FourCC| -> Option<Vec<u8>> {
            if group == *b"mesh"
                && id == mesh_id
                && let Some(bytes) = mesh_override
            {
                return Some(bytes.to_vec());
            }
            base_tags(group, id)
        };
        let mesh_data = mesh_override
            .map(<[u8]>::to_vec)
            .or_else(|| tags(*b"mesh", mesh_id));
        let mesh = mesh_data
            .as_deref()
            .and_then(|d| MeshTag::from_bytes(d).ok())
            .unwrap_or_else(|| client_mesh.clone());
        let role = SetupRole::Game { live: false };
        let map = MapSource {
            mesh_data: mesh_data.as_deref().unwrap_or_default(),
            mesh: &mesh,
            tags: &tags,
            params,
        };
        let rng_at_start = sim.rng;
        match mesh_data.as_deref() {
            None => {
                sim.command_lead = mandrake_sim::LOCAL_COMMAND_LEAD;
                sim.load_mesh(&mesh);
                warn!(
                    "Map load: mesh '{mesh_id}' not found; scenery uses frame 0 and the base scale, \
                 units the obje lower bounds"
                )
            }
            Some(data) => {
                match crate::team_colours::with_custom_core_draws(|| sim.load_map(&map, role)) {
                    (Ok(draws), custom_core_draws) => {
                        let world = &sim.engine;
                        info!(
                            "Engine map load: seed state {}, {} scenery objects, {} monsters, {} draws \
                     (scenery {}, monsters {}, map actions {})",
                            rng_at_start.state,
                            world.scenery.len(),
                            world.monsters.len(),
                            draws.total(),
                            draws.scenery,
                            draws.monsters,
                            draws.map_actions
                        );
                        if let Some(e) = &sim.engine_stop {
                            warn!("Engine model stopped in the map load's update_map_actions: {e}");
                        }
                        scenery = mandrake_sprites::scenery::scenery_objects(
                            &world.scenery,
                            &world.flag_data,
                        );
                        scenery.team_colours =
                            std::sync::Arc::new(crate::team_colours::TeamColours::of_load(
                                world,
                                &mesh,
                                &custom_core_draws,
                                &|unit| crate::team_colours::core_permutations(&tags, unit),
                            ));
                        monsters = Some(world.monsters.clone());
                        engine_load_seed = Some(rng_at_start);
                    }
                    (Err(e), _) => {
                        warn!("Engine map load stopped ({e}): the game does not run");
                        sim.rng = rng_at_start;

                        match engine_rng::monster_load(&mut { rng_at_start }, data, &tags, params) {
                            Ok(load) => {
                                scenery = mandrake_sprites::scenery::scenery_objects(
                                    &load.world.scenery,
                                    &load.world.flag_data,
                                );
                                monsters = Some(load.world.monsters);
                            }
                            Err(e) => {
                                warn!(
                                    "Map load up to the monsters stopped ({e}); units use the obje lower bounds"
                                );
                                match engine_rng::scenery_load(
                                    &mut { rng_at_start },
                                    data,
                                    &tags,
                                    params,
                                ) {
                                    Ok(load) => {
                                        scenery = mandrake_sprites::scenery::scenery_objects(
                                            &load.world.scenery,
                                            &load.world.flag_data,
                                        )
                                    }
                                    Err(e) => warn!(
                                        "Scenery load stopped ({e}); scenery uses frame 0 and the base scale"
                                    ),
                                }
                            }
                        }
                    }
                }
            }
        }
        if spawn_units {
            let population = sim.populate_map(&map, role, monsters.as_deref());
            info!(
                "Units: {} spawned ({} unit markers on the mesh)",
                population.spawned.len(),
                mesh.unit_markers().count()
            );
            log_movement(&sim, &population.movement);
            movement = Some(population.movement);
        }
    }
    ClientGame {
        sim,
        scenery,
        monsters,
        movement,
        rng_at_start: engine_load_seed,
        opened_archives: opened,
    }
}
