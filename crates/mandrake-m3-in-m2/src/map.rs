use std::collections::HashSet;
use std::path::Path;

use mandrake_common::FourCC;
use mandrake_tag::m3::M3MeshTag;
use mandrake_tag::{MeshTag, TagArchive};

use crate::catalog::{M3MapsetCatalog, M3MapsetEntry, resolve_level_strings};
use crate::discovery::{collect_m3_base_files, open_lazy_layered};
use crate::error::{M3InM2Error, Result};
use crate::patch::{M3PatchOptions, M3PatchSummary, patch_m3_mesh_for_m2};
use crate::preview::{DecodedRgbaImage, decode_map_preview_rgba};

pub struct M3InM2Map {
    pub mesh_id: FourCC,
    pub mesh_name: String,
    pub m3_archive: TagArchive,
    pub m3_mesh: M3MeshTag,
    pub patched_m2_bytes: Vec<u8>,
    pub patched_m2_mesh: MeshTag,
    pub m2_kept_scenery_tags: HashSet<FourCC>,
    pub overhead_map_256: Option<Vec<u8>>,
    pub pregame_art_256: Option<Vec<u8>>,
    pub level_picture_256: Option<Vec<u8>>,
    pub summary: M3PatchSummary,
}

impl M3InM2Map {
    pub fn decode_preview_rgba(&self) -> Option<DecodedRgbaImage> {
        decode_map_preview_rgba(
            &self.m3_archive,
            self.m3_mesh.level_picture_256,
            self.m3_mesh.overhead_map_tag,
            self.m3_mesh.map_art_tag,
        )
    }
}

fn read_tag(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC(*group), id)?;
    archive.get_tag_data(entry).ok()
}

fn find_mesh_entry<'a>(
    archive: &'a TagArchive,
    mesh_query: &str,
) -> Option<&'a mandrake_tag::TagEntry> {
    let mesh_group = FourCC(*b"mesh");
    if mesh_query.len() == 4
        && let Ok(bytes) = <[u8; 4]>::try_from(mesh_query.as_bytes())
        && let Some(e) = archive.find_tag_by_id(mesh_group, FourCC::new(bytes))
    {
        return Some(e);
    }
    let q = mesh_query.to_ascii_lowercase();
    archive
        .list_tags()
        .iter()
        .find(|e| e.tag_type == mesh_group && e.name.to_ascii_lowercase().contains(&q))
}

pub fn load_m3_in_m2_map_from_archive(
    m3_archive: TagArchive,
    mesh_query: &str,
    m2_archive: &TagArchive,
    options: M3PatchOptions<'_>,
) -> Result<M3InM2Map> {
    let entry = find_mesh_entry(&m3_archive, mesh_query)
        .ok_or_else(|| M3InM2Error::MapNotFound(format!("Myth III mesh '{mesh_query}' not found")))?
        .clone();

    let mesh_id = entry.tag_id;
    let raw = m3_archive.get_tag_data(&entry)?;
    let mut m3_mesh = M3MeshTag::from_bytes(&raw)?;
    m3_mesh.mesh.mesh_id = mesh_id;

    let (mesh_name, _) = resolve_level_strings(&m3_archive, &entry.name, &m3_mesh.header);
    let (patched_m2_bytes, patched_m2_mesh, summary) =
        patch_m3_mesh_for_m2(&raw, mesh_id, m2_archive, &m3_archive, options)?;
    let m2_kept_scenery_tags = summary.kept_scenery_tags.clone();

    let pregame_art_256 = m3_mesh
        .overhead_map_tag
        .and_then(|id| read_tag(&m3_archive, b".256", id));
    let overhead_map_256 = m3_mesh
        .map_art_tag
        .or(m3_mesh.overhead_map_tag)
        .and_then(|id| read_tag(&m3_archive, b".256", id));
    let level_picture_256 = m3_mesh
        .level_picture_256
        .and_then(|id| read_tag(&m3_archive, b".256", id));

    Ok(M3InM2Map {
        mesh_id,
        mesh_name,
        m3_archive,
        m3_mesh,
        patched_m2_bytes,
        patched_m2_mesh,
        m2_kept_scenery_tags,
        overhead_map_256,
        pregame_art_256,
        level_picture_256,
        summary,
    })
}

pub fn load_m3_in_m2_map(
    m3_dir: &Path,
    mesh_query: &str,
    m2_archive: &TagArchive,
    options: M3PatchOptions<'_>,
) -> Result<M3InM2Map> {
    let files = collect_m3_base_files(m3_dir);
    if files.is_empty() {
        return Err(M3InM2Error::AssetNotFound(format!(
            "no Myth III base archives found in {}",
            m3_dir.display()
        )));
    }
    let m3_archive = open_lazy_layered(&files)?;
    load_m3_in_m2_map_from_archive(m3_archive, mesh_query, m2_archive, options)
}

pub fn load_m3_in_m2_map_from_catalog(
    catalog: &M3MapsetCatalog,
    mapset: &M3MapsetEntry,
    mesh_id: FourCC,
    m2_archive: &TagArchive,
) -> Result<M3InM2Map> {
    let m3_archive = catalog.open_mapset_archive(mapset)?;
    let options = M3PatchOptions {
        native_m2_units: mapset.uses_native_m2_units(mesh_id),
        balance: mapset.balance.as_ref(),
    };
    load_m3_in_m2_map_from_archive(m3_archive, mesh_id.as_str(), m2_archive, options)
}
