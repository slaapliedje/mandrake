use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use mandrake_common::FourCC;
use mandrake_tag::m3::{
    GrspTag, M3AmsoTag, M3MediTag, M3MeshHeader, M3MeshTag, M3SceneryTag, SkmdTag, SpriTag,
};
use mandrake_tag::{MarkerPaletteEntry, MeshTag, ObjectDefinition, TagArchive, UnitTag};

use crate::balance::{BALANCE_SCHEMA_V, M3BalanceOverlay, MapBalanceOverride, PaletteBalanceRule};
use crate::catalog::{LEVEL_NET_TYPES, LEVEL_TRADING, LEVEL_VETERANS};
use crate::units::{UnitMappingSource, map_m3_unit_to_m2, map_m3_unit_to_m2_optional};
use crate::virtual_plugin::is_solid_m3_scenery_flags;

pub const MONS_POINT_COST_OFFSET: usize = 0x1f6;
const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
const PALETTE_FLAG_AMBIENT_LIFE: i16 = 0x0010;
const PALETTE_FLAG_ADJUSTABLE: i16 = 0x0002;
const PALETTE_FLAG_NO_TRADING: i16 = 0x0008;

pub const M3_BASE_ARCHIVE_NAMES: &[&str] = &[
    "small.tag",
    "large.tag",
    "small_localized.tag",
    "ffPatch.tag",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M2UnitInfo {
    pub id: FourCC,
    pub name: String,
    pub monster_tag: FourCC,
    pub collection_ref_tag: FourCC,
    pub collection_tag: Option<FourCC>,
    pub standing_sequence: i16,
    pub point_cost: i16,
    pub object_scale: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamUnitBreakdown {
    pub palette_index: usize,
    pub original_tag: FourCC,
    pub resolved_m2_tag: FourCC,
    pub unit_name: String,
    pub mapping_source: UnitMappingSource,
    pub point_cost: i16,
    pub visible_count: usize,
    pub invisible_count: usize,
    pub total_points: i32,
    pub is_ambient: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamPointBudget {
    pub team_index: i16,
    pub total_points: i32,
    pub visible_unit_count: usize,
    pub invisible_unit_count: usize,
    pub entries: Vec<TeamUnitBreakdown>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamPointImbalance {
    pub min_team: i16,
    pub min_points: i32,
    pub max_team: i16,
    pub max_points: i32,
    pub difference: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseAssetViolationKind {
    ExternalBaseReference,
    BundledBaseAsset,
    MissingDependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseAssetViolation {
    pub group: FourCC,
    pub id: FourCC,
    pub kind: BaseAssetViolationKind,
    pub source_archive: Option<String>,
    pub referenced_by: Option<(FourCC, FourCC)>,
}

impl BaseAssetViolation {
    pub fn describe(&self) -> String {
        let via = self
            .referenced_by
            .map(|(g, id)| format!(" (referenced by {g}:{id})"))
            .unwrap_or_default();
        match &self.kind {
            BaseAssetViolationKind::ExternalBaseReference => {
                let src = self
                    .source_archive
                    .as_deref()
                    .unwrap_or("Myth III base archives");
                format!(
                    "References copyrighted Myth III base tag {}:{} from {src}{via}",
                    self.group, self.id
                )
            }
            BaseAssetViolationKind::BundledBaseAsset => {
                let src = self
                    .source_archive
                    .as_deref()
                    .unwrap_or("Myth III base archives");
                format!(
                    "Bundles unmodified Myth III base tag {}:{} from {src}",
                    self.group, self.id
                )
            }
            BaseAssetViolationKind::MissingDependency => {
                format!(
                    "Missing required dependency {}:{} in self-contained pack{via}",
                    self.group, self.id
                )
            }
        }
    }
}

pub fn is_unset_fourcc(fcc: FourCC) -> bool {
    let raw = u32::from_be_bytes(fcc.0);
    raw == 0 || raw == u32::MAX
}

pub fn is_m2_impassable_cell_flags(flags: u16) -> bool {
    let hi = (flags >> 4) & 0x000f;
    let lo = flags & 0x000f;
    hi >= 13 || lo >= 13
}

pub fn is_m2_terrain_impassable_at(flags: u16, x: i32, y: i32) -> bool {
    let fx = x & 0x1ff;
    let fy = y & 0x1ff;
    let cx = x >> 9;
    let cy = y >> 9;
    let use_low = if ((cx ^ cy) & 1) != 0 {
        fy >= 0x200 - fx
    } else {
        fx >= fy
    };
    let terrain = if use_low {
        flags & 0x000f
    } else {
        (flags >> 4) & 0x000f
    };
    terrain >= 13
}

pub fn read_m2_monster_point_cost(mons_bytes: &[u8]) -> Option<i16> {
    if mons_bytes.len() < MONS_POINT_COST_OFFSET + 2 {
        return None;
    }
    Some(i16::from_be_bytes([
        mons_bytes[MONS_POINT_COST_OFFSET],
        mons_bytes[MONS_POINT_COST_OFFSET + 1],
    ]))
}

pub fn m2_unit_point_cost(m2_archive: &TagArchive, unit_id: FourCC) -> Option<i16> {
    let unit_entry = m2_archive.find_tag_by_id(FourCC(*b"unit"), unit_id)?;
    let unit_raw = m2_archive.get_tag_data(unit_entry).ok()?;
    let unit = UnitTag::from_unit_bytes(&unit_raw).ok()?;
    let mons_entry = m2_archive.find_tag_by_id(FourCC(*b"mons"), unit.monster_tag_id)?;
    let mons_raw = m2_archive.get_tag_data(mons_entry).ok()?;
    read_m2_monster_point_cost(&mons_raw)
}

pub fn index_m2_units(m2_archive: &TagArchive) -> Vec<M2UnitInfo> {
    let mut out = Vec::new();
    let unit_group = FourCC(*b"unit");
    let mons_group = FourCC(*b"mons");
    let core_group = FourCC(*b"core");
    let obje_group = FourCC(*b"obje");

    for entry in m2_archive.list_tags() {
        if entry.tag_type != unit_group {
            continue;
        }
        let Ok(unit_raw) = m2_archive.get_tag_data(entry) else {
            continue;
        };
        let Ok(unit) = UnitTag::from_unit_bytes(&unit_raw) else {
            continue;
        };

        let mut collection_tag = None;
        let mut standing_sequence = 0i16;
        let mut point_cost = 0i16;
        let mut object_scale = 256u16;

        if let Some(mons_entry) = m2_archive.find_tag_by_id(mons_group, unit.monster_tag_id)
            && let Ok(mons_raw) = m2_archive.get_tag_data(mons_entry)
        {
            if let Some(cost) = read_m2_monster_point_cost(&mons_raw) {
                point_cost = cost.max(0);
            }
            if let Ok(mons) = UnitTag::from_mons_bytes(&mons_raw) {
                if !is_unset_fourcc(mons.animation_collection) {
                    collection_tag = Some(mons.animation_collection);
                }
                standing_sequence = mons.standing_sequence;
                if let Some(obj_id) = mons.object_tag
                    && let Some(obj_entry) = m2_archive.find_tag_by_id(obje_group, obj_id)
                    && let Ok(obj_raw) = m2_archive.get_tag_data(obj_entry)
                    && let Ok(obj) = ObjectDefinition::from_bytes(obj_id, &obj_raw)
                    && obj.scale != 0
                {
                    object_scale = obj.scale;
                }
            }
        }

        if collection_tag.is_none()
            && !is_unset_fourcc(unit.collection_ref_tag)
            && let Some(core_entry) = m2_archive.find_tag_by_id(core_group, unit.collection_ref_tag)
            && let Ok(core_raw) = m2_archive.get_tag_data(core_entry)
            && core_raw.len() >= 4
        {
            let coll = FourCC::new([core_raw[0], core_raw[1], core_raw[2], core_raw[3]]);
            if !is_unset_fourcc(coll) {
                collection_tag = Some(coll);
            }
        }

        let name = if entry.name.trim().is_empty() {
            entry.tag_id.to_string()
        } else {
            entry.name.trim().to_owned()
        };

        out.push(M2UnitInfo {
            id: entry.tag_id,
            name,
            monster_tag: unit.monster_tag_id,
            collection_ref_tag: unit.collection_ref_tag,
            collection_tag,
            standing_sequence,
            point_cost,
            object_scale,
        });
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
    });
    out
}

pub fn compute_team_point_budgets(
    mesh: &MeshTag,
    m2_archive: &TagArchive,
    m3_archive: Option<&TagArchive>,
    native_m2_units: bool,
) -> Vec<TeamPointBudget> {
    let mut unit_palettes: Vec<(usize, &MarkerPaletteEntry)> = Vec::new();
    for (gi, pal) in mesh.palettes.iter().enumerate() {
        if pal.marker_type == MarkerPaletteEntry::TYPE_UNIT {
            unit_palettes.push((gi, pal));
        }
    }

    let mut vis_counts = vec![0usize; unit_palettes.len()];
    let mut inv_counts = vec![0usize; unit_palettes.len()];
    for marker in &mesh.markers {
        if marker.marker_type != MarkerPaletteEntry::TYPE_UNIT {
            continue;
        }
        let Ok(pidx) = usize::try_from(marker.palette_index) else {
            continue;
        };
        if pidx >= unit_palettes.len() {
            continue;
        }
        if (marker.flags & MARKER_FLAG_INVISIBLE) != 0 {
            inv_counts[pidx] += 1;
        } else {
            vis_counts[pidx] += 1;
        }
    }

    let mut by_team: BTreeMap<i16, TeamPointBudget> = BTreeMap::new();
    let mut cost_cache: HashMap<FourCC, (i16, String)> = HashMap::new();

    for (local_idx, &(global_idx, pal)) in unit_palettes.iter().enumerate() {
        let visible_count = vis_counts[local_idx];
        let invisible_count = inv_counts[local_idx];
        let mapping =
            map_m3_unit_to_m2_optional(pal.tag_id, m2_archive, m3_archive, native_m2_units);

        let (cost, unit_name) = cost_cache
            .entry(mapping.m2_tag)
            .or_insert_with(|| {
                let cost = m2_unit_point_cost(m2_archive, mapping.m2_tag)
                    .unwrap_or(0)
                    .max(0);
                let name = m2_archive
                    .find_tag_by_id(FourCC(*b"unit"), mapping.m2_tag)
                    .map(|e| e.name.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| mapping.m2_tag.to_string());
                (cost, name)
            })
            .clone();

        let is_ambient = (pal.flags & PALETTE_FLAG_AMBIENT_LIFE) != 0;
        let subtotal = if is_ambient {
            0
        } else {
            i32::from(cost).saturating_mul(visible_count as i32)
        };

        let team_index = pal.team_index();
        let entry = by_team
            .entry(team_index)
            .or_insert_with(|| TeamPointBudget {
                team_index,
                total_points: 0,
                visible_unit_count: 0,
                invisible_unit_count: 0,
                entries: Vec::new(),
            });
        entry.total_points = entry.total_points.saturating_add(subtotal);
        entry.visible_unit_count += visible_count;
        entry.invisible_unit_count += invisible_count;
        entry.entries.push(TeamUnitBreakdown {
            palette_index: global_idx,
            original_tag: pal.tag_id,
            resolved_m2_tag: mapping.m2_tag,
            unit_name,
            mapping_source: mapping.source,
            point_cost: cost,
            visible_count,
            invisible_count,
            total_points: subtotal,
            is_ambient,
        });
    }

    by_team.into_values().collect()
}

pub fn check_team_point_imbalance(
    budgets: &[TeamPointBudget],
    threshold_ratio: f32,
) -> Option<TeamPointImbalance> {
    let playable: Vec<&TeamPointBudget> = budgets
        .iter()
        .filter(|b| b.team_index >= 0 && b.total_points > 0)
        .collect();
    if playable.len() < 2 {
        return None;
    }
    let min_b = playable
        .iter()
        .min_by_key(|b| (b.total_points, b.team_index))?;
    let max_b = playable
        .iter()
        .max_by_key(|b| (b.total_points, -b.team_index))?;
    let diff = max_b.total_points - min_b.total_points;
    if diff <= 0 || max_b.total_points <= 0 {
        return None;
    }
    let ratio = diff as f32 / max_b.total_points as f32;
    if ratio >= threshold_ratio {
        Some(TeamPointImbalance {
            min_team: min_b.team_index,
            min_points: min_b.total_points,
            max_team: max_b.team_index,
            max_points: max_b.total_points,
            difference: diff,
        })
    } else {
        None
    }
}

pub fn collect_solid_m3_scenery_cells(
    mesh: &MeshTag,
    m2_archive: Option<&TagArchive>,
    mut scenery_flags_lookup: impl FnMut(FourCC) -> Option<u32>,
) -> HashMap<(usize, usize), Vec<FourCC>> {
    let cw = usize::from(mesh.cell_width);
    let ch = usize::from(mesh.cell_height);
    if cw == 0 || ch == 0 {
        return HashMap::new();
    }

    let scen_group = FourCC(*b"scen");
    let mut scen_palettes: Vec<Option<FourCC>> = Vec::new();
    for pal in &mesh.palettes {
        if pal.marker_type != MarkerPaletteEntry::TYPE_SCENERY {
            continue;
        }
        let in_m2 = m2_archive.is_some_and(|a| a.find_tag_by_id(scen_group, pal.tag_id).is_some());
        if in_m2 || is_unset_fourcc(pal.tag_id) {
            scen_palettes.push(None);
        } else {
            let solid = scenery_flags_lookup(pal.tag_id).is_some_and(is_solid_m3_scenery_flags);
            scen_palettes.push(solid.then_some(pal.tag_id));
        }
    }

    let mut blocked: HashMap<(usize, usize), Vec<FourCC>> = HashMap::new();
    for marker in &mesh.markers {
        if marker.marker_type != MarkerPaletteEntry::TYPE_SCENERY
            || (marker.flags & MARKER_FLAG_INVISIBLE) != 0
        {
            continue;
        }
        let Ok(pidx) = usize::try_from(marker.palette_index) else {
            continue;
        };
        let Some(Some(scen_id)) = scen_palettes.get(pidx).copied() else {
            continue;
        };
        let cx = (marker.x >> 9).clamp(0, cw as i32 - 1) as usize;
        let cy = (marker.y >> 9).clamp(0, ch as i32 - 1) as usize;
        let list = blocked.entry((cx, cy)).or_default();
        if !list.contains(&scen_id) {
            list.push(scen_id);
        }
    }

    blocked
}

type TagPair = (FourCC, FourCC);

fn push_ref(
    queue: &mut Vec<(FourCC, FourCC, TagPair)>,
    parent: TagPair,
    group: &[u8; 4],
    id: Option<FourCC>,
) {
    if let Some(id) = id
        && !is_unset_fourcc(id)
    {
        queue.push((FourCC(*group), id, parent));
    }
}

fn read_tag(archive: &TagArchive, group: FourCC, id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(group, id)?;
    archive.get_tag_data(entry).ok()
}

pub fn validate_self_contained_pack_tags(
    pack_tags: &[(FourCC, FourCC)],
    pack_bytes_by_key: &HashMap<(FourCC, FourCC), Vec<u8>>,
    effective_archive: &TagArchive,
    m2_archive: Option<&TagArchive>,
    mut base_tag_lookup: impl FnMut(FourCC, FourCC) -> Option<(String, Option<Vec<u8>>)>,
) -> Vec<BaseAssetViolation> {
    let pack_set: HashSet<(FourCC, FourCC)> = pack_tags.iter().copied().collect();
    let mut violations = Vec::new();
    let mut seen_violations: BTreeSet<(FourCC, FourCC)> = BTreeSet::new();

    for &(group, id) in pack_tags {
        if group == FourCC(*b"text") && id == FourCC(*b"m3m2") {
            continue;
        }
        if let Some((base_src, base_bytes)) = base_tag_lookup(group, id) {
            let is_verbatim = match (pack_bytes_by_key.get(&(group, id)), base_bytes.as_deref()) {
                (Some(pack_data), Some(base_data)) => pack_data.as_slice() == base_data,
                _ => false,
            };
            if is_verbatim && seen_violations.insert((group, id)) {
                violations.push(BaseAssetViolation {
                    group,
                    id,
                    kind: BaseAssetViolationKind::BundledBaseAsset,
                    source_archive: Some(base_src),
                    referenced_by: None,
                });
            }
        }
    }

    let mut visited: HashSet<TagPair> = HashSet::new();
    let mut queue: Vec<(FourCC, FourCC, Option<TagPair>)> = pack_tags
        .iter()
        .copied()
        .map(|(g, id)| (g, id, None))
        .collect();

    while let Some((group, id, parent)) = queue.pop() {
        if !visited.insert((group, id)) {
            continue;
        }
        if group == FourCC(*b"text") && id == FourCC(*b"m3m2") {
            continue;
        }

        if !pack_set.contains(&(group, id)) {
            if let Some((base_src, _)) = base_tag_lookup(group, id) {
                if seen_violations.insert((group, id)) {
                    violations.push(BaseAssetViolation {
                        group,
                        id,
                        kind: BaseAssetViolationKind::ExternalBaseReference,
                        source_archive: Some(base_src),
                        referenced_by: parent,
                    });
                }
            } else if seen_violations.insert((group, id)) {
                violations.push(BaseAssetViolation {
                    group,
                    id,
                    kind: BaseAssetViolationKind::MissingDependency,
                    source_archive: None,
                    referenced_by: parent,
                });
            }
            continue;
        }

        let Some(raw) = pack_bytes_by_key
            .get(&(group, id))
            .cloned()
            .or_else(|| read_tag(effective_archive, group, id))
        else {
            continue;
        };

        let mut children: Vec<(FourCC, FourCC, (FourCC, FourCC))> = Vec::new();
        let cur = (group, id);

        match &group.0 {
            b"mesh" => {
                if let Ok(m3_mesh) = M3MeshTag::from_bytes(&raw) {
                    let h = &m3_mesh.header;
                    push_ref(&mut children, cur, b"txst", h.terrain_txst);
                    push_ref(&mut children, cur, b"txst", h.detail_txst);
                    push_ref(&mut children, cur, b"glli", h.global_lighting_tag);
                    push_ref(&mut children, cur, b"stli", h.string_list_tag);
                    push_ref(&mut children, cur, b".256", h.overhead_map_tag);
                    push_ref(&mut children, cur, b".256", h.map_art_tag);
                    push_ref(&mut children, cur, b".256", h.level_picture_256);
                    push_ref(&mut children, cur, b"wind", h.wind_tag);
                    push_ref(&mut children, cur, b"medi", h.media_tag);
                    push_ref(&mut children, cur, b"amso", h.ambient_sound_tag);
                    push_ref(&mut children, cur, b"grsp", h.ground_sprites_tag);

                    for pal in &m3_mesh.mesh.palettes {
                        if is_unset_fourcc(pal.tag_id) {
                            continue;
                        }
                        match pal.marker_type {
                            MarkerPaletteEntry::TYPE_SCENERY => {
                                let is_m2_shared = m2_archive.is_some_and(|a| {
                                    a.find_tag_by_id(FourCC(*b"scen"), pal.tag_id).is_some()
                                });
                                if !is_m2_shared {
                                    push_ref(&mut children, cur, b"scen", Some(pal.tag_id));
                                }
                            }
                            MarkerPaletteEntry::TYPE_SOUND => {
                                let is_m2_shared = m2_archive.is_some_and(|a| {
                                    a.find_tag_by_id(FourCC(*b"amso"), pal.tag_id).is_some()
                                });
                                if !is_m2_shared {
                                    push_ref(&mut children, cur, b"amso", Some(pal.tag_id));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            b"medi" => {
                if let Ok(medi) = M3MediTag::from_bytes(&raw) {
                    push_ref(&mut children, cur, b"txst", medi.texture_stack);
                }
            }
            b"amso" => {
                if let Ok(amso) = M3AmsoTag::from_bytes(&raw) {
                    for soun in amso.sound_tags.into_iter().flatten() {
                        push_ref(&mut children, cur, b"soun", Some(soun));
                    }
                }
            }
            b"scen" => {
                if let Ok(scen) = M3SceneryTag::from_bytes(&raw) {
                    push_ref(&mut children, cur, b"obje", scen.object_tag);
                    push_ref(&mut children, cur, b"skmd", scen.intact_skmd);
                    push_ref(&mut children, cur, b"skmd", scen.destroyed_skmd);
                }
            }
            b"skmd" => {
                if let Ok(skmd) = SkmdTag::from_bytes(&raw) {
                    push_ref(&mut children, cur, b"skan", skmd.skan_tag);
                    for part in &skmd.parts {
                        push_ref(&mut children, cur, b"txst", part.texture_stack);
                        for bone in &part.bones {
                            push_ref(&mut children, cur, b"loli", bone.loli_tag);
                            push_ref(&mut children, cur, b"skmd", bone.skmd_tag);
                        }
                    }
                }
            }
            b"grsp" => {
                if let Ok(grsp) = GrspTag::from_bytes(&raw) {
                    for slot in &grsp.slots {
                        if slot.density > 0 {
                            push_ref(&mut children, cur, b"spri", slot.sprite_or_model_tag);
                        }
                    }
                }
            }
            b"spri" => {
                if let Ok(spri) = SpriTag::from_bytes(&raw) {
                    for layer in &spri.layers {
                        push_ref(&mut children, cur, b"txst", layer.texture_stack);
                    }
                }
            }
            _ => {}
        }

        for (cg, cid, p) in children {
            queue.push((cg, cid, Some(p)));
        }
    }

    violations.sort_by(|a, b| {
        a.group
            .as_bytes()
            .cmp(b.group.as_bytes())
            .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
    });
    violations
}

#[allow(clippy::too_many_arguments)]
pub fn build_balance_overlay_from_meshes(
    overlay_name: &str,
    target: &str,
    mesh_id: FourCC,
    base_mesh: &MeshTag,
    base_header: &M3MeshHeader,
    edited_mesh: &MeshTag,
    edited_header: &M3MeshHeader,
    m2_archive: &TagArchive,
    m3_archive: &TagArchive,
    base_native_m2_units: bool,
    edited_native_m2_units: bool,
) -> M3BalanceOverlay {
    let mut map_override = MapBalanceOverride::default();

    let base_trading = (base_header.flags & LEVEL_TRADING) != 0;
    let edited_trading = (edited_header.flags & LEVEL_TRADING) != 0;
    if edited_trading != base_trading {
        map_override.allow_trading = Some(edited_trading);
    }

    let base_veterans = (base_header.flags & LEVEL_VETERANS) != 0;
    let edited_veterans = (edited_header.flags & LEVEL_VETERANS) != 0;
    if edited_veterans != base_veterans {
        map_override.allow_veterans = Some(edited_veterans);
    }

    let base_mask = (base_header.flags & LEVEL_NET_TYPES) as u16;
    let edited_mask = (edited_header.flags & LEVEL_NET_TYPES) as u16;
    if edited_mask != base_mask {
        map_override.game_types_mask = Some(edited_mask);
    }

    let base_unit_pals: Vec<&MarkerPaletteEntry> = base_mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .collect();
    let edited_unit_pals: Vec<&MarkerPaletteEntry> = edited_mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .collect();

    let count_markers = |mesh: &MeshTag, pal_count: usize| -> Vec<(usize, usize)> {
        let mut counts = vec![(0usize, 0usize); pal_count];
        for m in &mesh.markers {
            if m.marker_type != MarkerPaletteEntry::TYPE_UNIT {
                continue;
            }
            if let Ok(pidx) = usize::try_from(m.palette_index)
                && pidx < pal_count
            {
                if (m.flags & MARKER_FLAG_INVISIBLE) != 0 {
                    counts[pidx].1 += 1;
                } else {
                    counts[pidx].0 += 1;
                }
            }
        }
        counts
    };

    let base_counts = count_markers(base_mesh, base_unit_pals.len());
    let edited_counts = count_markers(edited_mesh, edited_unit_pals.len());

    for (idx, base_pal) in base_unit_pals.iter().enumerate() {
        let (base_vis, base_inv) = base_counts[idx];
        let base_total = base_vis + base_inv;
        let base_resolved = map_m3_unit_to_m2(
            base_pal.tag_id,
            m2_archive,
            m3_archive,
            base_native_m2_units,
        )
        .m2_tag;

        let Some(edited_pal) = edited_unit_pals.get(idx) else {
            map_override.palettes.push(PaletteBalanceRule {
                team: Some(base_pal.team_index()),
                palette_index: Some(idx),
                match_unit: Some(base_pal.tag_id),
                unit: None,
                max_count: None,
                disable: true,
                trade_only: false,
            });
            continue;
        };

        let (edited_vis, edited_inv) = edited_counts[idx];
        let edited_total = edited_vis + edited_inv;

        if edited_total == 0 && base_total > 0 {
            map_override.palettes.push(PaletteBalanceRule {
                team: Some(base_pal.team_index()),
                palette_index: Some(idx),
                match_unit: Some(base_pal.tag_id),
                unit: None,
                max_count: None,
                disable: true,
                trade_only: false,
            });
            continue;
        }

        let (unit_changed, edited_target_unit) = if edited_pal.tag_id != base_pal.tag_id
            || (edited_native_m2_units && !base_native_m2_units)
        {
            let changed = edited_pal.tag_id != base_resolved;
            (changed, edited_pal.tag_id)
        } else {
            (false, base_resolved)
        };

        let became_trade_only = base_vis > 0
            && edited_vis == 0
            && edited_inv > 0
            && ((edited_pal.flags & PALETTE_FLAG_ADJUSTABLE) != 0
                && (edited_pal.flags & PALETTE_FLAG_NO_TRADING) == 0);

        let max_count = if !became_trade_only && edited_total < base_total {
            Some(edited_total)
        } else {
            None
        };

        if unit_changed || became_trade_only || max_count.is_some() {
            map_override.palettes.push(PaletteBalanceRule {
                team: Some(base_pal.team_index()),
                palette_index: Some(idx),
                match_unit: Some(base_pal.tag_id),
                unit: unit_changed.then_some(edited_target_unit),
                max_count,
                disable: false,
                trade_only: became_trade_only,
            });
        }
    }

    let mut maps = BTreeMap::new();
    if !map_override.is_empty() {
        maps.insert(mesh_id, map_override);
    }

    M3BalanceOverlay {
        schema: BALANCE_SCHEMA_V,
        name: overlay_name.trim().to_owned(),
        target: target.trim().to_owned(),
        global_unit_map: BTreeMap::new(),
        maps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monster_point_cost_and_impassable_helpers() {
        let mut mons = vec![0u8; MONS_POINT_COST_OFFSET + 2];
        mons[MONS_POINT_COST_OFFSET..MONS_POINT_COST_OFFSET + 2]
            .copy_from_slice(&12i16.to_be_bytes());
        assert_eq!(read_m2_monster_point_cost(&mons), Some(12));
        assert_eq!(read_m2_monster_point_cost(&[0u8; 8]), None);

        assert!(!is_m2_impassable_cell_flags(0x0066));
        assert!(is_m2_impassable_cell_flags(0x00ee));
        assert!(is_m2_impassable_cell_flags(0x00d6));
        assert!(is_m2_terrain_impassable_at(0x00ee, 100, 100));
        assert!(!is_m2_terrain_impassable_at(0x0066, 100, 100));
    }

    #[test]
    fn team_point_imbalance_ignores_neutral_and_balanced_teams() {
        let balanced = vec![
            TeamPointBudget {
                team_index: -1,
                total_points: 200,
                visible_unit_count: 5,
                invisible_unit_count: 0,
                entries: Vec::new(),
            },
            TeamPointBudget {
                team_index: 0,
                total_points: 60,
                visible_unit_count: 10,
                invisible_unit_count: 0,
                entries: Vec::new(),
            },
            TeamPointBudget {
                team_index: 1,
                total_points: 58,
                visible_unit_count: 10,
                invisible_unit_count: 0,
                entries: Vec::new(),
            },
        ];
        assert!(check_team_point_imbalance(&balanced, 0.15).is_none());

        let skewed = vec![
            TeamPointBudget {
                team_index: 0,
                total_points: 80,
                visible_unit_count: 12,
                invisible_unit_count: 0,
                entries: Vec::new(),
            },
            TeamPointBudget {
                team_index: 1,
                total_points: 50,
                visible_unit_count: 8,
                invisible_unit_count: 0,
                entries: Vec::new(),
            },
        ];
        let imb = check_team_point_imbalance(&skewed, 0.15).expect("skewed teams detected");
        assert_eq!(imb.max_team, 0);
        assert_eq!(imb.min_team, 1);
        assert_eq!(imb.difference, 30);
    }
}
