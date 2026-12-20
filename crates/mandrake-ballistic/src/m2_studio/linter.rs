use std::collections::{HashMap, HashSet};

use mandrake_common::FourCC;
use mandrake_tag::map_action::MeshMapActions;
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry, MeshTag};
use mandrake_tag::{DetailMap, GeometryTag, ModelTag, SceneryTag, UnitTag};

use crate::m2_studio::catalog::{M2Catalog, M2PluginProject};

const WORLD_UNITS_PER_CELL: i32 = 512;
const MESH_FLAG_CELL_VOID: u16 = 0x4000;
const MARKER_UNDERGROUND_LIMIT: i32 = -4 * WORLD_UNITS_PER_CELL;
const MARKER_SKY_LIMIT: i32 = 32 * WORLD_UNITS_PER_CELL;
const MAX_TEAM_INDEX: i16 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum M2LintSeverity {
    Error,
    Warning,
    Info,
}

impl M2LintSeverity {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Error => "ERR",
            Self::Warning => "WARN",
            Self::Info => "INFO",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum M2LintCategory {
    TagRefs,
    Markers,
    Palettes,
    MapActions,
}

impl M2LintCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TagRefs => "Tag Refs",
            Self::Markers => "Markers",
            Self::Palettes => "Palettes",
            Self::MapActions => "Map Actions",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum M2LintTarget {
    MeshHeader,
    Palette(usize),
    Marker(usize),
    MapAction(u16),
}

impl M2LintTarget {
    pub fn label(self) -> String {
        match self {
            Self::MeshHeader => "Mesh Header".to_owned(),
            Self::Palette(idx) => format!("Palette #{idx}"),
            Self::Marker(idx) => format!("Marker #{idx}"),
            Self::MapAction(id) => format!("Action #{id}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct M2LintIssue {
    pub severity: M2LintSeverity,
    pub category: M2LintCategory,
    pub code: &'static str,
    pub message: String,
    pub target: M2LintTarget,
    pub focus_world: Option<[f32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct M2LintReport {
    pub mesh_id: Option<FourCC>,
    pub issues: Vec<M2LintIssue>,
}

impl M2LintReport {
    pub fn error_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == M2LintSeverity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == M2LintSeverity::Warning)
            .count()
    }

    pub fn info_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == M2LintSeverity::Info)
            .count()
    }
}

fn palette_tag_group(marker_type: i16) -> Option<[u8; 4]> {
    match marker_type {
        MarkerPaletteEntry::TYPE_SCENERY => Some(*b"scen"),
        MarkerPaletteEntry::TYPE_UNIT => Some(*b"unit"),
        MarkerPaletteEntry::TYPE_SOUND => Some(*b"amso"),
        MarkerPaletteEntry::TYPE_MODEL => Some(*b"mode"),
        MarkerPaletteEntry::TYPE_PROJECTILE => Some(*b"proj"),
        MarkerPaletteEntry::TYPE_MODEL_ANIM => Some(*b"mode"),
        _ => None,
    }
}

pub(crate) fn is_valid_fourcc_ref(id: FourCC) -> bool {
    let b = id.0;
    b != [0, 0, 0, 0] && b != [0xff, 0xff, 0xff, 0xff] && b.iter().all(|&c| !c.is_ascii_control())
}

fn raw_opt_fourcc(raw: &[u8], off: usize) -> Option<FourCC> {
    let bytes: [u8; 4] = raw.get(off..off + 4)?.try_into().ok()?;
    (bytes != [0, 0, 0, 0] && bytes != [0xff, 0xff, 0xff, 0xff]).then_some(FourCC(bytes))
}

pub fn lint_m2_mesh(
    mesh: &MeshTag,
    raw_bytes: &[u8],
    catalog: &M2Catalog,
    project: &M2PluginProject,
) -> M2LintReport {
    let mut issues = Vec::new();
    let tag_exists = |group: &[u8; 4], id: FourCC| catalog.tag_exists(project, group, id);
    let read_tag = |group: &[u8; 4], id: FourCC| catalog.resolve_tag_bytes_opt(project, group, id);

    // 1. Mesh header tag references
    if !is_valid_fourcc_ref(mesh.landscape_tag) || !tag_exists(b".256", mesh.landscape_tag) {
        issues.push(M2LintIssue {
            severity: M2LintSeverity::Error,
            category: M2LintCategory::TagRefs,
            code: "M2_MISSING_LANDSCAPE",
            message: format!(
                "Missing terrain colormap collection `.256:{}` referenced by mesh header",
                mesh.landscape_tag
            ),
            target: M2LintTarget::MeshHeader,
            focus_world: None,
        });
    } else if let Some(dmap_bytes) = read_tag(b"dmap", mesh.landscape_tag) {
        match DetailMap::from_bytes(&dmap_bytes) {
            Ok(dmap) => {
                for entry in &dmap.entries {
                    if let Some(tex_tag) = entry.texture
                        && is_valid_fourcc_ref(tex_tag)
                        && !tag_exists(b"dtex", tex_tag)
                    {
                        issues.push(M2LintIssue {
                            severity: M2LintSeverity::Warning,
                            category: M2LintCategory::TagRefs,
                            code: "M2_MISSING_DTEX",
                            message: format!(
                                "Detail map `dmap:{}` references missing detail texture `dtex:{}`",
                                mesh.landscape_tag, tex_tag
                            ),
                            target: M2LintTarget::MeshHeader,
                            focus_world: None,
                        });
                    }
                }
            }
            Err(e) => {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Warning,
                    category: M2LintCategory::TagRefs,
                    code: "M2_INVALID_DMAP",
                    message: format!(
                        "Detail map `dmap:{}` failed to parse: {e}",
                        mesh.landscape_tag
                    ),
                    target: M2LintTarget::MeshHeader,
                    focus_world: None,
                });
            }
        }
    }

    if is_valid_fourcc_ref(mesh.media_tag) && !tag_exists(b"medi", mesh.media_tag) {
        issues.push(M2LintIssue {
            severity: M2LintSeverity::Error,
            category: M2LintCategory::TagRefs,
            code: "M2_MISSING_MEDIA",
            message: format!(
                "Missing media (water) tag `medi:{}` referenced by mesh header",
                mesh.media_tag
            ),
            target: M2LintTarget::MeshHeader,
            focus_world: None,
        });
    }

    let string_list_tag = if raw_bytes.len() >= MeshTag::HEADER_SIZE {
        raw_opt_fourcc(raw_bytes, 140)
    } else {
        mesh.string_list_tag
    };
    let overhead_tag = if raw_bytes.len() >= MeshTag::HEADER_SIZE {
        raw_opt_fourcc(raw_bytes, 152)
    } else {
        mesh.overhead_tag
    };
    let next_mesh_id = if raw_bytes.len() >= MeshTag::HEADER_SIZE {
        raw_opt_fourcc(raw_bytes, 156)
    } else {
        mesh.next_mesh_id
    };

    for (opt_id, group, role, sev) in [
        (
            string_list_tag,
            b"stli",
            "string list",
            M2LintSeverity::Warning,
        ),
        (
            overhead_tag,
            b".256",
            "overhead map",
            M2LintSeverity::Warning,
        ),
        (
            MeshTag::ambient_sound_tag_from_bytes(raw_bytes),
            b"amso",
            "mesh ambient sound",
            M2LintSeverity::Warning,
        ),
        (
            next_mesh_id,
            b"mesh",
            "next campaign mesh",
            M2LintSeverity::Info,
        ),
    ] {
        if let Some(id) = opt_id
            && is_valid_fourcc_ref(id)
            && !tag_exists(group, id)
        {
            issues.push(M2LintIssue {
                severity: sev,
                category: M2LintCategory::TagRefs,
                code: "M2_MISSING_HEADER_REF",
                message: format!(
                    "Missing {role} tag `{}:{}` referenced by mesh header",
                    FourCC(*group),
                    id
                ),
                target: M2LintTarget::MeshHeader,
                focus_world: None,
            });
        }
    }

    // 2. Palette entries & transitive tag checks
    let mut palette_by_type: HashMap<i16, Vec<usize>> = HashMap::new();
    for (p_idx, pal) in mesh.palettes.iter().enumerate() {
        palette_by_type
            .entry(pal.marker_type)
            .or_default()
            .push(p_idx);

        if pal.marker_type == MarkerPaletteEntry::TYPE_UNIT {
            let team = pal.team_index();
            if !(-1..=MAX_TEAM_INDEX).contains(&team) {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Warning,
                    category: M2LintCategory::Palettes,
                    code: "M2_INVALID_PALETTE_TEAM",
                    message: format!(
                        "Unit palette #{p_idx} (`{}`) has unusual team index {team}",
                        pal.tag_id
                    ),
                    target: M2LintTarget::Palette(p_idx),
                    focus_world: None,
                });
            }
        }

        if let Some(group) = palette_tag_group(pal.marker_type) {
            if !is_valid_fourcc_ref(pal.tag_id) {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Warning,
                    category: M2LintCategory::Palettes,
                    code: "M2_EMPTY_PALETTE_REF",
                    message: format!(
                        "Palette #{p_idx} (type {}) has empty or invalid tag ID `{}`",
                        pal.marker_type, pal.tag_id
                    ),
                    target: M2LintTarget::Palette(p_idx),
                    focus_world: None,
                });
                continue;
            }
            let Some(data) = read_tag(&group, pal.tag_id) else {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Error,
                    category: M2LintCategory::TagRefs,
                    code: "M2_MISSING_PALETTE_TAG",
                    message: format!(
                        "Palette #{p_idx} references missing tag `{}:{}`",
                        FourCC(group),
                        pal.tag_id
                    ),
                    target: M2LintTarget::Palette(p_idx),
                    focus_world: None,
                });
                continue;
            };
            if group == *b"unit"
                && let Ok(unit) = UnitTag::from_unit_bytes(&data)
            {
                if is_valid_fourcc_ref(unit.monster_tag_id)
                    && !tag_exists(b"mons", unit.monster_tag_id)
                {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Error,
                        category: M2LintCategory::TagRefs,
                        code: "M2_UNIT_MISSING_MONS",
                        message: format!(
                            "Unit `unit:{}` (palette #{p_idx}) references missing `mons:{}`",
                            pal.tag_id, unit.monster_tag_id
                        ),
                        target: M2LintTarget::Palette(p_idx),
                        focus_world: None,
                    });
                }
            } else if group == *b"scen"
                && let Ok(scen) = SceneryTag::from_bytes(&data)
            {
                let scen_proj = raw_opt_fourcc(&data, 28).or(scen.projectile_tag);
                if is_valid_fourcc_ref(scen.collection_tag)
                    && !tag_exists(b"core", scen.collection_tag)
                    && !tag_exists(b".256", scen.collection_tag)
                {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Warning,
                        category: M2LintCategory::TagRefs,
                        code: "M2_SCEN_MISSING_COLL",
                        message: format!(
                            "Scenery `scen:{}` (palette #{p_idx}) references missing collection/core `{}`",
                            pal.tag_id, scen.collection_tag
                        ),
                        target: M2LintTarget::Palette(p_idx),
                        focus_world: None,
                    });
                }
                if let Some(proj) = scen_proj
                    && is_valid_fourcc_ref(proj)
                    && !tag_exists(b"proj", proj)
                {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Warning,
                        category: M2LintCategory::TagRefs,
                        code: "M2_SCEN_MISSING_PROJ",
                        message: format!(
                            "Scenery `scen:{}` (palette #{p_idx}) references missing `proj:{}`",
                            pal.tag_id, proj
                        ),
                        target: M2LintTarget::Palette(p_idx),
                        focus_world: None,
                    });
                }
            } else if group == *b"mode"
                && let Ok(mode) = ModelTag::from_bytes(&data)
            {
                let Some(geom_bytes) = read_tag(b"geom", mode.geometry_tag) else {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Error,
                        category: M2LintCategory::TagRefs,
                        code: "M2_MODE_MISSING_GEOM",
                        message: format!(
                            "Model `mode:{}` (palette #{p_idx}) references missing geometry `geom:{}`",
                            pal.tag_id, mode.geometry_tag
                        ),
                        target: M2LintTarget::Palette(p_idx),
                        focus_world: None,
                    });
                    continue;
                };
                if let Ok(geom) = GeometryTag::from_bytes(&geom_bytes)
                    && is_valid_fourcc_ref(geom.texture_tag)
                    && !tag_exists(b"core", geom.texture_tag)
                    && !tag_exists(b".256", geom.texture_tag)
                {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Warning,
                        category: M2LintCategory::TagRefs,
                        code: "M2_GEOM_MISSING_TEX",
                        message: format!(
                            "Geometry `geom:{}` referenced by `mode:{}` has missing texture `{}`",
                            mode.geometry_tag, pal.tag_id, geom.texture_tag
                        ),
                        target: M2LintTarget::Palette(p_idx),
                        focus_world: None,
                    });
                }
            }
        }
    }

    // 3. Markers: bounds, palette indices, duplicates, void/elevation checks
    let max_x = i32::from(mesh.cell_width) * WORLD_UNITS_PER_CELL;
    let max_y = i32::from(mesh.cell_height) * WORLD_UNITS_PER_CELL;
    let mut marker_id_counts: HashMap<u16, Vec<usize>> = HashMap::new();
    let mut marker_focus_by_id: HashMap<u16, [f32; 3]> = HashMap::new();

    for (m_idx, m) in mesh.markers.iter().enumerate() {
        let (wx, wy, wz) = mesh.marker_world_position(m, 1.0);
        let focus = Some([wx, wy, wz]);
        let mid_u16 = m.marker_id as u16;

        if m.marker_id != 0 {
            marker_id_counts.entry(mid_u16).or_default().push(m_idx);
            marker_focus_by_id.entry(mid_u16).or_insert([wx, wy, wz]);
        }

        if m.x < 0 || m.x >= max_x || m.y < 0 || m.y >= max_y {
            issues.push(M2LintIssue {
                severity: M2LintSeverity::Error,
                category: M2LintCategory::Markers,
                code: "M2_MARKER_OUT_OF_BOUNDS",
                message: format!(
                    "Marker #{m_idx} (id={mid_u16}, type={}) at ({:.1}, {:.1}) is outside mesh bounds ({}x{} cells)",
                    m.marker_type,
                    m.x as f32 / MarkerEntry::WORLD_ONE,
                    m.y as f32 / MarkerEntry::WORLD_ONE,
                    mesh.cell_width,
                    mesh.cell_height
                ),
                target: M2LintTarget::Marker(m_idx),
                focus_world: focus,
            });
        } else {
            let cx = (m.x / WORLD_UNITS_PER_CELL) as usize;
            let ry = (m.y / WORLD_UNITS_PER_CELL) as usize;
            if let Some(cell) = mesh.cell_at(cx, ry)
                && (cell.flags & MESH_FLAG_CELL_VOID) != 0
            {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Warning,
                    category: M2LintCategory::Markers,
                    code: "M2_MARKER_IN_VOID_CELL",
                    message: format!(
                        "Marker #{m_idx} (id={mid_u16}) sits inside void cell ({cx}, {ry})"
                    ),
                    target: M2LintTarget::Marker(m_idx),
                    focus_world: focus,
                });
            }
        }

        if m.z < MARKER_UNDERGROUND_LIMIT || m.z > MARKER_SKY_LIMIT {
            issues.push(M2LintIssue {
                severity: M2LintSeverity::Warning,
                category: M2LintCategory::Markers,
                code: "M2_MARKER_EXTREME_Z",
                message: format!(
                    "Marker #{m_idx} (id={mid_u16}) has extreme Z offset ({:.2} cells)",
                    m.z as f32 / MarkerEntry::WORLD_ONE
                ),
                target: M2LintTarget::Marker(m_idx),
                focus_world: focus,
            });
        }

        if m.marker_type != MarkerPaletteEntry::TYPE_OBSERVER
            && m.marker_type != MarkerPaletteEntry::TYPE_WAYPOINT
            && palette_tag_group(m.marker_type).is_some()
        {
            let type_count = palette_by_type.get(&m.marker_type).map_or(0, Vec::len);
            if m.palette_index < 0
                || (usize::try_from(m.palette_index)
                    .ok()
                    .is_none_or(|pi| pi >= type_count && pi >= mesh.palettes.len()))
            {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Error,
                    category: M2LintCategory::Markers,
                    code: "M2_MARKER_BAD_PALETTE_INDEX",
                    message: format!(
                        "Marker #{m_idx} (type={}) references out-of-range palette index {}",
                        m.marker_type, m.palette_index
                    ),
                    target: M2LintTarget::Marker(m_idx),
                    focus_world: focus,
                });
            }
        }
    }

    for (marker_id, indices) in marker_id_counts {
        if indices.len() > 1 {
            let first = indices[0];
            let focus = marker_focus_by_id.get(&marker_id).copied();
            issues.push(M2LintIssue {
                severity: M2LintSeverity::Warning,
                category: M2LintCategory::Markers,
                code: "M2_DUPLICATE_MARKER_ID",
                message: format!(
                    "Duplicate marker ID {marker_id} shared by {} markers (first at #{first})",
                    indices.len()
                ),
                target: M2LintTarget::Marker(first),
                focus_world: focus,
            });
        }
    }

    // 4. Map Actions structural & reference checks
    let ma_count = raw_bytes
        .get(MeshMapActions::HEADER_OFFSET..MeshMapActions::HEADER_OFFSET + 4)
        .map_or(0, |b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if ma_count > 0 {
        match MeshMapActions::from_mesh_bytes(raw_bytes) {
            Err(err) => {
                issues.push(M2LintIssue {
                    severity: M2LintSeverity::Error,
                    category: M2LintCategory::MapActions,
                    code: "M2_MA_PARSE_ERROR",
                    message: format!("Failed to parse Map Actions: {err}"),
                    target: M2LintTarget::MeshHeader,
                    focus_world: None,
                });
            }
            Ok(ma) => {
                let mut valid_action_ids: HashSet<u16> = HashSet::new();
                let mut dup_ids: HashSet<u16> = HashSet::new();
                for act in &ma.actions {
                    if !valid_action_ids.insert(act.identifier) {
                        dup_ids.insert(act.identifier);
                    }
                }
                for id in dup_ids {
                    issues.push(M2LintIssue {
                        severity: M2LintSeverity::Error,
                        category: M2LintCategory::MapActions,
                        code: "M2_MA_DUPLICATE_ID",
                        message: format!("Duplicate Map Action identifier #{id}"),
                        target: M2LintTarget::MapAction(id),
                        focus_world: None,
                    });
                }

                let valid_marker_ids: HashSet<u16> = mesh
                    .markers
                    .iter()
                    .filter(|m| m.marker_id != 0)
                    .map(|m| m.marker_id as u16)
                    .collect();

                for act in &ma.actions {
                    if act.kind < 0 {
                        issues.push(M2LintIssue {
                            severity: M2LintSeverity::Warning,
                            category: M2LintCategory::MapActions,
                            code: "M2_MA_NEGATIVE_KIND",
                            message: format!(
                                "Map Action #{} has negative procedure type {}",
                                act.identifier, act.kind
                            ),
                            target: M2LintTarget::MapAction(act.identifier),
                            focus_world: None,
                        });
                    }
                    for p in &act.parameters {
                        if usize::try_from(p.count).ok().is_some_and(|c| c == 0) {
                            issues.push(M2LintIssue {
                                severity: M2LintSeverity::Info,
                                category: M2LintCategory::MapActions,
                                code: "M2_MA_EMPTY_PARAM",
                                message: format!(
                                    "Map Action #{} parameter `{}` has 0 elements",
                                    act.identifier, p.name
                                ),
                                target: M2LintTarget::MapAction(act.identifier),
                                focus_world: None,
                            });
                            continue;
                        }
                        if p.kind == 3 {
                            for &val in &p.values {
                                let target_id = crate::map_actions::param_value_to_action_id(val);
                                if !valid_action_ids.contains(&target_id) {
                                    issues.push(M2LintIssue {
                                        severity: M2LintSeverity::Error,
                                        category: M2LintCategory::MapActions,
                                        code: "M2_MA_MISSING_ACTION_REF",
                                        message: format!(
                                            "Map Action #{} parameter `{}` references missing action #{target_id}",
                                            act.identifier, p.name
                                        ),
                                        target: M2LintTarget::MapAction(act.identifier),
                                        focus_world: None,
                                    });
                                }
                            }
                        } else if crate::map_actions::parameter_marker_type(p.kind).is_some() {
                            for &val in &p.values {
                                let mid = val as u16;
                                if !valid_marker_ids.contains(&mid) {
                                    issues.push(M2LintIssue {
                                        severity: M2LintSeverity::Warning,
                                        category: M2LintCategory::MapActions,
                                        code: "M2_MA_MISSING_SUBJECT",
                                        message: format!(
                                            "Map Action #{} parameter `{}` references missing marker/subject id {mid}",
                                            act.identifier, p.name
                                        ),
                                        target: M2LintTarget::MapAction(act.identifier),
                                        focus_world: None,
                                    });
                                }
                            }
                        } else if let Some(group) = crate::map_actions::parameter_tag_group(p.kind)
                        {
                            for &val in &p.values {
                                let raw_u32 = val as u32;
                                if raw_u32 == 0 || raw_u32 == u32::MAX {
                                    continue;
                                }
                                let id = FourCC(raw_u32.to_be_bytes());
                                if is_valid_fourcc_ref(id) && !tag_exists(&group.0, id) {
                                    issues.push(M2LintIssue {
                                        severity: M2LintSeverity::Error,
                                        category: M2LintCategory::MapActions,
                                        code: "M2_MA_MISSING_TAG_REF",
                                        message: format!(
                                            "Map Action #{} parameter `{}` references missing tag `{group}:{id}`",
                                            act.identifier, p.name
                                        ),
                                        target: M2LintTarget::MapAction(act.identifier),
                                        focus_world: None,
                                    });
                                }
                            }
                        } else if p.kind == 13 || p.kind == 18 {
                            let stride =
                                mandrake_tag::map_action::MapActionParameter::scalars_per_element(
                                    p.kind,
                                );
                            for chunk in p.values.chunks_exact(stride) {
                                let px = chunk[0];
                                let py = chunk[1];
                                let pz = if stride >= 3 { chunk[2] } else { 0 };
                                let world = [
                                    f32::from(mesh.cell_width) * 0.5
                                        - px as f32 / MarkerEntry::WORLD_ONE,
                                    pz as f32 / MarkerEntry::WORLD_ONE,
                                    py as f32 / MarkerEntry::WORLD_ONE
                                        - f32::from(mesh.cell_height) * 0.5,
                                ];
                                if px < 0 || px >= max_x || py < 0 || py >= max_y {
                                    issues.push(M2LintIssue {
                                        severity: M2LintSeverity::Warning,
                                        category: M2LintCategory::MapActions,
                                        code: "M2_MA_POINT_OOB",
                                        message: format!(
                                            "Map Action #{} point `{}` ({:.1}, {:.1}) lies outside mesh bounds",
                                            act.identifier,
                                            p.name,
                                            px as f32 / MarkerEntry::WORLD_ONE,
                                            py as f32 / MarkerEntry::WORLD_ONE
                                        ),
                                        target: M2LintTarget::MapAction(act.identifier),
                                        focus_world: Some(world),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    M2LintReport {
        mesh_id: Some(mesh.mesh_id),
        issues,
    }
}
