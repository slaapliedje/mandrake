use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_m3_render::M3ModelRenderer;
use mandrake_m3_sim::M3Sim;
use mandrake_rec::m3::{M3MonsterInitializer, M3Recording};
use mandrake_render::PointLight;
use mandrake_tag::m3::{
    GlliTag, LoliTag, M3MeshTag, M3MonsterVisuals, M3SceneryTag, M3TagFiles, M3UnitTag,
    m3_entry_tag_display_name, m3_entry_tags, m3_tag_files, m3_tag_files_with_plugins,
    open_m3_tag_files,
};
use mandrake_tag::{ObjectDefinition, TagArchive};
use mandrake_view::camera::{Camera, ObserverController, ObserverLimits};
use mandrake_view::m3::{M3GlobalLight, M3LocalLightParams, m3_model_matrix_angles};
use tracing::{info, warn};

use crate::args::Args;
use crate::clock::{SystemTime, UNIX_EPOCH};

use super::effects::{LpgrChainInfo, RawLpgrEmitter, mons_ambient_lpgr_tag, walk_lpgr_chain};
use super::skmd::{BoneEffectTag, CachedSkmd, PlacedModel, load_skmd_gpu, transform_point};

pub(super) const MARKER_TYPE_SCENERY: i16 = 1;
pub(super) const MARKER_TYPE_UNIT: i16 = 3;
pub(super) const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
pub(crate) struct M3Map {
    pub(super) archive: TagArchive,
    pub(super) mesh: M3MeshTag,
    pub(super) mesh_name: String,
    pub(super) light: M3GlobalLight,
    pub(super) film: Option<M3Recording>,
    pub(super) game_dir: PathBuf,
}

pub(super) fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC::new(*group), id)?;
    archive.get_tag_data(entry).ok()
}

pub(super) fn resolve_m3_film(path: &Path, game_dir: &Path) -> PathBuf {
    if path.is_absolute() || path.exists() {
        return path.to_path_buf();
    }
    game_dir.join("recordings").join(path)
}

fn open_m3_tags_for_client(
    game_dir: &Path,
    plugins: &[&str],
    include_local: bool,
) -> anyhow::Result<(TagArchive, M3TagFiles)> {
    let files = m3_tag_files_with_plugins(game_dir, plugins);
    if !files.missing_plugins.is_empty() {
        warn!(
            "Myth III plugins not installed: {}",
            files.missing_plugins.join(", ")
        );
    }
    let archive = open_m3_tag_files(game_dir, &files, include_local)
        .map_err(|e| anyhow::anyhow!("Myth III tags in {}: {e}", game_dir.display()))?;
    Ok((archive, files))
}

fn missing_plugins_suffix(missing: &[String]) -> String {
    if missing.is_empty() {
        String::new()
    } else {
        format!(" (plugins not installed: {})", missing.join(", "))
    }
}

fn find_mesh_entry_by_entry_tag<'a>(
    archive: &'a TagArchive,
    paths: &[PathBuf],
    query: &str,
) -> Option<&'a mandrake_tag::TagEntry> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let mesh = FourCC::new(*b"mesh");
    for entry_tag in m3_entry_tags(paths) {
        let display = m3_entry_tag_display_name(&entry_tag).to_lowercase();
        let internal = entry_tag.internal_name_as_str().to_lowercase();
        if (display.contains(&needle) || internal.contains(&needle))
            && let Some(tag) = archive.find_tag_by_id(mesh, entry_tag.tag_id)
        {
            return Some(tag);
        }
    }
    None
}

fn first_plugin_entry_mesh<'a>(
    archive: &'a TagArchive,
    game_dir: &Path,
    files: &M3TagFiles,
) -> Option<&'a mandrake_tag::TagEntry> {
    let base_count = m3_tag_files(game_dir).len();
    let plugin_paths = files.paths.get(base_count..)?;
    let mesh = FourCC::new(*b"mesh");
    for entry_tag in m3_entry_tags(plugin_paths) {
        if let Some(tag) = archive.find_tag_by_id(mesh, entry_tag.tag_id) {
            return Some(tag);
        }
    }
    None
}

pub(super) fn load_m3_map_by_id_with_options(
    game_dir: &Path,
    mesh_id: FourCC,
    plugins: &[String],
    include_local: bool,
) -> anyhow::Result<M3Map> {
    let plugin_refs: Vec<&str> = plugins.iter().map(String::as_str).collect();
    let (archive, files) = open_m3_tags_for_client(game_dir, &plugin_refs, include_local)?;
    let entry = archive
        .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Myth III: mesh {mesh_id} not found{}",
                missing_plugins_suffix(&files.missing_plugins)
            )
        })?;
    let mesh_name = entry.name.clone();
    let raw = archive
        .get_tag_data(entry)
        .map_err(|e| anyhow::anyhow!("Myth III mesh {mesh_id}: {e}"))?;
    let mut mesh = M3MeshTag::from_bytes(&raw)?;
    mesh.mesh.mesh_id = mesh_id;
    let light = mesh
        .global_lighting_tag
        .and_then(|id| tag_data(&archive, b"glli", id))
        .and_then(|d| GlliTag::from_bytes(&d).ok())
        .map(|g| M3GlobalLight::from_glli(&g))
        .unwrap_or_default();
    Ok(M3Map {
        archive,
        mesh,
        mesh_name,
        light,
        film: None,
        game_dir: game_dir.to_path_buf(),
    })
}

#[cfg(all(test, feature = "slow-tests"))]
pub(super) fn load_m3_map(
    game_dir: &Path,
    film: Option<&Path>,
    mesh_arg: Option<&str>,
) -> anyhow::Result<M3Map> {
    load_m3_map_with_options(game_dir, film, mesh_arg, &[], false)
}

pub(super) fn load_m3_map_with_options(
    game_dir: &Path,
    film: Option<&Path>,
    mesh_arg: Option<&str>,
    plugins: &[String],
    include_local: bool,
) -> anyhow::Result<M3Map> {
    let has_local_tags = include_local
        && mandrake_tag::m3::m3_local_archive(game_dir).is_ok_and(|a| a.tag_count() > 0);
    let loaded_film = if let Some(f) = film {
        let path = resolve_m3_film(f, game_dir);
        let bytes = mandrake_common::game_vfs()
            .read_file(&path.to_string_lossy())
            .map_err(|e| anyhow::anyhow!("Myth III film {}: {e}", path.display()))?;
        let rec = M3Recording::from_bytes(&bytes)
            .map_err(|e| anyhow::anyhow!("Myth III film {}: {e}", path.display()))?;
        info!(
            "Myth III film '{}': mesh {}, {} ticks",
            rec.header.name, rec.header.mesh_tag_id, rec.header.end_tick
        );
        Some(rec)
    } else if mesh_arg.is_none() && plugins.is_empty() && !has_local_tags {
        let default_rec = game_dir.join("recordings").join("Last Recording");
        mandrake_common::game_vfs()
            .read_file(&default_rec.to_string_lossy())
            .ok()
            .and_then(|b| M3Recording::from_bytes(&b).ok())
    } else {
        None
    };

    // Replays use only the film's recorded plugin list and never local/ overrides so simulation stays deterministic.
    let (effective_plugins, effective_local): (Vec<&str>, bool) =
        if let Some(rec) = loaded_film.as_ref() {
            (
                rec.header
                    .active_plugins
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect(),
                false,
            )
        } else {
            (plugins.iter().map(String::as_str).collect(), include_local)
        };

    let (archive, files) = open_m3_tags_for_client(game_dir, &effective_plugins, effective_local)?;
    info!(
        "Myth III: {} tags from {}",
        archive.tag_count(),
        game_dir.display()
    );
    let film_mesh_id = loaded_film.as_ref().map(|r| r.header.mesh_tag_id);

    let entry = match (film_mesh_id, mesh_arg) {
        (Some(id), _) => archive
            .find_tag_by_id(FourCC::new(*b"mesh"), id)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Myth III: mesh {id} not found{}",
                    missing_plugins_suffix(&files.missing_plugins)
                )
            })?,
        (None, Some(q)) => {
            let query = crate::map_load::MeshQuery::from_arg(q);
            crate::map_load::find_mesh_entry(&[&archive], &query)
                .map(|(_, e)| e)
                .or_else(|| find_mesh_entry_by_entry_tag(&archive, &files.paths, q))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Myth III: no mesh matches '{q}'{}",
                        missing_plugins_suffix(&files.missing_plugins)
                    )
                })?
        }
        (None, None) => first_plugin_entry_mesh(&archive, game_dir, &files)
            .or_else(|| archive.find_tag_by_id(FourCC::new(*b"mesh"), FourCC::new(*b"02ci")))
            .or_else(|| {
                archive
                    .find_tags_by_type(FourCC::new(*b"mesh"))
                    .into_iter()
                    .next()
            })
            .ok_or_else(|| anyhow::anyhow!("Myth III: no mesh tags found"))?,
    };

    let mesh_name = entry.name.clone();
    let mesh_id = entry.tag_id;
    let raw = archive
        .get_tag_data(entry)
        .map_err(|e| anyhow::anyhow!("Myth III mesh {mesh_id}: {e}"))?;
    let mut mesh = M3MeshTag::from_bytes(&raw)?;
    mesh.mesh.mesh_id = mesh_id;

    let light = mesh
        .global_lighting_tag
        .and_then(|id| tag_data(&archive, b"glli", id))
        .and_then(|d| GlliTag::from_bytes(&d).ok())
        .map(|g| M3GlobalLight::from_glli(&g))
        .unwrap_or_default();

    info!(
        "Myth III mesh {mesh_id} '{mesh_name}': {}x{} cells, txst {:?}, glli {:?}, grsp {:?}, {} markers",
        mesh.mesh.cell_width,
        mesh.mesh.cell_height,
        mesh.terrain_txst,
        mesh.global_lighting_tag,
        mesh.ground_sprites_tag,
        mesh.mesh.markers.len(),
    );

    Ok(M3Map {
        archive,
        mesh,
        mesh_name,
        light,
        film: loaded_film,
        game_dir: game_dir.to_path_buf(),
    })
}

pub(super) fn start_camera(map: &M3Map, args: &Args) -> Camera {
    start_camera_for(map, args, 2, 0)
}

pub(super) fn start_camera_for(map: &M3Map, args: &Args, mode: i16, local_team: i16) -> Camera {
    let teams = crate::start_camera::StartTeams {
        mode,
        local_team,
        players: Vec::new(),
    };
    let limits = observer_limits(&map.mesh);
    let mut cam = crate::start_camera::initial_camera_with_limits(
        &map.mesh.mesh,
        args,
        &teams,
        1.0,
        Some(&limits),
    );
    // Myth III uses a centered perspective frustum rather than Myth II's off-center 2/7 shift.
    cam.principal_offset_y = 0.0;
    cam.near = 1.0;
    cam
}

pub(super) fn observer_limits(mesh: &M3MeshTag) -> ObserverLimits {
    ObserverLimits {
        half_width: f32::from(mesh.mesh.cell_width) * 0.5,
        half_height: f32::from(mesh.mesh.cell_height) * 0.5,
        width: mesh.mesh.cell_width as i16,
        height: mesh.mesh.cell_height as i16,
        margins: mesh.header.edge_margins,
    }
}

pub(super) fn place_camera_at(
    mesh: &mandrake_tag::mesh::MeshTag,
    observer: &ObserverController,
    camera: &mut Camera,
) {
    let half_w = f32::from(mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.cell_height) * 0.5;
    observer.apply_to(camera, |x, z| {
        mesh.terrain_height_at(half_w - x, z + half_d)
    });
}

pub(super) struct M3LocalLight {
    pub(super) base: PointLight,
    pub(super) flickers: bool,
    pub(super) phase: f32,
}

pub(super) fn loli_flickers(loli: &LoliTag) -> bool {
    (loli.words[14] > 0 || loli.words[15] > 0) && (loli.words[12] > 0 || loli.words[13] > 0)
}

pub(super) fn object_scale_for(archive: &TagArchive, object_tag: Option<FourCC>) -> f32 {
    let Some(id) = object_tag else {
        return 1.0;
    };
    let Some(raw) = tag_data(archive, b"obje", id) else {
        return 1.0;
    };
    let Ok(obje) = ObjectDefinition::from_bytes(id, &raw) else {
        return 1.0;
    };
    if obje.scale == 0 {
        1.0
    } else {
        f32::from(obje.scale) / 256.0
    }
}

pub(super) fn should_place_static_scenery_marker(
    marker: &mandrake_tag::MarkerEntry,
    pal: &mandrake_tag::MarkerPaletteEntry,
    scen_flags: u32,
    netgame_flag_type: Option<i16>,
    film: Option<&M3Recording>,
) -> bool {
    let (mode, game_type, difficulty) = film.map_or((2, 13, 2), |f| {
        (f.header.mode, f.header.game_type, f.header.difficulty)
    });
    if difficulty < marker.difficulty_flags {
        return false;
    }
    if mode == 1 {
        let game_type_bit = u32::try_from(game_type)
            .ok()
            .and_then(|g| 1u32.checked_shl(g))
            .unwrap_or(0);
        if (pal.game_type_mask() & game_type_bit) == 0 {
            return false;
        }
    }
    if (scen_flags & 0x8) != 0 {
        if mode != 1 || netgame_flag_type != Some(game_type) {
            return false;
        }
        let pal_team = pal.team_index();
        if pal_team >= 0
            && let Some(rec) = film
            && !rec.header.players.is_empty()
            && !rec
                .header
                .players
                .iter()
                .any(|p| !p.is_observer() && p.team == pal_team)
        {
            return false;
        }
    }
    true
}

pub(super) type SkmdCacheKey = (FourCC, Option<[u8; 3]>, Option<[u8; 3]>);

#[allow(clippy::type_complexity)]
pub(super) fn collect_placed_models_and_lights(
    map: &M3Map,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &M3ModelRenderer,
    include_marker_units: bool,
) -> (
    Vec<CachedSkmd>,
    HashMap<SkmdCacheKey, Option<usize>>,
    Vec<PlacedModel>,
    Vec<M3LocalLight>,
    Vec<RawLpgrEmitter>,
    usize,
    usize,
) {
    let mut skmd_indices: HashMap<SkmdCacheKey, Option<usize>> = HashMap::new();
    let mut cache: Vec<CachedSkmd> = Vec::new();
    let mut placed = Vec::new();
    let mut lights = Vec::new();
    let mut raw_emitters = Vec::new();
    let mut unit_count = 0usize;
    let mut scen_count = 0usize;

    const SCENERY_FLAG_RANDOM_FACING: u32 = 0x2;
    #[derive(Clone, Copy)]
    struct CachedScenMarkerInfo {
        skmd_id: FourCC,
        scale: f32,
        sequence_index: i16,
        random_facing: bool,
        scen_flags: u32,
        netgame_flag_type: Option<i16>,
    }
    let mut scen_skmd: HashMap<FourCC, Option<CachedScenMarkerInfo>> = HashMap::new();
    #[allow(clippy::type_complexity)]
    let mut unit_skmd: HashMap<
        FourCC,
        Option<(
            FourCC,
            f32,
            Option<[u8; 3]>,
            Option<[u8; 3]>,
            Option<FourCC>,
        )>,
    > = HashMap::new();
    let mut lpgr_cache: HashMap<FourCC, LpgrChainInfo> = HashMap::new();

    for (marker_idx, marker) in map.mesh.mesh.markers.iter().enumerate() {
        if marker.flags & MARKER_FLAG_INVISIBLE != 0 {
            continue;
        }
        if !include_marker_units && marker.marker_type == MARKER_TYPE_UNIT {
            continue;
        }
        let Some(pal) = map
            .mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == marker.marker_type)
            .nth(marker.palette_index as usize)
        else {
            continue;
        };

        let (
            skmd_opt,
            is_unit,
            seq_idx,
            random_facing,
            primary_color,
            secondary_color,
            ambient_lpgr,
        ) = match marker.marker_type {
            MARKER_TYPE_SCENERY => {
                let info = *scen_skmd.entry(pal.tag_id).or_insert_with(|| {
                    let raw = tag_data(&map.archive, b"scen", pal.tag_id)?;
                    let scen = M3SceneryTag::from_bytes(&raw).ok()?;
                    let skmd_id = scen.intact_skmd?;
                    let scale = object_scale_for(&map.archive, scen.object_tag);
                    let random_facing = (scen.flags & SCENERY_FLAG_RANDOM_FACING) != 0;
                    let netgame_flag_type = if (scen.flags & 0x8) != 0 {
                        raw.get(0x10..0x12)
                            .map(|b| i16::from_be_bytes([b[0], b[1]]))
                    } else {
                        None
                    };
                    Some(CachedScenMarkerInfo {
                        skmd_id,
                        scale,
                        sequence_index: scen.sequence_index,
                        random_facing,
                        scen_flags: scen.flags,
                        netgame_flag_type,
                    })
                });
                match info {
                    Some(info) => {
                        if !should_place_static_scenery_marker(
                            marker,
                            pal,
                            info.scen_flags,
                            info.netgame_flag_type,
                            map.film.as_ref(),
                        ) {
                            continue;
                        }
                        (
                            Some((info.skmd_id, info.scale)),
                            false,
                            info.sequence_index,
                            info.random_facing,
                            None,
                            None,
                            None,
                        )
                    }
                    None => (None, false, -1, false, None, None, None),
                }
            }
            MARKER_TYPE_UNIT => {
                let info = *unit_skmd.entry(pal.tag_id).or_insert_with(|| {
                    let u_raw = tag_data(&map.archive, b"unit", pal.tag_id)?;
                    let unit = M3UnitTag::from_bytes(&u_raw).ok()?;
                    let m_raw = tag_data(&map.archive, b"mons", unit.monster_tag)?;
                    let mons = M3MonsterVisuals::from_bytes(&m_raw).ok()?;
                    let skmd_id = mons.skmd_tag?;
                    let scale = object_scale_for(&map.archive, mons.object_tag);
                    let ambient = mons_ambient_lpgr_tag(&map.archive, unit.monster_tag);
                    Some((
                        skmd_id,
                        scale,
                        unit.primary_color,
                        unit.secondary_color,
                        ambient,
                    ))
                });
                match info {
                    Some((id, scale, pcol, scol, amb)) => {
                        (Some((id, scale)), true, -1, false, pcol, scol, amb)
                    }
                    None => (None, true, -1, false, None, None, None),
                }
            }
            _ => (None, false, -1, false, None, None, None),
        };

        let Some((skmd_id, obj_scale)) = skmd_opt else {
            continue;
        };

        let skmd_idx = *skmd_indices
            .entry((skmd_id, primary_color, secondary_color))
            .or_insert_with(|| {
                let state = if is_unit { "idle" } else { "" };
                let gpu = load_skmd_gpu(
                    &map.archive,
                    skmd_id,
                    state,
                    primary_color,
                    secondary_color,
                    device,
                    queue,
                    renderer,
                )?;
                let idx = cache.len();
                cache.push(gpu);
                Some(idx)
            });
        let Some(skmd_idx) = skmd_idx else {
            continue;
        };

        let half_w = f32::from(map.mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(map.mesh.mesh.cell_height) * 0.5;
        let col = marker.x as f32 / 512.0;
        let row = marker.y as f32 / 512.0;
        let x = half_w - col;
        let z = row - half_d;
        // Myth III markers store absolute world Z rather than an offset above terrain height.
        let y = marker.z as f32 / 512.0;
        let (pitch, roll) = if is_unit {
            (0, 0)
        } else {
            let pitch = if random_facing { 0 } else { marker.pitch };
            let roll = i16::from_be_bytes([marker.type_data[0x14], marker.type_data[0x15]]);
            (pitch, roll)
        };
        let matrix = m3_model_matrix_angles([x, y, z], marker.yaw as u16, pitch, roll, obj_scale);

        let cached = &cache[skmd_idx];
        let placed_anim = if is_unit {
            Some(cached.default_anim)
        } else if seq_idx >= 0 {
            cached
                .skan
                .as_ref()
                .and_then(|sk| sk.states.get(seq_idx as usize))
                .and_then(|st| st.anims.first())
                .map(|a| usize::from(a.anim_index))
                .or(Some(cached.default_anim))
        } else {
            None
        };
        let animated = placed_anim.is_some() && cached.default_frame_count > 1;
        let frame_offset = if animated {
            (marker_idx.wrapping_mul(17).wrapping_add(3)) % cached.default_frame_count
        } else {
            0
        };

        for (att_i, att) in cached.attachments.iter().enumerate() {
            let att_world = transform_point(&matrix, att.local_pos);
            let phase = (marker_idx as f32) * 1.73 + (att_i as f32) * 0.61;
            match att.tag {
                BoneEffectTag::Loli(loli_id) => {
                    if let Some(loli_raw) = tag_data(&map.archive, b"loli", loli_id)
                        && let Ok(loli) = LoliTag::from_bytes(&loli_raw)
                    {
                        let lp = M3LocalLightParams::from_loli(&loli);
                        lights.push(M3LocalLight {
                            base: PointLight {
                                pos: [att_world[0], att_world[1], att_world[2], lp.radius_cells],
                                color: [lp.color[0], lp.color[1], lp.color[2], lp.intensity],
                            },
                            flickers: loli_flickers(&loli),
                            phase,
                        });
                    }
                }
                BoneEffectTag::Lpgr(lpgr_tag) => {
                    let chain = lpgr_cache
                        .entry(lpgr_tag)
                        .or_insert_with(|| walk_lpgr_chain(&map.archive, lpgr_tag));
                    for &spri_id in &chain.sprites {
                        raw_emitters.push((att_world, spri_id, phase, primary_color));
                    }
                    for light in &chain.lights {
                        let loli_id = light.loli_tag;
                        if let Some(loli_raw) = tag_data(&map.archive, b"loli", loli_id)
                            && let Ok(loli) = LoliTag::from_bytes(&loli_raw)
                        {
                            let lp = M3LocalLightParams::from_loli(&loli);
                            lights.push(M3LocalLight {
                                base: PointLight {
                                    pos: [
                                        att_world[0],
                                        att_world[1] + light.z_offset + 0.35,
                                        att_world[2],
                                        lp.radius_cells,
                                    ],
                                    color: [
                                        lp.color[0],
                                        lp.color[1],
                                        lp.color[2],
                                        lp.intensity * 1.65,
                                    ],
                                },
                                flickers: loli_flickers(&loli),
                                phase,
                            });
                        }
                    }
                }
            }
        }
        if let Some(lpgr_tag) = ambient_lpgr {
            let phase = (marker_idx as f32) * 1.73 + 0.37;
            let chain = lpgr_cache
                .entry(lpgr_tag)
                .or_insert_with(|| walk_lpgr_chain(&map.archive, lpgr_tag));
            for &desc in &chain.sprites {
                raw_emitters.push(([x, y, z], desc, phase, primary_color));
            }
        }

        if include_marker_units && !cached.parts.is_empty() {
            let part_idx = cached.pick_part_index(seq_idx, marker_idx);
            placed.push(PlacedModel {
                skmd_idx,
                part_idx,
                world_pos: [x, y, z],
                model_matrix: matrix,
                anim_index: placed_anim,
                frame_offset,
                animated,
                primary_color,
                secondary_color,
            });
        }
        if is_unit {
            unit_count += 1;
        } else {
            scen_count += 1;
        }
    }

    (
        cache,
        skmd_indices,
        placed,
        lights,
        raw_emitters,
        scen_count,
        unit_count,
    )
}

pub(super) const M3_HEADLESS_DEFAULT_SEED: u32 = 0x1234_5678;

pub(super) fn live_solo_seed() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mixed = (nanos ^ (nanos >> 32) ^ (nanos >> 64)) as u32;
    mixed | 1
}

pub(super) fn resolve_solo_seed(args: &Args, deterministic: bool) -> u32 {
    if let Some(seed) = args.seed {
        return seed;
    }
    if deterministic {
        M3_HEADLESS_DEFAULT_SEED
    } else {
        live_solo_seed()
    }
}

pub(super) fn init_m3_sim(
    map: &M3Map,
    args: &Args,
    deterministic_solo: bool,
) -> (Option<M3Sim>, bool) {
    init_m3_sim_with_veterans(map, args, deterministic_solo, &[])
}

pub(super) fn init_m3_sim_with_veterans(
    map: &M3Map,
    args: &Args,
    deterministic_solo: bool,
    veterans: &[M3MonsterInitializer],
) -> (Option<M3Sim>, bool) {
    if let Some(film) = map.film.clone() {
        match M3Sim::from_recording(&map.archive, film) {
            Ok(sim) => return (Some(sim), true),
            Err(stop) => warn!("Myth III replay sim init failed: {}", stop.reason),
        }
    }
    let difficulty = args.difficulty.clamp(0, 4) as u8;
    let seed = resolve_solo_seed(args, deterministic_solo);
    match M3Sim::new_solo_with_veterans(
        &map.archive,
        map.mesh.mesh.mesh_id,
        difficulty,
        seed,
        veterans,
    ) {
        Ok(sim) => (Some(sim), false),
        Err(err) => {
            warn!("Myth III solo sim init failed: {err}");
            (None, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use mandrake_view::m3::build_m3_terrain_lightmap_rgba;

    use super::super::map::*;

    #[test]
    fn terrain_lightmap_includes_glli_shadow_floor() {
        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        let mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw_mesh)
            .expect("valid mesh")
            .mesh;
        let light = M3GlobalLight {
            shadow_color: [0.1, 0.2, 0.05],
            ambient_color: [0.2, 0.3, 0.15],
            sun_color: [0.0; 3],
            fill_color: [0.0; 3],
            sun_dir: [0.0, 1.0, 0.0],
            fill_dir: [0.0, -1.0, 0.0],
        };
        let (w, h, rgba) = build_m3_terrain_lightmap_rgba(&mesh, &light);
        assert_eq!((w, h), (32, 32));
        assert_eq!(&rgba[0..4], &[77, 128, 51, 255]);
    }

    #[test]
    fn solo_seed_is_time_based_for_live_and_deterministic_for_headless() {
        let default_args = Args::parse_from(["mandrake", "--game", "myth3"]);
        assert_eq!(
            resolve_solo_seed(&default_args, true),
            M3_HEADLESS_DEFAULT_SEED
        );
        let live_seed = resolve_solo_seed(&default_args, false);
        assert_ne!(live_seed, 0);
        assert_eq!(live_seed & 1, 1);

        let explicit_args =
            Args::parse_from(["mandrake", "--game", "myth3", "--seed", "987654321"]);
        assert_eq!(resolve_solo_seed(&explicit_args, true), 987_654_321);
        assert_eq!(resolve_solo_seed(&explicit_args, false), 987_654_321);
    }

    #[test]
    fn start_camera_clamps_oob_observer_marker_and_respects_cli_override() {
        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        raw_mesh[0x74..0x76].copy_from_slice(&100i16.to_be_bytes());
        raw_mesh[0x76..0x78].copy_from_slice(&20i16.to_be_bytes());
        raw_mesh[0x78..0x7a].copy_from_slice(&20i16.to_be_bytes());
        raw_mesh[0x7a..0x7c].copy_from_slice(&20i16.to_be_bytes());

        let mut m3_mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw_mesh).expect("valid mesh");
        m3_mesh.mesh.cell_width = 256;
        m3_mesh.mesh.cell_height = 256;
        m3_mesh
            .mesh
            .palettes
            .push(mandrake_tag::MarkerPaletteEntry {
                marker_type: mandrake_tag::MarkerPaletteEntry::TYPE_OBSERVER,
                flags: 0,
                tag_id: FourCC::new(*b"obsv"),
                user_data: [0u8; 24],
            });
        m3_mesh.mesh.markers.push(mandrake_tag::MarkerEntry {
            flags: 0,
            marker_type: mandrake_tag::MarkerPaletteEntry::TYPE_OBSERVER,
            palette_index: 0,
            marker_id: 0,
            difficulty_flags: 0,
            x: (117.7 * 512.0) as i32,
            y: (49.2 * 512.0) as i32,
            z: 0,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0u8; 32],
        });

        let limits = observer_limits(&m3_mesh);
        let teams = crate::start_camera::StartTeams {
            mode: 2,
            local_team: 0,
            players: Vec::new(),
        };
        let default_args = Args::parse_from(["mandrake", "--game", "myth3"]);

        let unclamped =
            crate::start_camera::initial_camera_with(&m3_mesh.mesh, &default_args, &teams, 1.0);
        let unclamped_row = unclamped.eye_position()[2] + limits.half_height;
        assert!(
            (unclamped_row - 49.2).abs() < 0.05,
            "initial_camera_with without limits must stay unclamped, got {unclamped_row:.3}"
        );

        let clamped = crate::start_camera::initial_camera_with_limits(
            &m3_mesh.mesh,
            &default_args,
            &teams,
            1.0,
            Some(&limits),
        );
        let facing = (clamped.yaw - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
        let [low_y, low_x, _high_y, high_x] = limits.edges(facing);
        let clamped_col = limits.half_width - clamped.eye_position()[0];
        let clamped_row = clamped.eye_position()[2] + limits.half_height;
        assert!(
            clamped_col >= low_x - 1e-3 && clamped_col <= high_x + 1e-3,
            "clamped_col={clamped_col:.3} outside [{low_x:.3}, {high_x:.3}]"
        );
        assert!(
            (clamped_row - low_y).abs() < 1e-3,
            "clamped_row={clamped_row:.3} expected low_y={low_y:.3}"
        );

        let override_args = Args::parse_from([
            "mandrake",
            "--game",
            "myth3",
            "--observer",
            "117.7,49.2,0.0,0.0",
        ]);
        let overridden = crate::start_camera::initial_camera_with_limits(
            &m3_mesh.mesh,
            &override_args,
            &teams,
            1.0,
            Some(&limits),
        );
        let override_row = overridden.eye_position()[2] + limits.half_height;
        assert!(
            (override_row - 49.2).abs() < 0.05,
            "explicit --observer override must not be clamped, got {override_row:.3}"
        );
    }

    #[test]
    fn loli_flickers_checks_oscillation_weights_and_frequencies() {
        let mut steady = LoliTag {
            flags: 10,
            words: [0; 22],
            extension: None,
        };
        assert!(!loli_flickers(&steady));

        steady.words[12] = 3641;
        assert!(!loli_flickers(&steady));

        let mut flickering = steady;
        flickering.words[15] = 16;
        assert!(loli_flickers(&flickering));
    }

    #[test]
    fn synthetic_plugin_and_local_loading_via_cli_options() {
        use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
        use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
        use mandrake_tag::m3::open_m3_tags_with_plugins;
        use mandrake_tag::tag_files::TYPE_PLUGIN;

        let dir =
            std::env::temp_dir().join(format!("mandrake_m3_client_plugin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("local/text")).unwrap();

        let make_minimal_mesh = |glli_id: Option<[u8; 4]>| -> Vec<u8> {
            let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
            raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
            raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
            raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
            raw[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
            if let Some(id) = glli_id {
                raw[0x44..0x48].copy_from_slice(&id);
            }
            raw
        };

        let make_tag = |group: &[u8; 4], id: &[u8; 4], name: &str, data: Vec<u8>| MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string(name),
                tag_type: FourCC::new(*group),
                tag_id: FourCC::new(*id),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data,
        };

        let write_mono =
            |path: &Path, ty: i16, name: &str, entries: &[SBEntryTag], tags: &[MonolithTag]| {
                let header = SBMonoHeader {
                    r#type: ty,
                    version: 0,
                    name: encode_c_string(name),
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
                let bytes = write_monolith(&header, entries, tags).expect("write monolith");
                std::fs::write(path, bytes).expect("write archive");
            };

        write_mono(
            &dir.join("tags/small.tag"),
            3,
            "small",
            &[],
            &[
                make_tag(b"mesh", b"02ci", "02 stock", make_minimal_mesh(None)),
                make_tag(b"text", b"note", "base note", b"base".to_vec()),
            ],
        );

        let entry_tag = SBEntryTag {
            tag_id: FourCC::new(*b"cstm"),
            reserved1: [0; 12],
            internal_name: encode_c_string("90 custom"),
            display_name: encode_c_string("Custom Arena"),
            description: [0; 32],
        };
        write_mono(
            &dir.join("plugins/CustomArena.tag"),
            TYPE_PLUGIN,
            "CustomArena",
            std::slice::from_ref(&entry_tag),
            &[
                make_tag(b"mesh", b"cstm", "90 custom", make_minimal_mesh(None)),
                make_tag(b"text", b"note", "plugin note", b"plugin".to_vec()),
            ],
        );

        let mut loose = Vec::new();
        let loose_payload = b"local override";
        SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string("local note"),
            tag_type: FourCC::new(*b"text"),
            tag_id: FourCC::new(*b"note"),
            tag_data_offset: SBTagHeader::SIZE as i32,
            tag_data_size: loose_payload.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        }
        .write(&mut loose)
        .unwrap();
        loose.extend_from_slice(loose_payload);
        std::fs::write(dir.join("local/text/note"), loose).unwrap();

        let archive = open_m3_tags_with_plugins(&dir, &["customarena"], false).unwrap();
        assert_eq!(
            tag_data(&archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"plugin".as_slice())
        );

        let cli = Args::parse_from([
            "mandrake",
            "--game",
            "myth3",
            "--plugin",
            "customarena",
            "--mesh",
            "cstm",
        ]);
        let map_by_id = load_m3_map_with_options(
            &dir,
            cli.replay.as_deref(),
            cli.mesh.as_deref(),
            &cli.plugin,
            cli.include_local(),
        )
        .expect("load synthetic plugin mesh by id");
        assert_eq!(map_by_id.mesh.mesh.mesh_id, FourCC::new(*b"cstm"));
        assert_eq!(map_by_id.mesh_name, "90 custom");
        assert_eq!(
            tag_data(&map_by_id.archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"local override".as_slice())
        );

        let cli_no_local = Args::parse_from([
            "mandrake",
            "--game",
            "myth3",
            "--plugin",
            "customarena",
            "--mesh",
            "cstm",
            "--no-local",
        ]);
        let map_no_local = load_m3_map_with_options(
            &dir,
            cli_no_local.replay.as_deref(),
            cli_no_local.mesh.as_deref(),
            &cli_no_local.plugin,
            cli_no_local.include_local(),
        )
        .expect("load synthetic plugin mesh with --no-local");
        assert_eq!(
            tag_data(&map_no_local.archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"plugin".as_slice())
        );

        let map_by_display =
            load_m3_map_with_options(&dir, None, Some("Custom Arena"), &cli.plugin, true)
                .expect("load synthetic plugin mesh by SBEntryTag display name");
        assert_eq!(map_by_display.mesh.mesh.mesh_id, FourCC::new(*b"cstm"));
        assert_eq!(
            tag_data(&map_by_display.archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"local override".as_slice())
        );

        let map_default_plugin = load_m3_map_with_options(&dir, None, None, &cli.plugin, false)
            .expect("default to plugin entry tag when no mesh arg");
        assert_eq!(map_default_plugin.mesh.mesh.mesh_id, FourCC::new(*b"cstm"));

        let map_by_id_direct =
            load_m3_map_by_id_with_options(&dir, FourCC::new(*b"cstm"), &cli.plugin, true)
                .expect("load_m3_map_by_id_with_options");
        assert_eq!(map_by_id_direct.mesh.mesh.mesh_id, FourCC::new(*b"cstm"));
        assert_eq!(
            tag_data(&map_by_id_direct.archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"local override".as_slice())
        );

        let rec = M3Recording {
            header: mandrake_rec::m3::M3RecordingHeader {
                name: "custom replay".to_owned(),
                tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
                tag_id: FourCC::new(*b"cstm"),
                version: 3,
                sub_version: 0,
                commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
                end_tick: 10,
                mode: 2,
                game_type: 13,
                game_options_flags: 0,
                time_limit: 0,
                mesh_tag_id: FourCC::new(*b"cstm"),
                difficulty: 2,
                max_players: 16,
                team_size: -1,
                initial_seed: 1,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: vec![mandrake_rec::header::PluginInfo {
                    name: "CustomArena".to_owned(),
                    url: String::new(),
                    checksum: 0,
                }],
                players: Vec::new(),
                thumbnail: None,
                monster_initializers: Vec::new(),
            },
            tick_commands: Vec::new(),
        };
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        let film_path = dir.join("recordings/custom_replay");
        std::fs::write(&film_path, rec.to_bytes().unwrap()).unwrap();

        let replay_map = load_m3_map_with_options(&dir, Some(&film_path), None, &[], true)
            .expect("film replay loads active_plugins and ignores local/");
        assert_eq!(replay_map.mesh.mesh.mesh_id, FourCC::new(*b"cstm"));
        assert_eq!(
            tag_data(&replay_map.archive, b"text", FourCC::new(*b"note")).as_deref(),
            Some(b"plugin".as_slice()),
            "film replay must ignore local/ overrides"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn static_scenery_marker_placement_matches_mode_mask_and_flag_rules() {
        let make_palette = |team: i16, mask: u32| {
            let mut user_data = [0u8; 24];
            user_data[0..2].copy_from_slice(&team.to_be_bytes());
            user_data[4..8].copy_from_slice(&mask.to_be_bytes());
            mandrake_tag::MarkerPaletteEntry {
                marker_type: MARKER_TYPE_SCENERY,
                flags: 0,
                tag_id: FourCC::new(*b"scen"),
                user_data,
            }
        };
        let make_marker = |difficulty_flags: i16| mandrake_tag::MarkerEntry {
            flags: 0,
            marker_type: MARKER_TYPE_SCENERY,
            palette_index: 0,
            marker_id: 1,
            difficulty_flags,
            x: 1024,
            y: 1024,
            z: 0,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        };
        let make_film = |mode: i16,
                         game_type: i16,
                         difficulty: i16,
                         players: Vec<mandrake_rec::m3::M3PlayerInfo>| {
            M3Recording {
                header: mandrake_rec::m3::M3RecordingHeader {
                    name: String::new(),
                    tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
                    tag_id: FourCC::new(*b"test"),
                    version: 3,
                    sub_version: 0,
                    commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
                    end_tick: 10,
                    mode,
                    game_type,
                    game_options_flags: 0,
                    time_limit: 0,
                    mesh_tag_id: FourCC::new(*b"test"),
                    difficulty,
                    max_players: 16,
                    team_size: -1,
                    initial_seed: 1,
                    planning_time: 0,
                    local_player: 0,
                    timestamp: String::new(),
                    active_plugins: Vec::new(),
                    players,
                    thumbnail: None,
                    monster_initializers: Vec::new(),
                },
                tick_commands: Vec::new(),
            }
        };
        let make_player = |slot: usize, team: i16, flags: u16| mandrake_rec::m3::M3PlayerInfo {
            slot,
            team,
            field_02: 0,
            flags,
            captain: -1,
            net_id: (slot + 1) as i32,
            name: format!("P{slot}"),
            team_name: String::new(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        };

        let normal_marker = make_marker(2);
        let hard_marker = make_marker(3);
        let zero_mask_pal = make_palette(0, 0);
        let ctf_team0_pal = make_palette(0, 1u32 << 5);
        let ctf_team2_pal = make_palette(2, 1u32 << 5);
        let ctf_neutral_pal = make_palette(-1, 1u32 << 5);
        let bc_team0_pal = make_palette(0, 1u32 << 0);

        assert!(should_place_static_scenery_marker(
            &normal_marker,
            &zero_mask_pal,
            0,
            None,
            None,
        ));
        assert!(!should_place_static_scenery_marker(
            &hard_marker,
            &zero_mask_pal,
            0,
            None,
            None,
        ));
        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team0_pal,
            0x8,
            Some(13),
            None,
        ));

        let solo_film = make_film(2, 13, 2, Vec::new());
        assert!(should_place_static_scenery_marker(
            &normal_marker,
            &zero_mask_pal,
            0,
            None,
            Some(&solo_film),
        ));
        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team0_pal,
            0x8,
            Some(13),
            Some(&solo_film),
        ));

        let net_players = vec![
            make_player(0, 0, 0),
            make_player(1, 1, 0),
            make_player(2, 2, mandrake_rec::m3::M3PlayerInfo::OBSERVER_FLAG),
        ];
        let ctf_film = make_film(1, 5, 2, net_players);

        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &bc_team0_pal,
            0,
            None,
            Some(&ctf_film),
        ));
        assert!(should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team0_pal,
            0,
            None,
            Some(&ctf_film),
        ));
        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team0_pal,
            0x8,
            Some(9),
            Some(&ctf_film),
        ));
        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &bc_team0_pal,
            0x8,
            Some(5),
            Some(&ctf_film),
        ));
        assert!(should_place_static_scenery_marker(
            &normal_marker,
            &ctf_neutral_pal,
            0x8,
            Some(5),
            Some(&ctf_film),
        ));
        assert!(should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team0_pal,
            0x8,
            Some(5),
            Some(&ctf_film),
        ));
        assert!(!should_place_static_scenery_marker(
            &normal_marker,
            &ctf_team2_pal,
            0x8,
            Some(5),
            Some(&ctf_film),
        ));
    }
}
