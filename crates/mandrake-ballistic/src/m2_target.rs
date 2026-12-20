use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use mandrake_common::FourCC;
use mandrake_common::user_dirs::{
    APP_DIR, DEFAULT_CONF_NAME, expand_path_value, home_dir, migrate_legacy_config_once,
    os_config_base,
};
use mandrake_m3_in_m2::{
    BaseAssetViolation, M2UnitInfo, M3_MAPS_SUBDIR, M3BalanceOverlay, M3M2_MANIFEST_TAG_GROUP,
    M3M2_MANIFEST_TAG_ID, M3M2Manifest, PATCH_SCHEMA_V, TeamPointBudget,
    build_balance_overlay_from_meshes, compute_team_point_budgets, index_m2_units,
    map_m3_unit_to_m2_optional, validate_self_contained_pack_tags,
};
use mandrake_tag::archive_writer::MonolithTag;
use mandrake_tag::collection::BITMAP_FLAG_COLOR_ALPHA;
use mandrake_tag::header::{SBTagHeader, encode_c_string};
use mandrake_tag::m3::{M3EditableMesh, M3TextTag, collect_m3_dependencies};
use mandrake_tag::mesh::{MarkerPaletteEntry, MeshTag};
use mandrake_tag::tag_files::engine_tag_files;
use mandrake_tag::{CollectionTag, TagArchive};

use crate::catalog::{TagCatalog, TagKey, TagOrigin};
use crate::project::PluginProject;
use crate::theme::resolve_config_dir;

const WORLD_UNITS_PER_CELL: f32 = 512.0;
const BITMAP_FLAG_KEYED_OR_RLE: u16 = 0x0006;
const BITMAP_FLAG_RLE: u16 = 0x0004;

#[derive(Clone, Debug)]
pub struct DecodedM2UnitSprite {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub offset_x: i16,
    pub offset_y: i16,
    pub world_size: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2PluginExportReport {
    pub out_path: PathBuf,
    pub tag_count: usize,
    pub mesh_count: usize,
    pub requires_m3_base: bool,
    pub native_m2_units: bool,
    pub bytes_written: usize,
}

pub fn resolve_m3_maps_dir(config_dir: Option<&Path>) -> PathBuf {
    let base = config_dir
        .map(Path::to_path_buf)
        .or_else(resolve_config_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(M3_MAPS_SUBDIR)
}

pub fn validate_myth2_dir(dir: Option<&Path>) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    !engine_tag_files(dir, &[]).paths.is_empty()
}

pub fn read_myth2_dir_from_toml(toml_path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(toml_path).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let raw = doc.get("game")?.get("data")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(expand_path_value(
        raw,
        toml_path.parent(),
        home_dir().as_deref(),
    ))
}

fn candidate_mandrake_toml_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = mandrake_common::data_dirs::portable_exe_dir() {
        paths.push(dir.join(DEFAULT_CONF_NAME));
    }
    if let Some(base) = os_config_base() {
        if !cfg!(test) {
            migrate_legacy_config_once(&base);
        }
        paths.push(base.join(APP_DIR).join(DEFAULT_CONF_NAME));
    }
    paths.push(PathBuf::from(DEFAULT_CONF_NAME));
    paths
}

pub fn discover_myth2_dir() -> Option<PathBuf> {
    let primary = mandrake_common::data_dirs::myth2_dir();
    if validate_myth2_dir(Some(&primary)) {
        return Some(primary);
    }
    for conf in candidate_mandrake_toml_paths() {
        if let Some(configured) = read_myth2_dir_from_toml(&conf)
            && validate_myth2_dir(Some(&configured))
        {
            return Some(configured);
        }
    }
    if let Some(home) = home_dir() {
        for rel in ["Myth II", "Games/Myth II", "Games/Myth2"] {
            let candidate = home.join(rel);
            if validate_myth2_dir(Some(&candidate)) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn open_myth2_archive(myth2_dir: &Path) -> Result<TagArchive> {
    let files = engine_tag_files(myth2_dir, &[]);
    if files.paths.is_empty() {
        bail!(
            "No Myth II base tag archives found in {}",
            myth2_dir.display()
        );
    }
    let vfs = mandrake_common::game_vfs();
    let mut iter = files.paths.iter();
    let first = iter.next().expect("checked non-empty");
    let base = TagArchive::open_lazy(vfs, &first.to_string_lossy())
        .with_context(|| format!("Failed to open Myth II archive {}", first.display()))?;
    let mut overrides = Vec::new();
    for path in iter {
        if let Ok(arch) = TagArchive::open_lazy(vfs, &path.to_string_lossy()) {
            overrides.push(arch);
        }
    }
    if overrides.is_empty() {
        Ok(base)
    } else {
        Ok(base.with_overrides(overrides))
    }
}

pub struct Myth2TargetContext {
    myth2_dir: PathBuf,
    archive: TagArchive,
    units: Vec<M2UnitInfo>,
    units_by_id: HashMap<FourCC, usize>,
    sprite_cache: HashMap<FourCC, Option<DecodedM2UnitSprite>>,
    collection_cache: HashMap<FourCC, Option<CollectionTag>>,
}

impl Myth2TargetContext {
    pub fn load(myth2_dir: &Path) -> Result<Self> {
        let archive = open_myth2_archive(myth2_dir)?;
        Ok(Self::from_archive(myth2_dir.to_path_buf(), archive))
    }

    pub fn from_archive(myth2_dir: PathBuf, archive: TagArchive) -> Self {
        let units = index_m2_units(&archive);
        let units_by_id = units.iter().enumerate().map(|(i, u)| (u.id, i)).collect();
        Self {
            myth2_dir,
            archive,
            units,
            units_by_id,
            sprite_cache: HashMap::new(),
            collection_cache: HashMap::new(),
        }
    }

    pub fn myth2_dir(&self) -> &Path {
        &self.myth2_dir
    }

    pub fn archive(&self) -> &TagArchive {
        &self.archive
    }

    pub fn units(&self) -> &[M2UnitInfo] {
        &self.units
    }

    pub fn unit_info(&self, id: FourCC) -> Option<&M2UnitInfo> {
        self.units_by_id
            .get(&id)
            .and_then(|&idx| self.units.get(idx))
    }

    pub fn filter_units(&self, filter: &str) -> Vec<&M2UnitInfo> {
        let needle = filter.trim().to_ascii_lowercase();
        self.units
            .iter()
            .filter(|u| {
                needle.is_empty()
                    || u.id.as_str().to_ascii_lowercase().contains(&needle)
                    || u.name.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn compute_team_budgets(
        &self,
        mesh: &MeshTag,
        m3_archive: Option<&TagArchive>,
        native_m2_units: bool,
    ) -> Vec<TeamPointBudget> {
        compute_team_point_budgets(mesh, &self.archive, m3_archive, native_m2_units)
    }

    pub fn decode_unit_sprite(&mut self, unit_id: FourCC) -> Option<&DecodedM2UnitSprite> {
        if !self.sprite_cache.contains_key(&unit_id) {
            let decoded = self.decode_unit_sprite_uncached(unit_id);
            self.sprite_cache.insert(unit_id, decoded);
        }
        self.sprite_cache.get(&unit_id).and_then(Option::as_ref)
    }

    fn decode_unit_sprite_uncached(&mut self, unit_id: FourCC) -> Option<DecodedM2UnitSprite> {
        let info = self.unit_info(unit_id)?.clone();
        let coll_id = info.collection_tag?;

        if !self.collection_cache.contains_key(&coll_id) {
            let loaded = self
                .archive
                .find_tag_by_id(FourCC(*b".256"), coll_id)
                .and_then(|entry| self.archive.get_tag_data(entry).ok())
                .and_then(|bytes| CollectionTag::from_bytes(&bytes).ok());
            self.collection_cache.insert(coll_id, loaded);
        }
        let coll = self.collection_cache.get(&coll_id)?.as_ref()?;

        decode_m2_sprite_frame(coll, info.standing_sequence, info.object_scale)
    }
}

pub fn decode_m2_sprite_frame(
    coll: &CollectionTag,
    seq_hint: i16,
    object_scale: u16,
) -> Option<DecodedM2UnitSprite> {
    let seq_idx = usize::try_from(seq_hint)
        .ok()
        .filter(|&i| i < coll.sequences.len() && coll.sequences[i].frames_per_view > 0)
        .or_else(|| {
            coll.sequences
                .iter()
                .position(|s| s.num_views > 0 && s.frames_per_view > 0)
        })?;
    let seq = coll.sequence(seq_idx)?;
    let num_views = usize::from(seq.num_views.max(1));
    let num_frames = usize::from(seq.frames_per_view.max(1));

    let mut picked_frame = None;
    'search: for view in 0..num_views {
        for frame_i in 0..num_frames {
            if !coll.has_bitmap(seq_idx, view, frame_i) {
                continue;
            }
            if let Some(frame) = coll.sequence_frame(seq_idx, view, frame_i)
                && frame.width > 0
                && frame.height > 0
            {
                picked_frame = Some(frame);
                break 'search;
            }
        }
    }
    let frame = picked_frame?;

    let tiled = (frame.flags & BITMAP_FLAG_RLE) == 0
        && frame.width.is_power_of_two()
        && frame.height.is_power_of_two();
    let keeps_color_alpha = (frame.flags & BITMAP_FLAG_COLOR_ALPHA) != 0 && !tiled;
    let rgba = if !keeps_color_alpha {
        if !frame.wide_pixels.is_empty() {
            frame.to_rgba_wide(&coll.palette)
        } else {
            let mut out = frame.to_rgba(&coll.palette);
            if (frame.flags & BITMAP_FLAG_KEYED_OR_RLE) == 0 {
                for (px, &idx) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(frame.pixels.iter())
                {
                    if idx == 0 {
                        *px = [0; 4];
                    }
                }
            }
            out
        }
    } else {
        let mut out = frame.to_rgba_color_alpha(&coll.palette, &coll.color_table);
        for px in out.as_chunks_mut::<4>().0 {
            let scale = u32::from(px[3]) + 1;
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * scale) >> 8) as u8;
            }
        }
        out
    };

    let units_per_px = seq.bounds.world_units_per_pixel_fixed();
    let scale = f32::from(object_scale) / 256.0;
    let world_size = if units_per_px > 0 {
        let per_px = units_per_px as f32 / 65536.0 * scale / WORLD_UNITS_PER_CELL;
        [
            (f32::from(frame.width) * per_px).clamp(0.15, 6.0),
            (f32::from(frame.height) * per_px).clamp(0.15, 6.0),
        ]
    } else {
        let (w, h) = frame.world_size(coll.pixels_to_world);
        [(w * scale).clamp(0.15, 6.0), (h * scale).clamp(0.15, 6.0)]
    };

    Some(DecodedM2UnitSprite {
        width: u32::from(frame.width),
        height: u32::from(frame.height),
        rgba,
        offset_x: frame.offset_x,
        offset_y: frame.offset_y,
        world_size,
    })
}

pub fn project_manifest(project: &PluginProject) -> Option<M3M2Manifest> {
    let key = TagKey::new(M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID);
    let tag = project.get_tag(key)?;
    let decoded = M3TextTag::from_bytes(&tag.data).text;
    M3M2Manifest::from_toml(&decoded).ok()
}

pub fn project_uses_native_m2_units(project: &PluginProject, mesh_id: FourCC) -> bool {
    project_manifest(project).is_some_and(|m| m.uses_native_m2_units(mesh_id))
}

pub fn upsert_project_manifest(project: &mut PluginProject, manifest: &M3M2Manifest) {
    let key = TagKey::new(M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID);
    let bytes = M3TextTag {
        text: manifest.to_toml(),
    }
    .to_bytes();
    if project.contains(key) {
        project.replace_tag_data(key, bytes);
    } else {
        let header = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string("m3m2 manifest"),
            tag_type: M3M2_MANIFEST_TAG_GROUP,
            tag_id: M3M2_MANIFEST_TAG_ID,
            tag_data_offset: 0,
            tag_data_size: bytes.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        };
        project.tags.push(MonolithTag {
            header,
            data: bytes,
        });
        project.dirty = true;
    }
}

pub fn convert_mesh_palettes_to_native_m2(
    editable: &mut M3EditableMesh,
    m2_archive: &TagArchive,
    m3_archive: Option<&TagArchive>,
) -> usize {
    let mut changed = 0usize;
    for pal in &mut editable.mesh.palettes {
        if pal.marker_type != MarkerPaletteEntry::TYPE_UNIT {
            continue;
        }
        let mapping = map_m3_unit_to_m2_optional(pal.tag_id, m2_archive, m3_archive, false);
        if mapping.m2_tag != pal.tag_id {
            pal.tag_id = mapping.m2_tag;
            changed += 1;
        }
    }
    changed
}

pub fn validate_project_self_contained(
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    m2_archive: Option<&TagArchive>,
) -> Result<Vec<BaseAssetViolation>> {
    let pack_tags: Vec<(FourCC, FourCC)> = project
        .tags
        .iter()
        .map(|t| (t.header.tag_type, t.header.tag_id))
        .collect();
    let pack_bytes: HashMap<(FourCC, FourCC), Vec<u8>> = project
        .tags
        .iter()
        .map(|t| ((t.header.tag_type, t.header.tag_id), t.data.clone()))
        .collect();
    let effective = project.effective_archive(catalog)?;

    let violations = validate_self_contained_pack_tags(
        &pack_tags,
        &pack_bytes,
        &effective,
        m2_archive,
        |group, id| {
            let cat = catalog?;
            let key = TagKey::new(group, id);
            let entry = cat.get(key)?;
            match &entry.origin {
                TagOrigin::Base(name) | TagOrigin::Patch(name) => {
                    let bytes = cat.read_tag_bytes(key).ok();
                    Some((name.clone(), bytes))
                }
                _ => None,
            }
        },
    );
    Ok(violations)
}

pub fn export_m3_dependent_plugin(
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    out_path: &Path,
) -> Result<M2PluginExportReport> {
    if project.tags.is_empty() {
        bail!("Active plugin has no tags to export");
    }

    let mut export_proj = project.clone();

    if let Some(cat) = catalog {
        let roots: Vec<(FourCC, FourCC)> = export_proj
            .tags
            .iter()
            .map(|t| (t.header.tag_type, t.header.tag_id))
            .collect();
        let effective = export_proj.effective_archive(Some(cat))?;
        let referenced = collect_m3_dependencies(&effective, &roots);
        let existing: HashSet<TagKey> = export_proj
            .tags
            .iter()
            .map(|t| TagKey::new(t.header.tag_type, t.header.tag_id))
            .collect();

        for (group, id) in referenced {
            let key = TagKey::new(group, id);
            if existing.contains(&key) || export_proj.contains(key) {
                continue;
            }
            let Some(entry) = cat.get(key) else {
                continue;
            };
            if matches!(entry.origin, TagOrigin::Base(_) | TagOrigin::Patch(_)) {
                continue;
            }
            if let Ok(tag) = cat.read_monolith_tag(key) {
                export_proj.tags.push(tag);
            }
        }
    }

    let existing_manifest = project_manifest(project);
    let native_m2_units = existing_manifest
        .as_ref()
        .is_some_and(|m| m.native_m2_units);
    let native_m2_unit_meshes = existing_manifest
        .map(|m| m.native_m2_unit_meshes)
        .unwrap_or_default();
    let manifest = M3M2Manifest {
        schema: PATCH_SCHEMA_V,
        native_m2_units,
        native_m2_unit_meshes,
        requires_m3_base: true,
        redistributable: true,
        name: Some(export_proj.name.clone()),
    };
    upsert_project_manifest(&mut export_proj, &manifest);
    export_proj.sync_entry_tags_from_meshes();

    let mesh_count = export_proj
        .tags
        .iter()
        .filter(|t| t.header.tag_type == FourCC(*b"mesh"))
        .count();
    if mesh_count == 0 {
        bail!("Plugin must contain at least one mesh tag to export for Myth II");
    }

    let bytes = export_proj.serialize_bytes()?;
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    mandrake_common::desktop::write_replacing(out_path, &bytes)
        .with_context(|| format!("Failed to write {}", out_path.display()))?;

    Ok(M2PluginExportReport {
        out_path: out_path.to_path_buf(),
        tag_count: export_proj.tags.len(),
        mesh_count,
        requires_m3_base: true,
        native_m2_units,
        bytes_written: bytes.len(),
    })
}

pub fn export_self_contained_pack(
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    m2_archive: Option<&TagArchive>,
    out_path: &Path,
) -> Result<M2PluginExportReport> {
    if project.tags.is_empty() {
        bail!("Active plugin has no tags to export");
    }

    let violations = validate_project_self_contained(project, catalog, m2_archive)?;
    if !violations.is_empty() {
        let mut lines = Vec::with_capacity(violations.len().min(12) + 2);
        lines.push(format!(
            "Self-contained pack export blocked: {} base-asset / missing-dependency violation(s):",
            violations.len()
        ));
        for v in violations.iter().take(12) {
            lines.push(format!("  - {}", v.describe()));
        }
        if violations.len() > 12 {
            lines.push(format!("  ... and {} more", violations.len() - 12));
        }
        bail!("{}", lines.join("\n"));
    }

    let mut export_proj = project.clone();
    let existing_manifest = project_manifest(project);
    let native_m2_units = existing_manifest
        .as_ref()
        .is_some_and(|m| m.native_m2_units);
    let native_m2_unit_meshes = existing_manifest
        .map(|m| m.native_m2_unit_meshes)
        .unwrap_or_default();
    let manifest = M3M2Manifest {
        schema: PATCH_SCHEMA_V,
        native_m2_units,
        native_m2_unit_meshes,
        requires_m3_base: false,
        redistributable: true,
        name: Some(export_proj.name.clone()),
    };
    upsert_project_manifest(&mut export_proj, &manifest);
    export_proj.sync_entry_tags_from_meshes();

    let mesh_count = export_proj
        .tags
        .iter()
        .filter(|t| t.header.tag_type == FourCC(*b"mesh"))
        .count();
    if mesh_count == 0 {
        bail!("Self-contained pack must contain at least one mesh tag");
    }

    let bytes = export_proj.serialize_bytes()?;
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    mandrake_common::desktop::write_replacing(out_path, &bytes)
        .with_context(|| format!("Failed to write {}", out_path.display()))?;

    Ok(M2PluginExportReport {
        out_path: out_path.to_path_buf(),
        tag_count: export_proj.tags.len(),
        mesh_count,
        requires_m3_base: false,
        native_m2_units,
        bytes_written: bytes.len(),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn export_balance_overlay(
    overlay_name: &str,
    target: &str,
    mesh_id: FourCC,
    base_mesh: &M3EditableMesh,
    edited_mesh: &M3EditableMesh,
    m2_archive: &TagArchive,
    m3_archive: &TagArchive,
    base_native_m2_units: bool,
    edited_native_m2_units: bool,
    out_path: &Path,
) -> Result<M3BalanceOverlay> {
    let overlay = build_balance_overlay_from_meshes(
        overlay_name,
        target,
        mesh_id,
        &base_mesh.mesh,
        &base_mesh.header,
        &edited_mesh.mesh,
        &edited_mesh.header,
        m2_archive,
        m3_archive,
        base_native_m2_units,
        edited_native_m2_units,
    );
    overlay
        .require_valid_m2_units(m2_archive)
        .map_err(|e| anyhow::anyhow!("Balance overlay validation failed: {e}"))?;

    let toml = overlay.to_canonical_toml();
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    mandrake_common::desktop::write_replacing(out_path, toml.as_bytes())
        .with_context(|| format!("Failed to write {}", out_path.display()))?;
    Ok(overlay)
}
