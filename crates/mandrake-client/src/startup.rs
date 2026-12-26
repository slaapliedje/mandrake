use crate::args::Args;
use crate::interface_config::{self, InterfaceConfig};
use crate::map_load::{
    DEFAULT_MESH, LoadedMap, MODEL_ARCHIVES, MeshQuery, open_model_archives, resolve_film_path,
};
use crate::region_view::VIEW_BARS;
use crate::start_camera::{StartTeams, initial_camera_for, start_observer_state};
use crate::{camera_control, media, move_marker, scenery, unit_anim};
use mandrake_common::FourCC;
use mandrake_rec::Recording;
use mandrake_rec::header::MonsterInitializer;
use mandrake_sim::Simulation;
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::players::{SoloGame, SoloStart, solo_game_options};
use mandrake_tag::collection::{CollectionTag, TerrainTexture};
use mandrake_tag::{InterfaceColorTable, MeshConnectorList, MeshTag, TagArchive};
use mandrake_view::camera::Camera;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use tracing::{info, warn};

#[derive(Debug, Default)]
pub(crate) struct LoadProgress {
    fraction: AtomicU16,
    name: Mutex<Option<Vec<u8>>>,
    cancelled: AtomicBool,
}

impl LoadProgress {
    pub(crate) fn set_fraction(&self, fraction: u16) {
        self.fraction.store(fraction.min(256), Ordering::Relaxed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn fraction(&self) -> i16 {
        self.fraction.load(Ordering::Relaxed).min(256) as i16
    }

    pub(crate) fn set_name(&self, name: Vec<u8>) {
        if let Ok(mut guard) = self.name.lock() {
            *guard = Some(name);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_name(&self) -> Option<Vec<u8>> {
        self.name.lock().ok().and_then(|mut guard| guard.take())
    }

    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

pub(crate) const LOAD_CANCELLED_MSG: &str = "map load cancelled";

fn check_cancelled(progress: Option<&LoadProgress>) -> anyhow::Result<()> {
    if progress.is_some_and(LoadProgress::is_cancelled) {
        anyhow::bail!("{LOAD_CANCELLED_MSG}");
    }
    Ok(())
}

fn level_display_name(
    archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh_tag: &MeshTag,
    fallback: &str,
) -> Vec<u8> {
    if let Some(stli_id) = mesh_tag.string_list_tag
        && let Some(data) =
            crate::map_load::find_tag_data(archive, large_archive, *b"stli", stli_id, false)
        && let Some(first) = mandrake_tag::dialog::parse_stli_lines_raw(&data)
            .into_iter()
            .next()
        && !first.is_empty()
    {
        return first;
    }
    fallback.as_bytes().to_vec()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedGameStart {
    pub(crate) end_tick: u32,
    pub(crate) header: Option<mandrake_rec::saved_game::SavedGameHeader>,
}

pub(crate) struct Startup {
    pub(crate) interface: InterfaceConfig,
    pub(crate) mesh_tag: MeshTag,
    pub(crate) mesh_name: String,
    pub(crate) mesh_data: Vec<u8>,
    pub(crate) terrain_texture: Option<TerrainTexture>,
    pub(crate) water_color_texture: Option<TerrainTexture>,
    pub(crate) water_landscape_swapped: bool,
    pub(crate) landscape_detail: Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>>,
    pub(crate) detail_packs: Vec<std::sync::Arc<TagArchive>>,
    pub(crate) hd_sprite_packs: Vec<std::sync::Arc<TagArchive>>,
    pub(crate) archive: TagArchive,
    pub(crate) large_archive: Option<TagArchive>,
    pub(crate) connectors: MeshConnectorList,
    pub(crate) ambient_tag: Option<FourCC>,
    pub(crate) replay_recording: Option<Recording>,
    pub(crate) restore: Option<SavedGameStart>,
    pub(crate) film_plugin_names: Vec<String>,
    pub(crate) film_active_plugins: Vec<crate::conf::presets::ActivePlugin>,
    pub(crate) film_names: Vec<(mandrake_session::Text, mandrake_session::Text)>,
    pub(crate) initial_camera: Camera,
    pub(crate) start_state: Option<camera_control::ObserverState>,
    pub(crate) interface_colors: Option<InterfaceColorTable>,
    pub(crate) interface_collection: Option<CollectionTag>,
    pub(crate) scenery_objects: scenery::SceneryObjects,
    pub(crate) engine_idle: Option<unit_anim::EngineIdleModel>,
    pub(crate) map_load_seed: Option<mandrake_math::BungieRng>,
    pub(crate) sim: Simulation,
    pub(crate) m3_map: Option<crate::m3_in_m2_adapter::LoadedM3InM2>,
}

fn solo_simulation(
    args: &Args,
    mesh_id: [u8; 4],
    veterans: &[MonsterInitializer],
) -> anyhow::Result<(Simulation, GameParameters)> {
    let game = SoloGame {
        seed: args.seed.unwrap_or_else(|| {
            crate::clock::SystemTime::now()
                .duration_since(crate::clock::UNIX_EPOCH)
                .map_or(1, |d| d.as_millis() as u32)
        }),
        difficulty: args.difficulty,
        options: args
            .game_options
            .unwrap_or_else(|| solo_game_options(SoloStart::Map { restart: false }, mesh_id)),
    };
    info!(
        "Solo mission: difficulty {}, seed {}, options {:#x}",
        game.difficulty, game.seed, game.options
    );
    let mut sim = Simulation::solo_game(game);
    if let Some(path) = &args.input_film {
        let film = crate::game_files::read(path)?;
        let (_, input) = Simulation::live_game_of_film(&film)
            .map_err(|e| anyhow::anyhow!("--input-film {path:?}: {e}"))?;
        sim.scripted_input = Some(input);
    }
    sim.carried_initializers = if !veterans.is_empty() {
        veterans.to_vec()
    } else {
        args.carried_initializers.clone()
    };
    sim.carried_rankings.clone_from(&args.carried_rankings);
    Ok((sim, GameParameters::solo(game.difficulty)))
}

fn flag_or_saved<F: Copy, S>(
    args: &Args,
    id: &str,
    flag: Option<F>,
    saved: impl Fn(F) -> S,
) -> (Option<F>, Option<S>) {
    match flag {
        Some(f) if args.from_conf.contains(&id) => (None, Some(saved(f))),
        _ => (flag, None),
    }
}

pub(crate) fn detail_textures_wanted(args: &Args) -> bool {
    crate::args::detail_textures_enabled(args.detail_textures, None)
}

pub(crate) fn hd_sprites_wanted(args: &Args) -> bool {
    crate::args::hd_sprites_enabled(args.hd_sprites, None)
}

pub(crate) fn vsync_wanted(args: &Args) -> (bool, &'static str) {
    let (flag, saved) = flag_or_saved(args, "vsync", args.vsync, |v| v == crate::args::Vsync::On);
    crate::args::vsync_wanted(flag, saved)
}

pub(crate) fn ten_bit_wanted(args: &Args) -> (bool, &'static str) {
    let (flag, saved) = flag_or_saved(args, "ten_bit", args.ten_bit, |v| {
        v == crate::args::TenBit::On
    });
    crate::args::ten_bit_wanted(flag, saved)
}

pub(crate) fn hdr_wanted(args: &Args) -> (crate::args::HdrMode, &'static str) {
    let (flag, saved) = flag_or_saved(args, "hdr", args.hdr, |h| h);
    crate::args::hdr_wanted(flag, saved)
}

pub(crate) fn fps_cap_wanted(args: &Args) -> (crate::app::fps_cap::FpsCap, &'static str) {
    let (flag, saved) = flag_or_saved(args, "fps_cap", args.fps_cap, |c| c);
    crate::app::fps_cap::cap_wanted(flag, saved)
}

pub(crate) fn start_game(args: &Args) -> anyhow::Result<Startup> {
    let interface = interface_config::load(args.conf.as_deref(), args.is_headless())
        .with_menu_art(args.menu_art.clone());
    start_level(args, interface, &[])
}

pub(crate) fn start_level(
    args: &Args,
    interface: InterfaceConfig,
    veterans: &[MonsterInitializer],
) -> anyhow::Result<Startup> {
    start_level_with_progress(args, interface, veterans, None)
}

pub(crate) fn start_level_with_progress(
    args: &Args,
    interface: InterfaceConfig,
    veterans: &[MonsterInitializer],
    progress: Option<&LoadProgress>,
) -> anyhow::Result<Startup> {
    check_cancelled(progress)?;
    let film_bytes = match &args.replay {
        Some(replay_path) => {
            let replay_path = resolve_film_path(replay_path, &args.archive);
            Some(crate::game_files::read(&replay_path).map_err(|e| {
                anyhow::anyhow!("Failed to read replay file {:?}: {}", replay_path, e)
            })?)
        }
        None => None,
    };
    start_level_of(args, interface, veterans, film_bytes, None, progress)
}

pub(crate) fn start_network_level(
    args: &Args,
    interface: InterfaceConfig,
    film: Vec<u8>,
    role: mandrake_sim::net_game::NetRole,
) -> anyhow::Result<Startup> {
    start_network_level_with_progress(args, interface, film, role, None)
}

pub(crate) fn start_network_level_with_progress(
    args: &Args,
    interface: InterfaceConfig,
    film: Vec<u8>,
    role: mandrake_sim::net_game::NetRole,
    progress: Option<&LoadProgress>,
) -> anyhow::Result<Startup> {
    start_level_of(args, interface, &[], Some(film), Some(role), progress)
}

fn game_plugin_names(
    film: Option<Vec<String>>,
    plugin_args: &[String],
    enhancement_packs: &[(String, std::path::PathBuf)],
) -> Vec<String> {
    let named = plugin_args.iter().filter(|n| {
        enhancement_packs
            .iter()
            .all(|(e, _)| !e.trim().eq_ignore_ascii_case(n.trim()))
    });
    match film {
        Some(film) => {
            for name in named.filter(|n| !film.contains(n)) {
                warn!("--plugin {name:?} is ignored: the film names its plugins {film:?}");
            }
            film
        }
        None => named.cloned().collect(),
    }
}

fn explicit_enhancement_pack_names(
    enhancement_pack_args: &[String],
    plugin_args: &[String],
) -> Vec<String> {
    let mut names = enhancement_pack_args.to_vec();
    for plugin in plugin_args {
        let trimmed = plugin.trim();
        if !names
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
        {
            names.push(plugin.clone());
        }
    }
    names
}

#[cfg(test)]
fn resolve_plugins_and_enhancement_packs(
    archive: &Path,
    film: Option<Vec<String>>,
    plugin_args: &[String],
    selection: &crate::args::EnhancementPackSelection,
    want_packs: bool,
) -> (Vec<String>, Vec<(String, std::path::PathBuf)>) {
    resolve_plugins_and_enhancement_packs_with_config_dir(
        archive,
        None,
        film,
        plugin_args,
        selection,
        want_packs,
    )
}

fn resolve_plugins_and_enhancement_packs_with_config_dir(
    archive: &Path,
    config_dir: Option<&Path>,
    film: Option<Vec<String>>,
    plugin_args: &[String],
    selection: &crate::args::EnhancementPackSelection,
    want_packs: bool,
) -> (Vec<String>, Vec<(String, std::path::PathBuf)>) {
    match selection {
        crate::args::EnhancementPackSelection::None => {
            let type6_from_plugins = crate::map_load::enhancement_packs_with_config_dir(
                archive,
                config_dir,
                plugin_args,
                &[],
                false,
            );
            let film_plugin_names = game_plugin_names(film, plugin_args, &type6_from_plugins);
            (film_plugin_names, Vec::new())
        }
        crate::args::EnhancementPackSelection::Explicit(enhancement_pack_args) => {
            let explicit_names =
                explicit_enhancement_pack_names(enhancement_pack_args, plugin_args);
            let explicit_packs = crate::map_load::enhancement_packs_with_config_dir(
                archive,
                config_dir,
                &explicit_names,
                &[],
                false,
            );
            if want_packs {
                for wanted in enhancement_pack_args {
                    let trimmed = wanted.trim();
                    if !explicit_packs
                        .iter()
                        .any(|(found, _)| found.trim().eq_ignore_ascii_case(trimmed))
                    {
                        warn!("Enhancement pack {wanted:?} was not found in plugins/");
                    }
                }
            }
            let film_plugin_names = game_plugin_names(film, plugin_args, &explicit_packs);
            (film_plugin_names, explicit_packs)
        }
        crate::args::EnhancementPackSelection::Auto => {
            let explicit_packs = crate::map_load::enhancement_packs_with_config_dir(
                archive,
                config_dir,
                plugin_args,
                &[],
                false,
            );
            let film_plugin_names = game_plugin_names(film, plugin_args, &explicit_packs);
            let enhancement_packs = if !explicit_packs.is_empty() {
                explicit_packs
            } else if want_packs {
                let active: Vec<&str> = film_plugin_names.iter().map(String::as_str).collect();
                crate::map_load::enhancement_packs_with_config_dir(
                    archive,
                    config_dir,
                    &[],
                    &active,
                    true,
                )
            } else {
                Vec::new()
            };
            (film_plugin_names, enhancement_packs)
        }
    }
}

fn load_local_formation_definition(
    archive_path: &Path,
    explicit_names: &[String],
    choice: &mandrake_conf::AddonChoice,
    allow_local: bool,
) -> Option<mandrake_sim::formations::FormationDefinition> {
    let form = FourCC::new(*b"form");
    let info = FourCC::new(*b"info");
    if allow_local
        && matches!(choice, mandrake_conf::AddonChoice::Auto)
        && let Some(game_dir) = archive_path.parent().and_then(Path::parent)
        && let Some((name, data)) =
            mandrake_tag::tag_files::find_local_loose_tag(game_dir, "formations", form, info)
    {
        return match mandrake_sim::formations::FormationDefinition::from_tag(&data) {
            Some(def) => {
                info!("Loaded custom formation definition from local/formations '{name}'");
                Some(def)
            }
            None => {
                warn!(
                    "Ignoring formation tag in local/formations '{name}': expected at least 40 bytes, got {}",
                    data.len()
                );
                None
            }
        };
    }
    let (name, data) =
        crate::map_load::find_addon_tag(archive_path, explicit_names, choice, form, info)?;
    match mandrake_sim::formations::FormationDefinition::from_tag(&data) {
        Some(def) => {
            info!("Loaded custom formation definition from add-on '{name}'");
            Some(def)
        }
        None => {
            warn!(
                "Ignoring formation tag in add-on '{name}': expected at least 40 bytes, got {}",
                data.len()
            );
            None
        }
    }
}

fn player_name_text(raw: &[u8]) -> mandrake_session::Text {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    mandrake_session::Text(raw[..end].to_vec())
}

fn player_names_for_startup(
    film_bytes: Option<&[u8]>,
    sim: &Simulation,
) -> Vec<(mandrake_session::Text, mandrake_session::Text)> {
    if let Some(names) = film_bytes
        .and_then(|bytes| {
            mandrake_session::films::read_header(bytes)
                .or_else(|| mandrake_session::saves::read_header(bytes))
        })
        .map(mandrake_session::films::player_names)
    {
        return names;
    }
    if !sim.engine.players.names.is_empty() {
        return sim
            .engine
            .players
            .names
            .iter()
            .map(|raw| (player_name_text(raw), mandrake_session::Text(Vec::new())))
            .collect();
    }
    sim.game_setup
        .as_ref()
        .map(|setup| {
            setup
                .players
                .iter()
                .map(|p| {
                    (
                        player_name_text(&p.name),
                        mandrake_session::Text(Vec::new()),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn start_level_of(
    args: &Args,
    interface: InterfaceConfig,
    veterans: &[MonsterInitializer],
    film_bytes: Option<Vec<u8>>,
    network: Option<mandrake_sim::net_game::NetRole>,
    progress: Option<&LoadProgress>,
) -> anyhow::Result<Startup> {
    check_cancelled(progress)?;
    let replay_recording = if let Some(data) = &film_bytes {
        let rec = Recording::from_bytes(data)
            .map_err(|e| anyhow::anyhow!("Failed to parse replay file {:?}: {}", args.replay, e))?;
        info!(
            "Loaded replay recording: version {}, ticks: {}, initial seed: {}, mesh {}, plugins {:?}",
            rec.header.version,
            rec.tick_commands.len(),
            rec.header.initial_seed,
            rec.header.mesh_tag_id,
            rec.header
                .active_plugins
                .iter()
                .map(|p| &p.name)
                .collect::<Vec<_>>()
        );
        Some(rec)
    } else {
        None
    };
    let restore = replay_recording
        .as_ref()
        .filter(|r| r.header.is_saved_game())
        .map(|r| SavedGameStart {
            end_tick: r.header.end_tick,
            header: film_bytes
                .as_deref()
                .and_then(|b| mandrake_rec::saved_game::SavedGame::from_bytes(b).ok())
                .map(|s| s.header),
        });
    let interface =
        interface.for_game(replay_recording.is_some() && restore.is_none() && network.is_none());
    let want_detail = detail_textures_wanted(args);
    let want_hd_sprites = hd_sprites_wanted(args);
    let enhancement_selection = args.enhancement_pack_selection();
    let conf_path = crate::conf::to_read(args.conf.as_deref(), args.is_headless());
    let config_dir = crate::conf::presets::sidecar_config_dir(
        args.conf.as_deref(),
        conf_path.as_deref(),
        args.is_headless(),
    );
    let film_has_m3_virtual = replay_recording
        .as_ref()
        .is_some_and(|r| crate::m3_in_m2_adapter::has_m3_virtual_plugin(&r.header.active_plugins));
    let film_plugin_list = replay_recording.as_ref().map(|r| {
        r.header
            .active_plugins
            .iter()
            .filter(|p| !mandrake_m3_in_m2::is_m3_virtual_url(&p.url))
            .map(|p| p.name.clone())
            .collect::<Vec<_>>()
    });
    let (film_plugin_names, mut enhancement_packs) =
        resolve_plugins_and_enhancement_packs_with_config_dir(
            &args.archive,
            config_dir.as_deref(),
            film_plugin_list.clone(),
            &args.plugin,
            &enhancement_selection,
            want_detail || want_hd_sprites,
        );
    let plugins_dir = crate::conf::presets::myth2_plugins_dir(&args.archive);
    let film_plugin_hints: Vec<crate::conf::presets::ActivePlugin> = replay_recording
        .as_ref()
        .map(|r| {
            r.header
                .active_plugins
                .iter()
                .filter(|p| !mandrake_m3_in_m2::is_m3_virtual_url(&p.url))
                .map(|p| {
                    crate::conf::presets::ActivePlugin::new(
                        p.name.clone(),
                        (p.checksum != u32::MAX).then_some(p.checksum),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let film_active_plugins = crate::conf::presets::resolve_active_plugins_with_hints(
        &film_plugin_names,
        plugins_dir.as_deref(),
        &film_plugin_hints,
    );
    let film_plugins: Vec<&str> = film_plugin_names.iter().map(String::as_str).collect();
    let mesh_query = match &replay_recording {
        Some(r) => {
            let id = r.header.mesh_tag_id;
            if let Some(mesh) = &args.mesh
                && MeshQuery::from_arg(mesh).id != Some(id)
                && mesh != DEFAULT_MESH
            {
                warn!("--mesh {mesh} is ignored: the film plays mesh {id}");
            }
            MeshQuery::film(id)
        }
        None => MeshQuery::from_arg(
            args.play
                .as_deref()
                .or(args.mesh.as_deref())
                .unwrap_or(DEFAULT_MESH),
        ),
    };
    info!("Target mesh: {}", mesh_query);

    check_cancelled(progress)?;
    MODEL_ARCHIVES.get_or_init(|| open_model_archives(&args.archive));
    let metaserver = args.metaserver_plugin.as_deref();
    let include_local = args.include_local() && replay_recording.is_none() && network.is_none();
    let (
        LoadedMap {
            mut mesh_tag,
            mesh_name,
            mesh_data,
            mut terrain_texture,
            archive,
            large_archive,
            connectors,
            ambient_tag,
        },
        m3_map,
    ) = if film_has_m3_virtual || (args.experimental_m3_maps_enabled() && args.m3_map.is_some()) {
        let vfs = mandrake_common::game_vfs();
        let (overrides, _) = scenery::open_override_tag_files_with_metaserver(
            &args.archive,
            &film_plugins,
            metaserver,
            include_local,
        );
        let archive = TagArchive::open(vfs, &args.archive.to_string_lossy())
            .map_err(|e| anyhow::anyhow!("Myth II archive {}: {e}", args.archive.display()))?
            .with_overrides(overrides);
        let large_path = args
            .textures_archive
            .clone()
            .or_else(|| args.archive.parent().map(|d| d.join("large install")));
        let large_archive = large_path.and_then(|p| {
            crate::game_files::exists(&p)
                .then(|| TagArchive::open(vfs, &p.to_string_lossy()).ok())
                .flatten()
        });
        let m3 = if film_has_m3_virtual {
            let rec = replay_recording
                .as_ref()
                .expect("film_has_m3_virtual implies replay_recording");
            crate::m3_in_m2_adapter::load_m3_map_for_virtual_plugins(
                args.conf.as_deref(),
                args.m3_data.as_deref(),
                args.m3_balance.as_deref(),
                args.experimental_m3_maps_enabled(),
                rec.header.mesh_tag_id,
                &rec.header.active_plugins,
                network.is_some(),
                &archive,
            )?
            .expect("M3 virtual plugin must resolve to an M3 map")
        } else {
            let m3_query = args
                .m3_map
                .as_deref()
                .expect("checked args.m3_map.is_some()");
            crate::m3_in_m2_adapter::load_m3_map_for_cli(
                args.conf.as_deref(),
                args.m3_data.as_deref(),
                m3_query,
                args.m3_balance.as_deref(),
                &archive,
            )?
        };
        let loaded = LoadedMap {
            mesh_tag: m3.map.patched_m2_mesh.clone(),
            mesh_name: m3.map.mesh_name.clone(),
            mesh_data: m3.map.patched_m2_bytes.clone(),
            terrain_texture: None,
            archive,
            large_archive,
            connectors: MeshConnectorList::default(),
            ambient_tag: m3.map.m3_mesh.ambient_sound_tag,
        };
        (loaded, Some(m3))
    } else {
        let loaded = crate::map_load::load_mesh_and_texture_with_metaserver(
            &args.archive,
            args.textures_archive.as_deref(),
            &mesh_query,
            &film_plugins,
            metaserver,
            include_local,
        )?;
        (loaded, None)
    };
    if let Some(progress) = progress {
        progress.set_name(level_display_name(
            &archive,
            large_archive.as_ref(),
            &mesh_tag,
            &mesh_name,
        ));
        progress.set_fraction(8);
    }
    check_cancelled(progress)?;
    VIEW_BARS.init(
        || {
            crate::region_view::open_view_bars_with_metaserver(
                &args.archive,
                &film_plugins,
                interface.menu_art.plugin_name(),
                metaserver,
            )
        },
        interface.status_bar_visible,
        interface.control_bar,
    );
    let (water_candidate, lighting_candidate) = if m3_map.is_none() {
        let presets = crate::conf::presets::discover_presets(
            mandrake_tag::tfl::Game::Myth2,
            plugins_dir.as_deref(),
            config_dir.as_deref(),
            &film_active_plugins,
        );
        let lighting_active = args.lighting.unwrap_or_default() != crate::args::Lighting::Off;
        let (lighting_cfg, _, _) = crate::lighting::load_native_with_presets(
            args.conf.as_deref(),
            args.is_headless(),
            &presets,
        );
        let resolved_lighting_layer = lighting_cfg.resolved_map_layer_in(
            mandrake_tag::tfl::Game::Myth2,
            mesh_tag.mesh_id.as_str(),
            &mesh_name,
            &crate::lighting::flag_layer(args),
        );
        if lighting_active && resolved_lighting_layer.neutral_landscape_shading == Some(true) {
            crate::landscape_override::neutralize_landscape_shading(
                &mut mesh_tag.landscape_shading,
            );
        }
        let mesh_id_str = mesh_tag.mesh_id.as_str();
        let preset_has_water_map = presets
            .water
            .iter()
            .any(|layer| layer.has_map(mandrake_tag::tfl::Game::Myth2, mesh_id_str));
        let water_active = crate::args::water_on_with_preset(
            args.water,
            &args.water_maps,
            mesh_id_str,
            preset_has_water_map,
        );
        let water_info = crate::water_config::resolve_map_landscape_info(
            args.conf.as_deref(),
            args.is_headless(),
            mandrake_tag::tfl::Game::Myth2,
            mesh_id_str,
            &presets.water,
        );
        (
            water_active.then_some(water_info.landscape).flatten(),
            lighting_active
                .then_some(resolved_lighting_layer.landscape)
                .flatten(),
        )
    } else {
        (None, None)
    };
    let wants_tag_override = matches!(
        water_candidate,
        Some(crate::landscape_override::LandscapeSource::Tag(_))
    ) || matches!(
        lighting_candidate,
        Some(crate::landscape_override::LandscapeSource::Tag(_))
    );
    if wants_tag_override && !want_detail && !want_hd_sprites {
        enhancement_packs = resolve_plugins_and_enhancement_packs_with_config_dir(
            &args.archive,
            config_dir.as_deref(),
            film_plugin_list,
            &args.plugin,
            &enhancement_selection,
            true,
        )
        .1;
    }
    let opened_packs: Vec<std::sync::Arc<TagArchive>> =
        if want_detail || want_hd_sprites || wants_tag_override {
            let vfs = mandrake_common::game_vfs();
            enhancement_packs
                .iter()
                .filter_map(
                    |(name, p)| match TagArchive::open(vfs, &p.to_string_lossy()) {
                        Ok(a) => {
                            info!("Loaded enhancement pack '{name}'");
                            Some(std::sync::Arc::new(a))
                        }
                        Err(e) => {
                            warn!("Enhancement pack {}: {e}", p.display());
                            None
                        }
                    },
                )
                .collect()
        } else {
            Vec::new()
        };
    let (water_color_texture, water_landscape_swapped) =
        if water_candidate.is_some() || lighting_candidate.is_some() {
            let landscape_search: Vec<&TagArchive> = opened_packs
                .iter()
                .map(|a| a.as_ref())
                .chain(std::iter::once(&archive))
                .chain(MODEL_ARCHIVES.get().into_iter().flatten())
                .chain(large_archive.as_ref())
                .collect();
            let resolved = crate::landscape_override::resolve_effective_landscape(
                &mesh_name,
                mesh_tag.submesh_w,
                mesh_tag.submesh_h,
                terrain_texture,
                water_candidate.as_ref(),
                lighting_candidate.as_ref(),
                &landscape_search,
            );
            terrain_texture = resolved.texture;
            (resolved.water_color_texture, resolved.water_swapped)
        } else {
            (None, false)
        };
    let defer_detail = want_detail && !args.is_headless() && args.async_streaming_enabled();
    let landscape_detail = (want_detail && !defer_detail)
        .then(|| {
            let search: Vec<&TagArchive> = opened_packs
                .iter()
                .map(|a| a.as_ref())
                .chain(std::iter::once(&archive))
                .chain(large_archive.as_ref())
                .collect();
            crate::map_load::load_landscape_detail(&search, &mesh_tag)
        })
        .flatten();
    let detail_packs = if defer_detail {
        opened_packs.clone()
    } else {
        Vec::new()
    };
    let hd_sprite_packs = if want_hd_sprites {
        opened_packs
    } else {
        Vec::new()
    };

    info!(
        "Loaded mesh '{}' (id: {}): dimensions {}x{} (submeshes: {}x{}), total cells: {}, markers: {}, palettes: {}",
        mesh_name,
        mesh_tag.mesh_id,
        mesh_tag.cell_width,
        mesh_tag.cell_height,
        mesh_tag.submesh_w,
        mesh_tag.submesh_h,
        mesh_tag.cells.len(),
        mesh_tag.markers.len(),
        mesh_tag.palettes.len()
    );

    if let Some(tex) = &terrain_texture {
        info!(
            "Associated landscape texture ready: {}x{} RGBA",
            tex.width, tex.height
        );
    } else {
        warn!("No landscape texture found; rendering with untextured fallback pipeline");
    }

    check_cancelled(progress)?;
    let mut game = {
        let film_params = film_bytes.as_deref().and_then(GameParameters::from_film);
        if film_bytes.is_some() && args.seed.is_some() {
            warn!("--seed is ignored with a film: the film's seed starts its game");
        }
        let fallback: Vec<&TagArchive> = large_archive
            .iter()
            .chain(std::iter::once(&archive))
            .collect();
        let mesh_override = m3_map.as_ref().map(|m| m.map.patched_m2_bytes.as_slice());
        if let (Some(role), Some(film)) = (network, film_bytes.as_deref()) {
            let mut sim = Simulation::network_game(film, role)
                .map_err(|e| anyhow::anyhow!("the network game's start: {e}"))?;
            sim.carried_initializers
                .clone_from(&args.carried_initializers);
            scenery::client_game_on_with_mesh_override(
                sim,
                &args.archive,
                &film_plugins,
                metaserver,
                &fallback,
                mesh_tag.mesh_id,
                &mesh_tag,
                mesh_override,
                film_params.unwrap_or(GameParameters::COMMAND_LINE),
                !args.no_units,
                false,
            )
        } else if args.play.is_some() {
            let (sim, params) = solo_simulation(args, mesh_tag.mesh_id.0, veterans)?;
            scenery::client_game_on_with_mesh_override(
                sim,
                &args.archive,
                &film_plugins,
                metaserver,
                &fallback,
                mesh_tag.mesh_id,
                &mesh_tag,
                mesh_override,
                params,
                !args.no_units,
                include_local,
            )
        } else if mesh_override.is_some() {
            let sim = match film_bytes.as_deref().map(Simulation::from_film) {
                Some(Ok(sim)) => sim,
                Some(Err(e)) => {
                    warn!("Film not readable for the simulation ({e}); starting the -mesh game");
                    Simulation::command_line_game(args.seed.unwrap_or(scenery::DEFAULT_GAME_SEED))
                }
                None => {
                    Simulation::command_line_game(args.seed.unwrap_or(scenery::DEFAULT_GAME_SEED))
                }
            };
            scenery::client_game_on_with_mesh_override(
                sim,
                &args.archive,
                &film_plugins,
                metaserver,
                &fallback,
                mesh_tag.mesh_id,
                &mesh_tag,
                mesh_override,
                film_params.unwrap_or(GameParameters::COMMAND_LINE),
                !args.no_units,
                include_local,
            )
        } else {
            scenery::client_game_with_metaserver(
                &args.archive,
                &film_plugins,
                metaserver,
                &fallback,
                mesh_tag.mesh_id,
                &mesh_tag,
                scenery::GameStart {
                    film: film_bytes.as_deref(),
                    seed: args.seed.unwrap_or(scenery::DEFAULT_GAME_SEED),
                    params: film_params.unwrap_or(GameParameters::COMMAND_LINE),
                },
                !args.no_units,
                include_local,
            )
        }
    };
    let start_teams = StartTeams::of(&game.sim);
    let initial_camera = initial_camera_for(&mesh_tag, args, &start_teams);
    let start_state = start_observer_state(&mesh_tag, args, &start_teams);
    if args.play.is_some() || network.is_some() {
        game.sim.halt_on_stop = true;
    }
    if replay_recording.is_none() || network.is_some() {
        let explicit_pack_names = args.explicit_enhancement_pack_names();
        let explicit_addon_names =
            explicit_enhancement_pack_names(&explicit_pack_names, &args.plugin);
        game.sim.local_formation_definition = load_local_formation_definition(
            &args.archive,
            &explicit_addon_names,
            &args.formation_addon,
            args.include_local(),
        );
    }
    info!(
        "Initialized simulation: {} unit entities ({} map-load monsters, {} on the placeholder \
         locomotion), engine model {}",
        game.sim.units.len(),
        game.monsters.as_ref().map_or(0, Vec::len),
        game.movement.as_ref().map_or(0, |m| m.missing.len()),
        match &game.sim.engine_stop {
            Some(e) if e.site == mandrake_sim::draw_site::NO_ENGINE_MAP => {
                format!("off ({})", e.reason)
            }
            None => "running".to_string(),
            Some(e) => format!("stopped at load ({e})"),
        }
    );
    check_cancelled(progress)?;
    {
        let opened = std::mem::take(&mut game.opened_archives);
        let archives: Vec<&TagArchive> = if opened.is_empty() {
            large_archive
                .iter()
                .chain(std::iter::once(&archive))
                .collect()
        } else {
            opened.iter().collect()
        };
        let mut archetypes: Vec<FourCC> = Vec::new();
        let mut push_archetype = |tag: FourCC| {
            if !archetypes.contains(&tag) {
                archetypes.push(tag);
            }
        };
        for u in game.sim.units.values() {
            push_archetype(u.archetype);
        }
        if let Some(monsters) = game.monsters.as_deref() {
            for m in monsters {
                let unit = game.sim.engine.combat(m.index).unit.0;
                if unit != 0 {
                    push_archetype(FourCC::new(unit.to_be_bytes()));
                }
            }
        }
        for palette in mesh_tag.palettes.iter().filter(|p| p.marker_type == 3) {
            push_archetype(palette.tag_id);
        }
        let defs = mandrake_sim::CombatDefinitions::load(&archives, archetypes);
        info!(
            "Combat definitions: {} unit archetype(s), {} projectile(s), {} projectile group(s)",
            defs.monsters.len(),
            defs.projectiles.len(),
            defs.groups.len()
        );
        game.sim.set_combat_definitions(defs);
    }

    check_cancelled(progress)?;
    let interface_colors = crate::interface_setup::load_interface_colors_with_metaserver(
        &args.archive,
        &[Some(&archive), large_archive.as_ref()],
        &film_plugins,
        interface.menu_art.plugin_name(),
        metaserver,
    );
    let interface_collection = args
        .archive
        .parent()
        .and_then(Path::parent)
        .and_then(|dir| {
            move_marker::load_interface_collection_with_options(
                dir,
                &film_plugins,
                interface.menu_art.plugin_name(),
                metaserver,
            )
        });

    let mut scenery_objects = std::mem::take(&mut game.scenery);
    let engine_idle = unit_anim::EngineIdleModel::new(&game.sim);
    let map_load_seed = game.rng_at_start;
    let sim = game.sim;
    let film_names = player_names_for_startup(film_bytes.as_deref(), &sim);
    {
        let archives: Vec<&TagArchive> = large_archive
            .iter()
            .chain(std::iter::once(&archive))
            .collect();
        scenery_objects.media = Some(std::sync::Arc::new(media::MapMedia::load(
            &mesh_data, &mesh_tag, &archives,
        )));
    }

    check_cancelled(progress)?;
    if let Some(progress) = progress {
        progress.set_fraction(20);
    }
    let replay_recording = replay_recording.filter(|_| restore.is_none() && network.is_none());
    Ok(Startup {
        interface,
        mesh_tag,
        mesh_name,
        mesh_data,
        terrain_texture,
        water_color_texture,
        water_landscape_swapped,
        landscape_detail,
        detail_packs,
        hd_sprite_packs,
        archive,
        large_archive,
        connectors,
        ambient_tag,
        replay_recording,
        restore,
        film_plugin_names,
        film_active_plugins,
        film_names,
        initial_camera,
        start_state,
        interface_colors,
        interface_collection,
        scenery_objects,
        engine_idle,
        map_load_seed,
        sim,
        m3_map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use mandrake_sim::statistics::PermanentRanking;

    #[test]
    fn a_films_plugins_are_its_own() {
        let flags = [
            "Patch 1.8.5 Maps".to_owned(),
            "Patch 1.8.5 Unity".to_owned(),
        ];
        assert!(game_plugin_names(Some(vec![]), &flags, &[]).is_empty());
        let mdl = vec!["Morte Della Luna 1.0".to_owned()];
        assert_eq!(
            game_plugin_names(Some(mdl.clone()), &mdl, &[]),
            mdl,
            "no double"
        );
        assert_eq!(game_plugin_names(None, &flags, &[]), flags);
        let pack = (
            "Magma - HD Megapack 1of2".to_owned(),
            std::path::PathBuf::new(),
        );
        let with_pack = [pack.0.clone(), flags[0].clone()];
        assert_eq!(
            game_plugin_names(None, &with_pack, std::slice::from_ref(&pack)),
            flags[..1]
        );
    }

    #[test]
    fn enhancement_packs_auto_discover_and_explicit_precedence() {
        let root =
            std::env::temp_dir().join(format!("m2-enhancement-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();

        let write_mono = |name: &str, header_type: i16| {
            let mut buf = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
            buf[0..2].copy_from_slice(&header_type.to_be_bytes());
            let path = plugins_dir.join(name);
            std::fs::write(&path, buf).unwrap();
            path
        };

        let pack_b = write_mono("Pack B", 6);
        let pack_a = write_mono("Pack A", 6);
        let _game_plugin = write_mono("Game Mod", 2);

        assert!(
            crate::map_load::enhancement_packs(&archive, &[], false).is_empty(),
            "off by default when auto_discover is false"
        );
        assert!(
            crate::map_load::enhancement_packs(&archive, &["Game Mod".to_owned()], false)
                .is_empty(),
            "non-enhancement plugin is not returned"
        );

        let auto = crate::map_load::enhancement_packs(&archive, &[], true);
        assert_eq!(
            auto,
            vec![
                ("Pack A".to_owned(), pack_a.clone()),
                ("Pack B".to_owned(), pack_b.clone()),
            ],
            "auto-discovers all TYPE_ENHANCEMENT packs sorted deterministically"
        );
        assert!(
            game_plugin_names(None, &[], &auto).is_empty(),
            "auto-discovered enhancement packs never enter the simulation plugin list"
        );

        let game_only = vec!["Game Mod".to_owned()];
        let auto_with_game = crate::map_load::enhancement_packs(&archive, &game_only, true);
        assert_eq!(auto_with_game, auto);
        assert_eq!(
            game_plugin_names(None, &game_only, &auto_with_game),
            game_only,
            "game plugins stay in the simulation list while enhancement packs stay out"
        );

        let explicit_args = vec!["pack b".to_owned(), "Game Mod".to_owned()];
        let explicit = crate::map_load::enhancement_packs(&archive, &explicit_args, true);
        assert_eq!(
            explicit,
            vec![("pack b".to_owned(), pack_b.clone())],
            "explicit --plugin enhancement pack takes precedence over auto-discovery"
        );
        assert_eq!(
            game_plugin_names(None, &explicit_args, &explicit),
            game_only,
            "explicit enhancement pack is stripped from the simulation plugin list"
        );

        let reversed_args = vec!["Pack B".to_owned(), "Pack A".to_owned()];
        let reversed = crate::map_load::enhancement_packs(&archive, &reversed_args, true);
        assert_eq!(
            reversed,
            vec![("Pack B".to_owned(), pack_b), ("Pack A".to_owned(), pack_a),],
            "explicit --plugin order is preserved"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_plugins_and_enhancement_packs_combines_cli_and_ranks_for_film_plugins() {
        let root = std::env::temp_dir().join(format!("m2-resolve-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();

        let write_mono = |name: &str, header_type: i16| {
            let mut buf = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
            buf[0..2].copy_from_slice(&header_type.to_be_bytes());
            let path = plugins_dir.join(name);
            std::fs::write(&path, buf).unwrap();
            path
        };

        let _mod_data = write_mono("Might & Magic - DATA", 2);
        let mod_detail = write_mono("Might & Magic - Detail Textures", 6);
        let magma_detail = write_mono("Magma - Detail Texture Megapack", 6);
        let magma_hd = write_mono("Magma - HD Megapack 2of2", 6);

        let (game_plugins, packs) = resolve_plugins_and_enhancement_packs(
            &archive,
            Some(vec!["Might & Magic - DATA".to_owned()]),
            &[],
            &crate::args::EnhancementPackSelection::Auto,
            true,
        );
        assert_eq!(game_plugins, vec!["Might & Magic - DATA"]);
        assert_eq!(
            packs,
            vec![
                (
                    "Might & Magic - Detail Textures".to_owned(),
                    mod_detail.clone()
                ),
                (
                    "Magma - Detail Texture Megapack".to_owned(),
                    magma_detail.clone()
                ),
                ("Magma - HD Megapack 2of2".to_owned(), magma_hd.clone()),
            ]
        );

        let (game_plugins_none, packs_none) = resolve_plugins_and_enhancement_packs(
            &archive,
            Some(vec!["Might & Magic - DATA".to_owned()]),
            &[],
            &crate::args::EnhancementPackSelection::None,
            true,
        );
        assert_eq!(game_plugins_none, vec!["Might & Magic - DATA"]);
        assert!(packs_none.is_empty());

        let (game_plugins, packs) = resolve_plugins_and_enhancement_packs(
            &archive,
            None,
            &[
                "Might & Magic - DATA".to_owned(),
                "Magma - HD Megapack 2of2".to_owned(),
            ],
            &crate::args::EnhancementPackSelection::Explicit(vec![
                "Magma - Detail Texture Megapack".to_owned(),
            ]),
            true,
        );
        assert_eq!(game_plugins, vec!["Might & Magic - DATA"]);
        assert_eq!(
            packs,
            vec![
                ("Magma - Detail Texture Megapack".to_owned(), magma_detail),
                ("Magma - HD Megapack 2of2".to_owned(), magma_hd),
            ]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn solo_simulation_sets_carried_initializers_and_rankings() {
        let mut args = Args::try_parse_from(["mandrake", "--play", "l1"]).unwrap();
        let ranking = PermanentRanking {
            player: 0,
            id: 1,
            points: 12345,
            ..Default::default()
        };
        args.carried_rankings = vec![ranking];

        let veteran = MonsterInitializer {
            player_id: 0,
            unit_tag: FourCC(*b"mysm"),
            monster_tag: FourCC(*b"mysn"),
            experience: 5,
            field_8f_plus_one: 2,
            permutation: 1,
            name_index: 0,
            name: "Veteran".to_string(),
        };

        let (sim, _) = solo_simulation(&args, *b"le3e", std::slice::from_ref(&veteran)).unwrap();
        assert_eq!(sim.carried_initializers, vec![veteran.clone()]);
        assert_eq!(sim.carried_rankings, vec![ranking]);

        args.carried_initializers = vec![veteran.clone()];
        let (sim2, _) = solo_simulation(&args, *b"le3e", &[]).unwrap();
        assert_eq!(sim2.carried_initializers, vec![veteran]);
        assert_eq!(sim2.carried_rankings, vec![ranking]);
    }

    #[test]
    fn load_local_formation_definition_parses_type6_plugin_and_rejects_short_payload() {
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        let root = std::env::temp_dir().join(format!("m2-local-form-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();

        let write_form_addon = |file: &str, version: u16, payload: &[u8]| {
            let tag_offset = (SBMonoHeader::SIZE + SBTagHeader::SIZE) as u32;
            let total_size = tag_offset + payload.len() as u32;
            let mono = SBMonoHeader {
                r#type: mandrake_tag::tag_files::TYPE_ADDON,
                version,
                name: encode_c_string::<32>(file),
                description: [0; 64],
                entry_tag_count: 0,
                tag_list_count: 1,
                checksum: [0xaa, 0xbb, 0xcc, 0xdd],
                flags: 0,
                size: total_size,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: SBMonoHeader::SIG_DNG2,
            };
            let tag = SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string::<32>("internal formations"),
                tag_type: FourCC::new(*b"form"),
                tag_id: FourCC::new(*b"info"),
                tag_data_offset: tag_offset as i32,
                tag_data_size: payload.len() as i32,
                user_data: u32::MAX,
                version: 1,
                destination: 0,
                owner_index: -1,
                signature: SBTagHeader::SIGNATURE,
            };
            let mut bytes = Vec::with_capacity(total_size as usize);
            mono.write(&mut bytes).unwrap();
            tag.write(&mut bytes).unwrap();
            bytes.extend_from_slice(payload);
            std::fs::write(plugins_dir.join(file), bytes).unwrap();
        };

        assert_eq!(
            load_local_formation_definition(&archive, &[], &mandrake_conf::AddonChoice::Auto, true),
            None
        );

        let asmo_bytes: [u8; 40] = [
            0x00, 0x1e, 0x01, 0x33, 0x00, 0x08, 0x02, 0x66, 0x00, 0x08, 0x04, 0x00, 0x00, 0x1e,
            0x06, 0x00, 0x01, 0x00, 0x04, 0x00, 0x01, 0x80, 0x06, 0x00, 0x01, 0x9a, 0x40, 0x00,
            0x80, 0x00, 0x03, 0x00, 0x01, 0xcd, 0x01, 0xcd, 0x01, 0x9a, 0x00, 0x00,
        ];
        write_form_addon("Asmo's Competitive Formations", 100, &asmo_bytes);
        let loaded =
            load_local_formation_definition(&archive, &[], &mandrake_conf::AddonChoice::Auto, true)
                .expect("asmo formation loaded");
        assert_eq!(
            loaded,
            mandrake_sim::formations::FormationDefinition::from_tag(&asmo_bytes).unwrap()
        );
        assert_ne!(
            loaded,
            mandrake_sim::formations::FormationDefinition::STATIC_DEFAULT
        );
        assert_eq!(
            load_local_formation_definition(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                true,
            ),
            None
        );

        write_form_addon("Broken Formation Addon", 200, &[0u8; 12]);
        assert_eq!(
            load_local_formation_definition(&archive, &[], &mandrake_conf::AddonChoice::Auto, true),
            None
        );
        assert_eq!(
            load_local_formation_definition(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Named("Asmo's Competitive Formations".to_owned()),
                true,
            ),
            Some(loaded)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_local_formation_definition_prefers_local_folder_and_respects_choice() {
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        let root = std::env::temp_dir().join(format!("m2-local-dir-form-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        let local_form_dir = root.join("Local/Formations");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&local_form_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();

        let plugin_bytes: [u8; 40] = [
            0x00, 0x1e, 0x01, 0x33, 0x00, 0x08, 0x02, 0x66, 0x00, 0x08, 0x04, 0x00, 0x00, 0x1e,
            0x06, 0x00, 0x01, 0x00, 0x04, 0x00, 0x01, 0x80, 0x06, 0x00, 0x01, 0x9a, 0x40, 0x00,
            0x80, 0x00, 0x03, 0x00, 0x01, 0xcd, 0x01, 0xcd, 0x01, 0x9a, 0x00, 0x00,
        ];
        let mut local_bytes = plugin_bytes;
        local_bytes[0..2].copy_from_slice(&0x0024u16.to_be_bytes());

        let tag_offset = (SBMonoHeader::SIZE + SBTagHeader::SIZE) as u32;
        let total_size = tag_offset + plugin_bytes.len() as u32;
        let mono = SBMonoHeader {
            r#type: mandrake_tag::tag_files::TYPE_ADDON,
            version: 100,
            name: encode_c_string::<32>("Plugin Formations"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: [0x11, 0x22, 0x33, 0x44],
            flags: 0,
            size: total_size,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let plugin_tag = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>("internal formations"),
            tag_type: FourCC::new(*b"form"),
            tag_id: FourCC::new(*b"info"),
            tag_data_offset: tag_offset as i32,
            tag_data_size: plugin_bytes.len() as i32,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        };
        let mut addon_raw = Vec::with_capacity(total_size as usize);
        mono.write(&mut addon_raw).unwrap();
        plugin_tag.write(&mut addon_raw).unwrap();
        addon_raw.extend_from_slice(&plugin_bytes);
        std::fs::write(plugins_dir.join("Plugin Formations"), addon_raw).unwrap();

        let write_loose = |file: &str, payload: &[u8]| {
            let tag = SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string::<32>("internal formations"),
                tag_type: FourCC::new(*b"form"),
                tag_id: FourCC::new(*b"info"),
                tag_data_offset: SBTagHeader::SIZE as i32,
                tag_data_size: payload.len() as i32,
                user_data: u32::MAX,
                version: 1,
                destination: 0,
                owner_index: -1,
                signature: SBTagHeader::SIGNATURE,
            };
            let mut raw = Vec::with_capacity(SBTagHeader::SIZE + payload.len());
            tag.write(&mut raw).unwrap();
            raw.extend_from_slice(payload);
            std::fs::write(local_form_dir.join(file), raw).unwrap();
        };

        std::fs::write(local_form_dir.join("notes.txt"), b"stray file").unwrap();
        write_loose("custom", &local_bytes);

        let expected_local =
            mandrake_sim::formations::FormationDefinition::from_tag(&local_bytes).unwrap();
        let expected_plugin =
            mandrake_sim::formations::FormationDefinition::from_tag(&plugin_bytes).unwrap();

        assert_eq!(
            load_local_formation_definition(&archive, &[], &mandrake_conf::AddonChoice::Auto, true),
            Some(expected_local)
        );
        assert_eq!(
            load_local_formation_definition(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                false,
            ),
            Some(expected_plugin)
        );
        assert_eq!(
            load_local_formation_definition(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                true,
            ),
            None
        );
        assert_eq!(
            load_local_formation_definition(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Named("Plugin Formations".to_owned()),
                true,
            ),
            Some(expected_plugin)
        );

        write_loose("custom", &[0u8; 12]);
        assert_eq!(
            load_local_formation_definition(&archive, &[], &mandrake_conf::AddonChoice::Auto, true),
            None
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn myth2_local_archive_overrides_foundation_and_plugins_when_enabled() {
        use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        let root = std::env::temp_dir().join(format!("m2-local-override-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        let local_text_dir = root.join("local/text");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&local_text_dir).unwrap();

        let make_mono_tag = |name: &str, group: [u8; 4], id: [u8; 4], payload: &[u8]| MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string::<32>(name),
                tag_type: FourCC::new(group),
                tag_id: FourCC::new(id),
                tag_data_offset: 0,
                tag_data_size: payload.len() as i32,
                user_data: u32::MAX,
                version: 1,
                destination: 0,
                owner_index: -1,
                signature: SBTagHeader::SIGNATURE,
            },
            data: payload.to_vec(),
        };

        let base_bytes = write_monolith(
            &SBMonoHeader {
                r#type: 3,
                version: 0,
                name: encode_c_string::<32>("small install"),
                description: [0; 64],
                entry_tag_count: 0,
                tag_list_count: 1,
                checksum: [1, 2, 3, 4],
                flags: 0,
                size: 0,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: SBMonoHeader::SIG_MTH2,
            },
            &[],
            &[make_mono_tag("note", *b"text", *b"note", b"foundation")],
        )
        .unwrap();
        let archive_path = tags_dir.join("small install");
        std::fs::write(&archive_path, base_bytes).unwrap();

        let plugin_bytes = write_monolith(
            &SBMonoHeader {
                r#type: mandrake_tag::tag_files::TYPE_PLUGIN,
                version: 1,
                name: encode_c_string::<32>("TestMod"),
                description: [0; 64],
                entry_tag_count: 0,
                tag_list_count: 1,
                checksum: [5, 6, 7, 8],
                flags: 0,
                size: 0,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: SBMonoHeader::SIG_DNG2,
            },
            &[],
            &[make_mono_tag("note", *b"text", *b"note", b"plugin")],
        )
        .unwrap();
        std::fs::write(plugins_dir.join("TestMod"), plugin_bytes).unwrap();

        let loose_payload = b"local override";
        let loose_hdr = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>("note"),
            tag_type: FourCC::new(*b"text"),
            tag_id: FourCC::new(*b"note"),
            tag_data_offset: SBTagHeader::SIZE as i32,
            tag_data_size: loose_payload.len() as i32,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        };
        let mut loose_bytes = Vec::new();
        loose_hdr.write(&mut loose_bytes).unwrap();
        loose_bytes.extend_from_slice(loose_payload);
        std::fs::write(local_text_dir.join("note"), loose_bytes).unwrap();

        let (sp_archive, _) = crate::map_load::open_archive_role_with_metaserver(
            &archive_path,
            &archive_path,
            &["TestMod"],
            None,
            true,
        )
        .unwrap();
        let sp_entry = sp_archive
            .find_tag_by_id(FourCC::new(*b"text"), FourCC::new(*b"note"))
            .unwrap();
        assert_eq!(
            sp_archive.get_tag_data(sp_entry).unwrap(),
            b"local override"
        );

        let (mp_or_replay_archive, _) = crate::map_load::open_archive_role_with_metaserver(
            &archive_path,
            &archive_path,
            &["TestMod"],
            None,
            false,
        )
        .unwrap();
        let mp_entry = mp_or_replay_archive
            .find_tag_by_id(FourCC::new(*b"text"), FourCC::new(*b"note"))
            .unwrap();
        assert_eq!(
            mp_or_replay_archive.get_tag_data(mp_entry).unwrap(),
            b"plugin"
        );

        let sp_engine = scenery::open_engine_tag_files(&archive_path, &["TestMod"], None, true);
        let sp_refs: Vec<&TagArchive> = sp_engine.iter().collect();
        let sp_lookup = scenery::tag_lookup(&sp_refs);
        assert_eq!(
            sp_lookup(*b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"local override".as_slice())
        );

        let mp_engine = scenery::open_engine_tag_files(&archive_path, &["TestMod"], None, false);
        let mp_refs: Vec<&TagArchive> = mp_engine.iter().collect();
        let mp_lookup = scenery::tag_lookup(&mp_refs);
        assert_eq!(
            mp_lookup(*b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"plugin".as_slice())
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn solo_startup_populates_default_player_names() {
        let solo_sim = Simulation::solo_game(SoloGame {
            seed: 1,
            difficulty: 0,
            options: mandrake_sim::players::NEW_GAME_OPTIONS,
        });
        let expected = vec![
            (
                mandrake_session::Text(b"Light".to_vec()),
                mandrake_session::Text(Vec::new()),
            ),
            (
                mandrake_session::Text(b"Dark".to_vec()),
                mandrake_session::Text(Vec::new()),
            ),
            (
                mandrake_session::Text(b"Neutral".to_vec()),
                mandrake_session::Text(Vec::new()),
            ),
        ];
        assert_eq!(player_names_for_startup(None, &solo_sim), expected);

        let cli_sim = Simulation::command_line_game(1);
        assert_eq!(player_names_for_startup(None, &cli_sim), expected);

        let mut loaded_sim = Simulation::solo_game(SoloGame {
            seed: 1,
            difficulty: 0,
            options: mandrake_sim::players::NEW_GAME_OPTIONS,
        });
        let mut setup = loaded_sim.game_setup.clone().unwrap();
        let (mut r, mut sites) = (
            mandrake_math::BungieRng::new(1),
            mandrake_sim::engine_rng::SiteCounts::default(),
        );
        let mut rng = mandrake_sim::engine_rng::EngineRng {
            rng: &mut r,
            sites: &mut sites,
        };
        loaded_sim.engine.players =
            mandrake_sim::players::initialize_players(&mut setup, 3, (0, 0), 0x73c, &mut rng)
                .unwrap();
        assert_eq!(player_names_for_startup(None, &loaded_sim), expected);
    }

    #[test]
    fn film_header_names_take_precedence_over_sim_players() {
        let sim = Simulation::solo_game(SoloGame {
            seed: 1,
            difficulty: 0,
            options: mandrake_sim::players::NEW_GAME_OPTIONS,
        });
        for tag in [*b"reco", *b"save"] {
            let mut file = vec![0u8; 64 + mandrake_session::films::HEADER_SIZE];
            file[36..40].copy_from_slice(&tag);
            file[44..48].copy_from_slice(&64i32.to_be_bytes());
            let d = 64 + 0x24;
            file[d + 0x24..d + 0x28].copy_from_slice(&0x889i32.to_be_bytes());
            file[d + 0x22c..d + 0x22e].copy_from_slice(&1i16.to_be_bytes());
            let e = d + 0x230;
            file[e + 0x2c..e + 0x2c + 5].copy_from_slice(b"Alice");
            file[e + 0x4c..e + 0x4c + 7].copy_from_slice(b"Knights");

            assert_eq!(
                player_names_for_startup(Some(&file), &sim),
                vec![(
                    mandrake_session::Text(b"Alice".to_vec()),
                    mandrake_session::Text(b"Knights".to_vec()),
                )]
            );
        }
    }

    #[test]
    fn load_progress_cancel_aborts_start_level_before_io() {
        let args = Args::try_parse_from([
            "mandrake",
            "--archive",
            "/nonexistent/tags/small install",
            "--play",
            "le3e",
        ])
        .unwrap();
        let progress = LoadProgress::default();
        assert!(!progress.is_cancelled());
        progress.cancel();
        assert!(progress.is_cancelled());
        let err = start_level_with_progress(
            &args,
            crate::interface_config::InterfaceConfig::defaults(),
            &[],
            Some(&progress),
        )
        .err()
        .expect("cancelled load must fail immediately");
        assert!(err.to_string().contains(LOAD_CANCELLED_MSG), "{err}");
    }
}
