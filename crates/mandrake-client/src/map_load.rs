use crate::media;
use crate::scenery;
use mandrake_common::FourCC;
use mandrake_render::TerrainMesh;
use mandrake_tag::collection::TerrainTexture;
use mandrake_tag::{MeshConnectorList, MeshTag, TagArchive};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

const MODEL_ARCHIVE_NAMES: [&str; 1] = ["medium install"];

pub(crate) static MODEL_ARCHIVES: std::sync::OnceLock<Vec<TagArchive>> = std::sync::OnceLock::new();

pub(crate) use mandrake_sprites::decode::{INTERNATIONAL_SMALL, find_tag_data};

pub(crate) fn open_model_archives(archive_path: &Path) -> Vec<TagArchive> {
    let vfs = mandrake_common::game_vfs();
    let Some(dir) = archive_path.parent() else {
        return Vec::new();
    };
    let path = dir.join("international small install");
    let _ = INTERNATIONAL_SMALL.set(
        crate::game_files::exists(&path)
            .then(|| TagArchive::open(vfs, &path.to_string_lossy()).ok())
            .flatten(),
    );
    MODEL_ARCHIVE_NAMES
        .iter()
        .map(|name| dir.join(name))
        .filter(|p| crate::game_files::exists(p))
        .filter_map(|p| TagArchive::open(vfs, &p.to_string_lossy()).ok())
        .collect()
}

pub(crate) fn resolve_film_path(path: &Path, archive: &Path) -> PathBuf {
    if path.is_absolute() || crate::game_files::exists(path) {
        return path.to_path_buf();
    }
    match archive.parent().and_then(Path::parent) {
        Some(data) => data.join("recordings").join(path),
        None => path.to_path_buf(),
    }
}

pub(crate) use mandrake_sprites::interface_state::LOCAL_PLAYER_TEAM;

pub(crate) const DEFAULT_MESH: &str = "00tm";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MeshQuery {
    pub(crate) id: Option<FourCC>,
    name: String,
}

impl MeshQuery {
    pub(crate) fn film(id: FourCC) -> Self {
        Self {
            id: Some(id),
            name: String::new(),
        }
    }

    pub(crate) fn from_arg(query: &str) -> Self {
        let id = (!query.is_empty() && query.len() <= 4).then(|| {
            let mut b = [b' '; 4];
            b[..query.len()].copy_from_slice(query.as_bytes());
            FourCC::new(b)
        });
        Self {
            id,
            name: query.to_lowercase(),
        }
    }
}

impl std::fmt::Display for MeshQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.id, self.name.as_str()) {
            (Some(id), "") => write!(f, "tag {id}"),
            (_, name) => write!(f, "'{name}'"),
        }
    }
}

pub(crate) fn find_mesh_entry<'a>(
    archives: &[&'a TagArchive],
    query: &MeshQuery,
) -> Option<(&'a TagArchive, &'a mandrake_tag::TagEntry)> {
    let mesh = FourCC::new(*b"mesh");
    let by_id = query.id.and_then(|id| {
        archives
            .iter()
            .find_map(|a| Some((*a, a.find_tag_by_id(mesh, id)?)))
    });
    by_id.or_else(|| {
        if query.name.is_empty() {
            return None;
        }
        archives.iter().find_map(|a| {
            let e = a
                .list_tags()
                .iter()
                .find(|e| e.tag_type == mesh && e.name.to_lowercase().contains(&query.name))?;
            Some((*a, e))
        })
    })
}

fn fallback_mesh_entry(archive: &TagArchive) -> Option<&mandrake_tag::TagEntry> {
    let mesh = FourCC::new(*b"mesh");
    let tags = archive.list_tags();
    tags.iter()
        .find(|e| e.tag_type == mesh && e.layer == 0)
        .or_else(|| tags.iter().find(|e| e.tag_type == mesh))
}

pub(crate) fn mesh_fallback_warning(
    query: &MeshQuery,
    missing_plugins: &[String],
    fallback: &str,
) -> String {
    let plugins = if missing_plugins.is_empty() {
        String::new()
    } else {
        format!(" (plugins not installed: {})", missing_plugins.join(", "))
    };
    format!("Mesh {query} not found in the tag files{plugins}; falling back to mesh '{fallback}'")
}

pub(crate) struct LoadedMap {
    pub(crate) mesh_tag: MeshTag,
    pub(crate) mesh_name: String,
    pub(crate) mesh_data: Vec<u8>,
    pub(crate) terrain_texture: Option<TerrainTexture>,
    pub(crate) archive: TagArchive,
    pub(crate) large_archive: Option<TagArchive>,
    pub(crate) connectors: MeshConnectorList,
    pub(crate) ambient_tag: Option<FourCC>,
}

pub(crate) fn open_archive_role_with_metaserver(
    path: &Path,
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    include_local: bool,
) -> anyhow::Result<(TagArchive, Vec<String>)> {
    let vfs = mandrake_common::game_vfs();
    let base = TagArchive::open(vfs, &path.to_string_lossy())
        .map_err(|e| anyhow::anyhow!("Failed to open tag archive '{:?}': {}", path, e))?;
    let (files, missing) = scenery::open_override_tag_files_with_metaserver(
        archive_path,
        plugins,
        metaserver,
        include_local,
    );
    Ok((base.with_overrides(files), missing))
}

#[cfg(test)]
pub(crate) fn load_mesh_and_texture(
    archive_path: &Path,
    textures_archive_path: Option<&Path>,
    query: &MeshQuery,
    plugins: &[&str],
) -> anyhow::Result<LoadedMap> {
    load_mesh_and_texture_with_metaserver(
        archive_path,
        textures_archive_path,
        query,
        plugins,
        None,
        false,
    )
}

pub(crate) fn load_mesh_and_texture_with_metaserver(
    archive_path: &Path,
    textures_archive_path: Option<&Path>,
    query: &MeshQuery,
    plugins: &[&str],
    metaserver: Option<&str>,
    include_local: bool,
) -> anyhow::Result<LoadedMap> {
    let (archive, missing_plugins) = open_archive_role_with_metaserver(
        archive_path,
        archive_path,
        plugins,
        metaserver,
        include_local,
    )?;
    if !missing_plugins.is_empty() {
        warn!(
            "The game names plugins that are not installed: {}",
            missing_plugins.join(", ")
        );
    }

    let candidate_path = textures_archive_path.map(Path::to_path_buf).or_else(|| {
        archive_path
            .parent()
            .map(|p| p.join("large install"))
            .filter(|p| crate::game_files::exists(p))
    });
    let large_archive = candidate_path.as_deref().and_then(|p| {
        open_archive_role_with_metaserver(p, archive_path, plugins, metaserver, include_local)
            .ok()
            .map(|(a, _)| a)
    });

    let search: Vec<&TagArchive> = std::iter::once(&archive)
        .chain(MODEL_ARCHIVES.get().into_iter().flatten())
        .chain(large_archive.as_ref())
        .collect();
    let (source, entry) = match find_mesh_entry(&search, query) {
        Some(found) => found,
        None => {
            let entry = fallback_mesh_entry(&archive)
                .ok_or_else(|| anyhow::anyhow!("No mesh tag found matching {query}"))?;
            warn!(
                "{}",
                mesh_fallback_warning(query, &missing_plugins, &entry.name)
            );
            (&archive, entry)
        }
    };

    let name = entry.name.clone();
    let tag_id = entry.tag_id;
    let data = source
        .get_tag_data(entry)
        .map_err(|e| anyhow::anyhow!("Failed to extract mesh tag data: {}", e))?;
    let mut mesh_tag = MeshTag::from_bytes(&data)
        .map_err(|e| anyhow::anyhow!("Failed to deserialize mesh tag: {}", e))?;
    mesh_tag.mesh_id = tag_id;
    let ambient_tag = MeshTag::ambient_sound_tag_from_bytes(&data);
    let connectors = MeshConnectorList::from_mesh_bytes(&data).unwrap_or_else(|e| {
        warn!("Failed to parse mesh connector list: {}", e);
        MeshConnectorList::default()
    });
    info!(
        "Mesh connector list: tag {:?}, {} connector chains",
        connectors.connector_tag,
        connectors.connectors.len()
    );

    let landscape_tag = mesh_tag.landscape_tag;
    let terrain_texture = search.iter().find_map(|a| {
        extract_landscape_texture(a, landscape_tag, mesh_tag.submesh_w, mesh_tag.submesh_h)
    });
    if let Some(tex) = &terrain_texture {
        info!(
            "Successfully loaded landscape texture ({}x{} px)",
            tex.width, tex.height
        );
    }

    Ok(LoadedMap {
        mesh_tag,
        mesh_name: name,
        mesh_data: data,
        terrain_texture,
        archive,
        large_archive,
        connectors,
        ambient_tag,
    })
}

fn extract_landscape_texture(
    archive: &TagArchive,
    landscape_tag: FourCC,
    submesh_w: u16,
    submesh_h: u16,
) -> Option<TerrainTexture> {
    let tex_entry = archive
        .list_tags()
        .iter()
        .find(|e| e.tag_type == FourCC::new(*b".256") && e.tag_id == landscape_tag)?;
    let tex_data = archive.get_tag_data(tex_entry).ok()?;
    match TerrainTexture::from_dot256(&tex_data, submesh_w as u32, submesh_h as u32) {
        Ok(tex) => Some(tex),
        Err(e) => {
            warn!("Failed to decode landscape texture: {}", e);
            None
        }
    }
}

const TYPE_ENHANCEMENT: i16 = 6;

fn is_magma_enhancement_pack(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("magma - ")
}

fn series_prefix(name: &str) -> Option<String> {
    let (prefix, _) = name.split_once(" - ")?;
    let trimmed = prefix.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("magma") {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

fn active_plugin_prefix(name: &str) -> Option<String> {
    let raw = name.split_once(" - ").map_or(name, |(prefix, _)| prefix);
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("magma") {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

fn auto_pack_tier(pack_name: &str, active_plugins: &[&str], active_prefixes: &[String]) -> u8 {
    if active_plugins.is_empty() {
        if is_magma_enhancement_pack(pack_name) {
            0
        } else {
            1
        }
    } else if series_prefix(pack_name).is_some_and(|p| active_prefixes.contains(&p)) {
        0
    } else if is_magma_enhancement_pack(pack_name) {
        2
    } else {
        1
    }
}

fn scan_enhancement_packs_in_dir(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut packs: Vec<(PathBuf, String)> = crate::game_files::list_dir(dir)
        .into_iter()
        .filter(|p| crate::game_files::is_file(p))
        .filter_map(|p| {
            let h =
                mandrake_tag::header::SBMonoHeader::read(&mut crate::game_files::open(&p).ok()?)
                    .ok()?;
            let name = mandrake_tag::tag_files::plugin_name(&p)?;
            (h.r#type == TYPE_ENHANCEMENT).then_some((p, name))
        })
        .collect();
    packs.sort();
    packs
}

pub(crate) fn enhancement_packs_in_dirs(
    plugin_dirs: &[PathBuf],
    names: &[String],
    active_plugins: &[&str],
    auto_discover: bool,
) -> Vec<(String, PathBuf)> {
    if !auto_discover && names.is_empty() {
        return Vec::new();
    }
    let mut unique_dirs: Vec<&Path> = Vec::new();
    for dir in plugin_dirs {
        if !unique_dirs.contains(&dir.as_path()) {
            unique_dirs.push(dir.as_path());
        }
    }
    let scanned_per_dir: Vec<Vec<(PathBuf, String)>> = unique_dirs
        .iter()
        .map(|dir| scan_enhancement_packs_in_dir(dir))
        .collect();

    let mut explicit: Vec<(String, PathBuf)> = Vec::new();
    for n in names {
        let trimmed = n.trim();
        if trimmed.is_empty() {
            continue;
        }
        let found = scanned_per_dir.iter().find_map(|packs| {
            packs
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(trimmed))
        });
        if let Some((p, found_name)) = found
            && !explicit.iter().any(|(existing_name, existing_path)| {
                existing_path == p || existing_name.trim().eq_ignore_ascii_case(found_name)
            })
        {
            explicit.push((n.clone(), p.clone()));
        }
    }
    if !explicit.is_empty() || !auto_discover {
        return explicit;
    }

    let active_prefixes: Vec<String> = active_plugins
        .iter()
        .filter_map(|p| active_plugin_prefix(p))
        .collect();
    let mut discovered: Vec<(String, PathBuf)> = Vec::new();
    for mut packs in scanned_per_dir {
        packs.sort_by_key(|(_, name)| auto_pack_tier(name, active_plugins, &active_prefixes));
        for (p, name) in packs {
            if !discovered.iter().any(|(existing_name, existing_path)| {
                existing_path == &p || existing_name.eq_ignore_ascii_case(&name)
            }) {
                discovered.push((name, p));
            }
        }
    }
    discovered
}

pub(crate) fn myth2_enhancement_dirs(
    archive_path: &Path,
    config_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(cfg) = config_dir {
        dirs.push(crate::conf::presets::resolve_ci_subdir(cfg, "enhancements"));
    }
    if let Some(plugins) = archive_path
        .parent()
        .and_then(Path::parent)
        .map(|g| g.join("plugins"))
    {
        dirs.push(plugins);
    }
    dirs
}

pub(crate) fn enhancement_packs_with_config_dir(
    archive_path: &Path,
    config_dir: Option<&Path>,
    names: &[String],
    active_plugins: &[&str],
    auto_discover: bool,
) -> Vec<(String, PathBuf)> {
    let dirs = myth2_enhancement_dirs(archive_path, config_dir);
    if dirs.is_empty() {
        return Vec::new();
    }
    enhancement_packs_in_dirs(&dirs, names, active_plugins, auto_discover)
}

#[cfg(test)]
pub(crate) fn enhancement_packs(
    archive_path: &Path,
    names: &[String],
    auto_discover: bool,
) -> Vec<(String, PathBuf)> {
    enhancement_packs_for_plugins(archive_path, names, &[], auto_discover)
}

#[cfg(test)]
pub(crate) fn enhancement_packs_for_plugins(
    archive_path: &Path,
    names: &[String],
    active_plugins: &[&str],
    auto_discover: bool,
) -> Vec<(String, PathBuf)> {
    enhancement_packs_with_config_dir(archive_path, None, names, active_plugins, auto_discover)
}

pub(crate) fn explicit_addon_names(
    enhancement_packs: &[String],
    plugins: &[String],
) -> Vec<String> {
    let mut names = enhancement_packs.to_vec();
    for plugin in plugins {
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

pub(crate) fn find_addon_tag(
    archive_path: &Path,
    explicit_names: &[String],
    choice: &mandrake_conf::AddonChoice,
    group: FourCC,
    id: FourCC,
) -> Option<(String, Vec<u8>)> {
    if matches!(choice, mandrake_conf::AddonChoice::Stock) {
        return None;
    }
    let game_dir = archive_path.parent().and_then(Path::parent)?;
    let addons = mandrake_tag::tag_files::addon_tag_files(game_dir);
    let vfs = mandrake_common::game_vfs();
    let read_from = |path: &Path| -> Option<(String, Vec<u8>)> {
        let archive = TagArchive::open(vfs, &path.to_string_lossy()).ok()?;
        let entry = archive.find_tag_by_id(group, id)?;
        let data = archive.get_tag_data(entry).ok()?;
        let name = mandrake_tag::tag_files::plugin_name(path).unwrap_or_default();
        Some((name, data))
    };

    if let mandrake_conf::AddonChoice::Named(wanted) = choice {
        let trimmed = wanted.trim();
        let Some(path) = addons.iter().rev().find(|p| {
            mandrake_tag::tag_files::plugin_name(p)
                .is_some_and(|name| name.eq_ignore_ascii_case(trimmed))
        }) else {
            warn!("Add-on {wanted:?} was not found in plugins/");
            return None;
        };
        return read_from(path);
    }

    let mut checked = Vec::new();
    for wanted in explicit_names {
        let trimmed = wanted.trim();
        if let Some(path) = addons.iter().rev().find(|p| {
            mandrake_tag::tag_files::plugin_name(p)
                .is_some_and(|name| name.eq_ignore_ascii_case(trimmed))
        }) {
            if checked.contains(&path) {
                continue;
            }
            if let Some(found) = read_from(path) {
                return Some(found);
            }
            checked.push(path);
        }
    }

    for path in addons.iter().rev() {
        if checked.contains(&path) {
            continue;
        }
        if let Some(found) = read_from(path) {
            return Some(found);
        }
    }
    None
}

pub(crate) fn load_landscape_detail(
    archives: &[&TagArchive],
    mesh: &MeshTag,
) -> Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>> {
    let id = mesh.landscape_tag;
    let dmap_group = FourCC::new(*b"dmap");
    let dtex_group = FourCC::new(*b"dtex");
    let read_tag = |archive: &TagArchive, group: FourCC, tag_id: FourCC| {
        archive
            .find_tag_by_id(group, tag_id)
            .and_then(|e| archive.get_tag_data(e).ok())
    };
    let mut found_dmap = false;
    let mut warnings = Vec::new();

    for (i, archive) in archives.iter().enumerate() {
        let Some(data) = read_tag(archive, dmap_group, id) else {
            continue;
        };
        found_dmap = true;
        let map = match mandrake_tag::DetailMap::from_bytes(&data) {
            Ok(map) => map,
            Err(e) => {
                warnings.push(format!(
                    "Detail textures: dmap {id}: {e}; drawing without detail"
                ));
                continue;
            }
        };
        if !map.matches_mesh_cells(
            mesh.submesh_w,
            mesh.submesh_h,
            mesh.cell_width,
            mesh.cell_height,
        ) {
            let expected_w = if mesh.cell_width > 0 {
                u32::from(mesh.cell_width)
            } else {
                u32::from(mesh.submesh_w) * 32
            };
            let expected_h = if mesh.cell_height > 0 {
                u32::from(mesh.cell_height)
            } else {
                u32::from(mesh.submesh_h) * 32
            };
            warnings.push(format!(
                "Warning: Detail map not applied because its dimensions do not match mesh \
                 (dmap {id} {}x{}, mesh {expected_w}x{expected_h} cells)",
                map.width, map.height
            ));
            continue;
        }
        let map = map.resampled_to_cells(mesh.cell_width, mesh.cell_height);
        let mut dtex_errors = Vec::new();
        let detail = mandrake_render::detail::LandscapeDetail::new(&map, |tex| {
            let data = read_tag(archive, dtex_group, tex).or_else(|| {
                archives
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != i)
                    .find_map(|(_, other)| read_tag(other, dtex_group, tex))
            })?;
            match mandrake_tag::DetailTexture::from_bytes(&data).and_then(|t| t.decode()) {
                Ok(img) => Some(img),
                Err(e) => {
                    dtex_errors.push(format!("Detail textures: dtex {tex}: {e}"));
                    None
                }
            }
        });
        if let Some(detail) = detail {
            info!(
                "Detail textures: dmap {id}, {} textures",
                detail.textures.len()
            );
            return Some(std::sync::Arc::new(detail));
        }
        warnings.extend(dtex_errors);
        warnings.push(
            "Warning: Detail map not applied because some textures could not be found.".to_owned(),
        );
    }

    if !found_dmap {
        info!("Detail textures: no dmap {id} for this landscape; drawing without detail");
    } else {
        for message in warnings {
            warn!("{message}");
        }
    }
    None
}

pub(crate) fn prepare_landscape_detail_job(
    batch_id: u64,
    priority: mandrake_render::upload_budget::UploadPriority,
    detail_packs: &[std::sync::Arc<TagArchive>],
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh: &MeshTag,
    detail_limits: (u32, u32),
) -> Option<crate::asset_stream::LandscapeDetailJob> {
    let id = mesh.landscape_tag;
    let dmap_group = FourCC::new(*b"dmap");
    let dtex_group = FourCC::new(*b"dtex");
    let has_pack_dmap = detail_packs
        .iter()
        .any(|a| a.find_tag_by_id(dmap_group, id).is_some());
    let mut fallback_dmap_blobs = Vec::new();
    let mut fallback_dtex_blobs = std::collections::HashMap::new();
    for fallback in std::iter::once(small_archive).chain(large_archive) {
        if let Some(entry) = fallback.find_tag_by_id(dmap_group, id)
            && let Ok(bytes) = fallback.get_tag_data(entry)
        {
            if let Ok(map) = mandrake_tag::DetailMap::from_bytes(&bytes) {
                for e in &map.entries {
                    let Some(tex_id) = e.texture else {
                        continue;
                    };
                    if !fallback_dtex_blobs.contains_key(&tex_id)
                        && let Some(te) = fallback.find_tag_by_id(dtex_group, tex_id)
                        && let Ok(tbytes) = fallback.get_tag_data(te)
                    {
                        fallback_dtex_blobs.insert(tex_id, tbytes);
                    }
                }
            }
            fallback_dmap_blobs.push(bytes);
        }
    }
    if !has_pack_dmap && fallback_dmap_blobs.is_empty() {
        info!("Detail textures: no dmap {id} for this landscape; drawing without detail");
        return None;
    }
    Some(crate::asset_stream::LandscapeDetailJob {
        batch_id,
        priority,
        landscape_tag: id,
        submesh_w: mesh.submesh_w,
        submesh_h: mesh.submesh_h,
        cell_width: mesh.cell_width,
        cell_height: mesh.cell_height,
        pack_archives: detail_packs.to_vec(),
        fallback_dmap_blobs,
        fallback_dtex_blobs: std::sync::Arc::new(fallback_dtex_blobs),
        max_texture_dimension_2d: detail_limits.0,
        max_texture_array_layers: detail_limits.1,
    })
}

pub(crate) fn build_terrain_mesh(
    device: &wgpu::Device,
    mesh_tag: &MeshTag,
    cell_size: f32,
    map: Option<&media::MapMedia>,
    detail: Option<&mandrake_render::detail::LandscapeDetail>,
    lod: Option<&mandrake_tag::mesh::MeshLod>,
) -> TerrainMesh {
    let mut mesh = std::borrow::Cow::Borrowed(mesh_tag);
    if let Some(map) = map
        && map.surface.mesh_flags & mandrake_view::media::MESH_FLAG_MODEL_CELLS_NOT_MEDIA != 0
    {
        for (i, cell) in mesh.to_mut().cells.iter_mut().enumerate() {
            cell.model_index = map.cell_models.get(i).copied().unwrap_or(-1);
        }
    }
    TerrainMesh::from_mesh_tag_detailed(
        device,
        &mesh,
        cell_size,
        map.map(|m| m.surface),
        lod.or(map.and_then(|m| m.lod.as_ref())),
        detail,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::mesh::LandscapeShading;
    use mandrake_tag::tfl::gor::GorTagHeader;

    fn test_mesh(landscape_tag: FourCC, submesh_w: u16, submesh_h: u16) -> MeshTag {
        MeshTag {
            mesh_id: landscape_tag,
            landscape_tag,
            media_tag: FourCC::new(*b"    "),
            submesh_w,
            submesh_h,
            cell_width: submesh_w * 32,
            cell_height: submesh_h * 32,
            total_cells: u32::from(submesh_w * 32) * u32::from(submesh_h * 32),
            mesh_offset: 0,
            mesh_size: 0,
            cells: Vec::new(),
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: LandscapeShading::default(),
            reverb: None,
        }
    }

    fn make_dmap_bytes(w: u32, h: u32, dtex_ids: &[FourCC]) -> Vec<u8> {
        let mut data = vec![0u8; 0x100 + 0x2000];
        let cells = (w * h) as usize;
        let triangles = cells * 2;
        let cell_offset = data.len() as i32;
        let mut remaining = cells;
        for idx in 0..dtex_ids.len() {
            if remaining == 0 {
                break;
            }
            data.push((idx + 1) as u8);
            data.push(0);
            remaining -= 1;
        }
        while remaining > 0 {
            let count = remaining.min(256);
            data.push(if dtex_ids.is_empty() { 0 } else { 1 });
            data.push((count - 1) as u8);
            remaining -= count;
        }
        let tri_offset = data.len() as i32;
        let mut remaining_tri = triangles;
        while remaining_tri > 0 {
            let count = remaining_tri.min(256);
            data.push(0);
            data.push((count - 1) as u8);
            remaining_tri -= count;
        }
        let header: [i32; 8] = [w as i32, h as i32, cell_offset, 0, tri_offset, 0, 0x100, 0];
        for (i, v) in header.iter().enumerate() {
            data[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        for entry_idx in 0..128 {
            let base = 0x100 + entry_idx * 64;
            if entry_idx > 0
                && let Some(id) = dtex_ids.get(entry_idx - 1)
            {
                data[base..base + 4].copy_from_slice(&id.0);
                data[base + 4] = 0x0f;
            } else {
                data[base..base + 4].copy_from_slice(&[0xff; 4]);
            }
        }
        data
    }

    fn make_dtex_bytes(w: u32, h: u32) -> Vec<u8> {
        assert!((1..=8).contains(&w) && (1..=8).contains(&h));
        let word0 = (w << 20) | (h << 8) | 0x3f;
        let word1 = 7u32 << 29;
        let mut stream = Vec::with_capacity(8);
        stream.extend_from_slice(&word0.to_le_bytes());
        stream.extend_from_slice(&word1.to_le_bytes());

        let mut payload = vec![0u8; 0x14 + stream.len()];
        payload[0x10..0x14].copy_from_slice(&(stream.len() as i32).to_le_bytes());
        payload[0x14..].copy_from_slice(&stream);
        payload
    }

    fn make_archive(name: &str, tags: Vec<([u8; 4], FourCC, Vec<u8>)>) -> TagArchive {
        let entries = tags
            .into_iter()
            .map(|(group, id, payload)| {
                let header = GorTagHeader {
                    name: id.as_str().to_owned(),
                    name_bytes: [0; 32],
                    group: FourCC::new(group),
                    id,
                    reserved: 0,
                    version: 1,
                    unknown_2c: 0,
                    flags: 0,
                    offset: 0,
                    size: payload.len() as u32,
                    user_data: 0,
                };
                (header, payload)
            })
            .collect();
        TagArchive::from_tfl_tags(name, entries)
    }

    fn make_plugin_dir(label: &str, plugins: &[(&str, i16)]) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("m2-map-load-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();
        for &(name, header_type) in plugins {
            let mut buf = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
            buf[0..2].copy_from_slice(&header_type.to_be_bytes());
            std::fs::write(plugins_dir.join(name), buf).unwrap();
        }
        (root, archive)
    }

    #[test]
    fn load_landscape_detail_prefers_dtex_from_winning_dmap_archive() {
        let landscape = FourCC::new(*b"asta");
        let dirt = FourCC::new(*b"dirt");
        let shared = FourCC::new(*b"shrd");
        let mesh = test_mesh(landscape, 1, 1);

        let pack_0 = make_archive(
            "pack-0",
            vec![
                (*b"dtex", dirt, make_dtex_bytes(4, 4)),
                (*b"dtex", shared, make_dtex_bytes(2, 2)),
            ],
        );
        let pack_1 = make_archive(
            "pack-1",
            vec![
                (
                    *b"dmap",
                    landscape,
                    make_dmap_bytes(32, 32, &[dirt, shared]),
                ),
                (*b"dtex", dirt, make_dtex_bytes(8, 8)),
            ],
        );

        let detail =
            load_landscape_detail(&[&pack_0, &pack_1], &mesh).expect("dmap in pack_1 should load");
        assert_eq!(detail.textures.len(), 2);
        assert_eq!(detail.textures[0].0, dirt);
        assert_eq!(
            (detail.textures[0].1.width, detail.textures[0].1.height),
            (8, 8),
            "dtex in winning dmap archive must take priority over earlier archives"
        );
        assert_eq!(detail.textures[1].0, shared);
        assert_eq!(
            (detail.textures[1].1.width, detail.textures[1].1.height),
            (2, 2),
            "missing dtex in winning archive falls back to remaining archives"
        );
    }

    #[test]
    fn load_landscape_detail_falls_through_on_dimension_mismatch_parse_error_and_missing_dtex() {
        let landscape = FourCC::new(*b"mukl");
        let dirt = FourCC::new(*b"dirt");
        let missing = FourCC::new(*b"miss");
        let mesh = test_mesh(landscape, 1, 1);

        let corrupt = make_archive("corrupt", vec![(*b"dmap", landscape, vec![1, 2, 3])]);
        let wrong_size = make_archive(
            "wrong-size",
            vec![
                (*b"dmap", landscape, make_dmap_bytes(64, 64, &[dirt])),
                (*b"dtex", dirt, make_dtex_bytes(4, 4)),
            ],
        );
        let missing_tex = make_archive(
            "missing-tex",
            vec![(*b"dmap", landscape, make_dmap_bytes(32, 32, &[missing]))],
        );
        let valid = make_archive(
            "valid",
            vec![
                (*b"dmap", landscape, make_dmap_bytes(32, 32, &[dirt])),
                (*b"dtex", dirt, make_dtex_bytes(6, 6)),
            ],
        );

        let detail = load_landscape_detail(&[&corrupt, &wrong_size, &missing_tex, &valid], &mesh)
            .expect("should fall through invalid dmaps to valid archive");
        assert_eq!(detail.textures.len(), 1);
        assert_eq!(
            (detail.textures[0].1.width, detail.textures[0].1.height),
            (6, 6)
        );

        assert!(
            load_landscape_detail(&[&corrupt, &wrong_size, &missing_tex], &mesh).is_none(),
            "returns None when every candidate dmap fails"
        );
    }

    #[test]
    fn load_landscape_detail_resamples_32_cell_dmap_for_16_cell_tfl_mesh() {
        let landscape = FourCC::new(*b"01tf");
        let dirt = FourCC::new(*b"dirt");
        let mut tfl_mesh = test_mesh(landscape, 2, 1);
        tfl_mesh.cell_width = 32;
        tfl_mesh.cell_height = 16;
        tfl_mesh.total_cells = 32 * 16;

        let megapack = make_archive(
            "megapack-tfl",
            vec![
                (*b"dmap", landscape, make_dmap_bytes(64, 32, &[dirt])),
                (*b"dtex", dirt, make_dtex_bytes(4, 4)),
            ],
        );
        let detail = load_landscape_detail(&[&megapack], &tfl_mesh)
            .expect("64x32 dmap should fit 32x16 TFL mesh");
        assert_eq!((detail.table.width, detail.table.height), (32, 16));
        assert_eq!(detail.textures.len(), 1);

        let native_tfl_pack = make_archive(
            "native-tfl",
            vec![
                (*b"dmap", landscape, make_dmap_bytes(32, 16, &[dirt])),
                (*b"dtex", dirt, make_dtex_bytes(4, 4)),
            ],
        );
        let native_detail = load_landscape_detail(&[&native_tfl_pack], &tfl_mesh)
            .expect("native 32x16 dmap should also load on 32x16 TFL mesh");
        assert_eq!(
            (native_detail.table.width, native_detail.table.height),
            (32, 16)
        );
    }

    #[test]
    fn auto_discovered_enhancement_packs_rank_by_active_plugins() {
        let (root, archive) = make_plugin_dir(
            "ranking",
            &[
                ("Alpha Custom Pack", TYPE_ENHANCEMENT),
                ("Magma - Detail Texture Megapack", TYPE_ENHANCEMENT),
                ("Magma - HD Megapack 2of2", TYPE_ENHANCEMENT),
                ("Might & Magic - Detail Textures", TYPE_ENHANCEMENT),
                ("Other Mod - Detail Textures", TYPE_ENHANCEMENT),
                ("Might & Magic - DATA", 2),
                ("Some Mod", 2),
            ],
        );
        let names = |packs: Vec<(String, PathBuf)>| -> Vec<String> {
            packs.into_iter().map(|(n, _)| n).collect()
        };

        let stock = enhancement_packs_for_plugins(&archive, &[], &[], true);
        assert_eq!(
            names(stock),
            vec![
                "Magma - Detail Texture Megapack",
                "Magma - HD Megapack 2of2",
                "Alpha Custom Pack",
                "Might & Magic - Detail Textures",
                "Other Mod - Detail Textures",
            ],
            "stock Myth II ranks Magma packs first"
        );

        let matching_mod =
            enhancement_packs_for_plugins(&archive, &[], &["Might & Magic - DATA"], true);
        assert_eq!(
            names(matching_mod),
            vec![
                "Might & Magic - Detail Textures",
                "Alpha Custom Pack",
                "Other Mod - Detail Textures",
                "Magma - Detail Texture Megapack",
                "Magma - HD Megapack 2of2",
            ],
            "matching conversion prefix ranks Tier 0, other non-Magma Tier 1, Magma Tier 2"
        );

        let unrelated_mod = enhancement_packs_for_plugins(&archive, &[], &["Some Mod"], true);
        assert_eq!(
            names(unrelated_mod),
            vec![
                "Alpha Custom Pack",
                "Might & Magic - Detail Textures",
                "Other Mod - Detail Textures",
                "Magma - Detail Texture Megapack",
                "Magma - HD Megapack 2of2",
            ],
            "unrelated mod ranks non-Magma packs ahead of Magma packs"
        );

        let generic_magma =
            enhancement_packs_for_plugins(&archive, &[], &["Magma - Some Map"], true);
        assert_eq!(
            names(generic_magma),
            vec![
                "Alpha Custom Pack",
                "Might & Magic - Detail Textures",
                "Other Mod - Detail Textures",
                "Magma - Detail Texture Megapack",
                "Magma - HD Megapack 2of2",
            ],
            "generic 'Magma' prefix is excluded from Tier 0 series matching"
        );

        let explicit = enhancement_packs_for_plugins(
            &archive,
            &[
                "Magma - HD Megapack 2of2".to_owned(),
                "Might & Magic - Detail Textures".to_owned(),
            ],
            &["Might & Magic - DATA"],
            true,
        );
        assert_eq!(
            names(explicit),
            vec![
                "Magma - HD Megapack 2of2",
                "Might & Magic - Detail Textures",
            ],
            "explicit pack list preserves order without re-tiering"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    fn write_type6_tag_plugin(
        path: &Path,
        name: &str,
        version: u16,
        group: [u8; 4],
        id: [u8; 4],
        payload: &[u8],
    ) {
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        let tag_offset = (SBMonoHeader::SIZE + SBTagHeader::SIZE) as u32;
        let total_size = tag_offset + payload.len() as u32;
        let mono = SBMonoHeader {
            r#type: TYPE_ENHANCEMENT,
            version,
            name: encode_c_string::<32>(name),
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
        let tag = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>(name),
            tag_type: FourCC::new(group),
            tag_id: FourCC::new(id),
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
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn find_addon_tag_respects_version_precedence_and_explicit_override() {
        let root = std::env::temp_dir().join(format!("m2-addon-tag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, []).unwrap();

        let asmo_form: [u8; 40] = [
            0x00, 0x1e, 0x01, 0x33, 0x00, 0x08, 0x02, 0x66, 0x00, 0x08, 0x04, 0x00, 0x00, 0x1e,
            0x06, 0x00, 0x01, 0x00, 0x04, 0x00, 0x01, 0x80, 0x06, 0x00, 0x01, 0x9a, 0x40, 0x00,
            0x80, 0x00, 0x03, 0x00, 0x01, 0xcd, 0x01, 0xcd, 0x01, 0x9a, 0x00, 0x00,
        ];
        let jongod_form: [u8; 40] = [
            0x00, 0x14, 0x02, 0x80, 0x00, 0x14, 0x00, 0x00, 0x00, 0x04, 0x04, 0x00, 0x00, 0x04,
            0x04, 0x00, 0x02, 0x80, 0x03, 0x00, 0x01, 0x80, 0x06, 0x00, 0x03, 0x00, 0x40, 0x00,
            0x55, 0x55, 0x01, 0x00, 0x02, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00,
        ];
        let obpc_bytes = [0x7au8; 256];

        write_type6_tag_plugin(
            &plugins_dir.join("Patch Templates"),
            "Patch Templates",
            8,
            *b"temp",
            *b"snif",
            &[1, 2, 3, 4],
        );
        write_type6_tag_plugin(
            &plugins_dir.join("Magma - HD Megapack 1of2"),
            "Magma - HD Megapack 1of2",
            101,
            *b"d256",
            *b"test",
            &[9, 8, 7, 6],
        );
        write_type6_tag_plugin(
            &plugins_dir.join("Asmo's Competitive Formations"),
            "Asmo's Competitive Formations",
            100,
            *b"form",
            *b"info",
            &asmo_form,
        );
        write_type6_tag_plugin(
            &plugins_dir.join("Modern Camera Addon"),
            "Modern Camera Addon",
            100,
            *b"obpc",
            *b"obpc",
            &obpc_bytes,
        );

        let form = FourCC::new(*b"form");
        let info_id = FourCC::new(*b"info");
        let obpc = FourCC::new(*b"obpc");

        assert_eq!(
            find_addon_tag(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                form,
                info_id
            ),
            Some((
                "Asmo's Competitive Formations".to_owned(),
                asmo_form.to_vec()
            ))
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &["Magma - HD Megapack 1of2".to_owned()],
                &mandrake_conf::AddonChoice::Auto,
                form,
                info_id
            ),
            Some((
                "Asmo's Competitive Formations".to_owned(),
                asmo_form.to_vec()
            )),
            "unrelated explicit graphics pack falls back to auto-discovered formation add-on"
        );
        assert_eq!(
            find_addon_tag(&archive, &[], &mandrake_conf::AddonChoice::Auto, obpc, obpc),
            Some(("Modern Camera Addon".to_owned(), obpc_bytes.to_vec()))
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &["Asmo's Competitive Formations".to_owned()],
                &mandrake_conf::AddonChoice::Stock,
                form,
                info_id
            ),
            None,
            "stock choice suppresses installed formation add-ons"
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                obpc,
                obpc
            ),
            None,
            "stock choice suppresses installed camera add-ons"
        );

        write_type6_tag_plugin(
            &plugins_dir.join("Jon God's Casual Formations"),
            "Jon God's Casual Formations",
            100,
            *b"form",
            *b"info",
            &jongod_form,
        );

        assert_eq!(
            find_addon_tag(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                form,
                info_id
            ),
            Some((
                "Jon God's Casual Formations".to_owned(),
                jongod_form.to_vec()
            )),
            "same-version tie breaks by later filename"
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &["Asmo's Competitive Formations".to_owned()],
                &mandrake_conf::AddonChoice::Auto,
                form,
                info_id,
            ),
            Some((
                "Asmo's Competitive Formations".to_owned(),
                asmo_form.to_vec()
            )),
            "explicit selection overrides tie-break order"
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Named("asmo's competitive formations".to_owned()),
                form,
                info_id,
            ),
            Some((
                "Asmo's Competitive Formations".to_owned(),
                asmo_form.to_vec()
            )),
            "named choice selects specific add-on case-insensitively"
        );
        assert_eq!(
            find_addon_tag(
                &archive,
                &[],
                &mandrake_conf::AddonChoice::Named("Missing Addon".to_owned()),
                form,
                info_id,
            ),
            None,
            "missing named add-on does not fall back to another add-on"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_dir_enhancements_precede_game_plugins_and_keep_game_dir_read_only() {
        let (root, archive) = make_plugin_dir(
            "cfg-enhancements",
            &[
                ("Shared Landscape Pack", TYPE_ENHANCEMENT),
                ("Game Only Pack", TYPE_ENHANCEMENT),
            ],
        );
        let cfg_dir = root.join("user_config");
        let cfg_enh = cfg_dir.join("Enhancements");
        std::fs::create_dir_all(&cfg_enh).unwrap();
        write_type6_tag_plugin(
            &cfg_enh.join("Shared Landscape Pack"),
            "Shared Landscape Pack",
            1,
            *b".256",
            *b"swp1",
            &[1, 2, 3, 4],
        );
        write_type6_tag_plugin(
            &cfg_enh.join("User Only Pack"),
            "User Only Pack",
            1,
            *b".256",
            *b"swp2",
            &[5, 6, 7, 8],
        );

        let auto = enhancement_packs_with_config_dir(&archive, Some(&cfg_dir), &[], &[], true);
        assert_eq!(
            auto,
            vec![
                (
                    "Shared Landscape Pack".to_owned(),
                    cfg_enh.join("Shared Landscape Pack")
                ),
                ("User Only Pack".to_owned(), cfg_enh.join("User Only Pack")),
                (
                    "Game Only Pack".to_owned(),
                    root.join("plugins").join("Game Only Pack")
                ),
            ],
            "<config_dir>/Enhancements must precede <game_dir>/plugins and win on duplicate pack names"
        );

        let explicit = enhancement_packs_with_config_dir(
            &archive,
            Some(&cfg_dir),
            &[
                "User Only Pack".to_owned(),
                "Shared Landscape Pack".to_owned(),
            ],
            &[],
            false,
        );
        assert_eq!(
            explicit,
            vec![
                ("User Only Pack".to_owned(), cfg_enh.join("User Only Pack")),
                (
                    "Shared Landscape Pack".to_owned(),
                    cfg_enh.join("Shared Landscape Pack")
                ),
            ]
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
