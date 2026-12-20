use std::collections::{HashMap, HashSet};

use mandrake_common::{FourCC, mac_roman};
use mandrake_tag::m3::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3EditableMesh,
};
use mandrake_tag::map_action::{MapActionParameter, MapActionRecord, MeshMapActions};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry};

use crate::catalog::{TagCatalog, TagKey};
use crate::map_script::MAP_ACTION_FLAG_INITIALLY_ACTIVE;
use crate::mesh_edit::{palette_type_label, palette_type_tag_group};
use crate::project::PluginProject;

use super::presets::{DEACTIVATES_OPTIONS, KNOWN_ACTION_TYPES, KNOWN_FORMATIONS};

#[derive(Clone, Debug)]
pub struct ActionSummaryEntry {
    pub index: usize,
    pub id: u16,
    pub id_str: String,
    pub name: String,
    pub name_lower: String,
    pub code: String,
    pub code_lower: String,
    pub indent: u16,
    pub flags: u32,
}

#[derive(Clone, Debug, Default)]
pub struct MapActionsCache {
    pub built_rev: u64,
    pub built_len: usize,
    pub valid: bool,
    pub summaries: Vec<ActionSummaryEntry>,
    pub dup_ids: HashSet<u16>,
    pub id_to_summary_idx: HashMap<u16, usize>,
}

impl MapActionsCache {
    pub fn build(actions: &MeshMapActions, revision: u64) -> Self {
        let mut counts: HashMap<u16, usize> = HashMap::with_capacity(actions.actions.len());
        let mut summaries = Vec::with_capacity(actions.actions.len());
        let mut id_to_summary_idx = HashMap::with_capacity(actions.actions.len());

        for (index, act) in actions.actions.iter().enumerate() {
            *counts.entry(act.identifier).or_insert(0) += 1;
            id_to_summary_idx.entry(act.identifier).or_insert(index);
            let name = action_display_name(act);
            let name_lower = name.to_ascii_lowercase();
            let code = format_action_tag_code(act.tag);
            let code_lower = code.to_ascii_lowercase();
            summaries.push(ActionSummaryEntry {
                index,
                id: act.identifier,
                id_str: act.identifier.to_string(),
                name,
                name_lower,
                code,
                code_lower,
                indent: act.field_1c,
                flags: act.flags,
            });
        }

        let dup_ids = counts
            .into_iter()
            .filter_map(|(id, n)| (n > 1).then_some(id))
            .collect();

        Self {
            built_rev: revision,
            built_len: actions.actions.len(),
            valid: true,
            summaries,
            dup_ids,
            id_to_summary_idx,
        }
    }

    pub fn is_fresh(&self, actions: &MeshMapActions, revision: u64) -> bool {
        self.valid && self.built_rev == revision && self.built_len == actions.actions.len()
    }
}

pub fn format_action_tag_code(tag: u32) -> String {
    if tag == u32::MAX {
        return "none".to_owned();
    }
    let bytes = tag.to_be_bytes();
    if bytes.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("{tag:#010x}")
    }
}

pub fn action_type_display(tag: u32) -> String {
    if let Some(known) = KNOWN_ACTION_TYPES.iter().find(|k| k.tag == tag) {
        format!("{} — {}", known.code, known.label)
    } else {
        format!("{} (Custom)", format_action_tag_code(tag))
    }
}

pub fn deactivates_label(kind: i16) -> String {
    DEACTIVATES_OPTIONS
        .iter()
        .find(|&&(k, _)| k == kind)
        .map(|&(_, l)| l.to_owned())
        .unwrap_or_else(|| format!("Custom ({kind})"))
}

pub fn formation_label(id: i32) -> String {
    KNOWN_FORMATIONS
        .iter()
        .find(|&&(k, _)| k == id)
        .map(|&(_, name)| format!("{id} — {name}"))
        .unwrap_or_else(|| format!("{id} — Custom"))
}

pub fn parameter_kind_label(kind: i16) -> &'static str {
    match kind {
        0 => "Flag (bool)",
        1 => "String",
        2 => "Monster Marker",
        3 => "Action Ref",
        4 => "Angle (deg)",
        5 => "Integer",
        6 => "Distance (WU)",
        7 => "Field 4CC",
        8 => "Fixed (16.16)",
        9 => "Proj Group Tag (prgr)",
        10 => "String List Tag (stli)",
        11 => "Sound Tag (soun)",
        12 => "Projectile Tag (proj)",
        13 => "Point 2D (WU)",
        14 => "Rect 2D (WU)",
        15 => "Object Marker",
        16 => "Model Marker",
        17 => "Sound Source Marker",
        18 => "Point 3D (WU)",
        19 => "LPGR Marker",
        20 => "Model Anim Marker",
        21 => "Scenery Marker",
        22 => "Scenery Tag (scen)",
        _ => "Unknown",
    }
}

pub fn parameter_tag_group(kind: i16) -> Option<FourCC> {
    match kind {
        9 => Some(FourCC(*b"prgr")),
        10 => Some(FourCC(*b"stli")),
        11 => Some(FourCC(*b"soun")),
        12 => Some(FourCC(*b"proj")),
        22 => Some(FourCC(*b"scen")),
        _ => None,
    }
}

pub fn parameter_marker_type(kind: i16) -> Option<i16> {
    match kind {
        2 => Some(MarkerPaletteEntry::TYPE_UNIT),
        15 => Some(M3_MARKER_TYPE_PROJECTILE),
        16 => Some(MarkerPaletteEntry::TYPE_MODEL),
        17 => Some(MarkerPaletteEntry::TYPE_SOUND),
        19 => Some(M3_MARKER_TYPE_LOCAL_PROJ_GROUP),
        20 => Some(MarkerPaletteEntry::TYPE_MODEL_ANIM),
        21 => Some(MarkerPaletteEntry::TYPE_SCENERY),
        _ => None,
    }
}

pub fn is_marker_param_kind(kind: i16) -> bool {
    parameter_marker_type(kind).is_some()
}

pub fn angle_raw_to_deg(raw: i32) -> f32 {
    f32::from((raw as i16) as u16) * 360.0 / 65536.0
}

pub fn angle_deg_to_raw(deg: f32) -> i32 {
    let raw = (deg.rem_euclid(360.0) / 360.0 * 65536.0).round() as i64;
    i32::from((raw as u16) as i16)
}

pub fn action_id_to_param_value(id: u16) -> i32 {
    i32::from(id as i16)
}

pub fn param_value_to_action_id(val: i32) -> u16 {
    (val as i16) as u16
}

pub fn decode_string_param(param: &MapActionParameter) -> String {
    let bytes: Vec<u8> = param.values.iter().map(|&v| v as u8).collect();
    mac_roman::decode_c(&bytes)
}

pub fn encode_string_param(param: &mut MapActionParameter, text: &str) {
    let mut bytes = mac_roman::encode(text);
    bytes.push(0);
    param.count = bytes.len().min(i16::MAX as usize) as i16;
    param.values = bytes
        .into_iter()
        .take(param.count as usize)
        .map(i32::from)
        .collect();
}

pub fn action_display_name(action: &MapActionRecord) -> String {
    action
        .parameters
        .iter()
        .find(|p| p.kind == 1 && p.name == FourCC(*b"name"))
        .map(decode_string_param)
        .unwrap_or_default()
}

pub fn set_action_name(action: &mut MapActionRecord, name: &str) {
    let existing = action
        .parameters
        .iter()
        .position(|p| p.kind == 1 && p.name == FourCC(*b"name"));
    if name.is_empty() {
        if let Some(idx) = existing {
            action.parameters.remove(idx);
        }
        return;
    }
    if let Some(idx) = existing {
        encode_string_param(&mut action.parameters[idx], name);
    } else {
        let mut p = MapActionParameter {
            kind: 1,
            count: 0,
            name: FourCC(*b"name"),
            values: Vec::new(),
        };
        encode_string_param(&mut p, name);
        action.parameters.insert(0, p);
    }
}

pub fn next_unique_action_id(actions: &MeshMapActions) -> u16 {
    let used: HashSet<u16> = actions.actions.iter().map(|a| a.identifier).collect();
    if let Some(max_id) = actions.actions.iter().map(|a| a.identifier).max()
        && let Some(candidate) = max_id.checked_add(1)
        && candidate != 0
        && !used.contains(&candidate)
    {
        return candidate;
    }
    for id in 1..=u16::MAX {
        if !used.contains(&id) {
            return id;
        }
    }
    1
}

pub fn duplicate_action_ids(actions: &MeshMapActions) -> HashSet<u16> {
    let mut counts: HashMap<u16, usize> = HashMap::new();
    for a in &actions.actions {
        *counts.entry(a.identifier).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .filter_map(|(id, n)| (n > 1).then_some(id))
        .collect()
}

pub fn default_parameter(kind: i16, name: FourCC) -> MapActionParameter {
    match kind {
        0 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![1],
        },
        1 => {
            let mut p = MapActionParameter {
                kind,
                count: 0,
                name,
                values: Vec::new(),
            };
            encode_string_param(&mut p, "");
            p
        }
        7 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![u32::from_be_bytes(*b"subj") as i32],
        },
        9..=12 | 22 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![u32::MAX as i32],
        },
        13 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![0, 0],
        },
        14 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![0, 0, 512, 512],
        },
        18 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![0, 0, 0],
        },
        2 | 3 | 15..=17 | 19..=21 => MapActionParameter {
            kind,
            count: 0,
            name,
            values: Vec::new(),
        },
        4 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![0],
        },
        5 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![0],
        },
        6 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![512],
        },
        8 => MapActionParameter {
            kind,
            count: 1,
            name,
            values: vec![65536],
        },
        _ => MapActionParameter {
            kind,
            count: 0,
            name,
            values: Vec::new(),
        },
    }
}

pub fn add_default_element(param: &mut MapActionParameter) {
    if param.count < 0 {
        param.count = 0;
        param.values.clear();
    }
    let Some(next_count) = param.count.checked_add(1) else {
        return;
    };
    match param.kind {
        0 => param.values.push(1),
        1 => param.values.push(0),
        7 => param.values.push(u32::from_be_bytes(*b"subj") as i32),
        9..=12 | 22 => param.values.push(u32::MAX as i32),
        13 => param.values.extend_from_slice(&[0, 0]),
        14 => param.values.extend_from_slice(&[0, 0, 512, 512]),
        18 => param.values.extend_from_slice(&[0, 0, 0]),
        6 => param.values.push(512),
        8 => param.values.push(65536),
        _ => param.values.push(0),
    }
    param.count = next_count;
}

pub fn remove_element_at(param: &mut MapActionParameter, elem_idx: usize) {
    if param.count <= 0 {
        return;
    }
    let scalars = MapActionParameter::scalars_per_element(param.kind);
    let start = elem_idx.saturating_mul(scalars);
    let end = start.saturating_add(scalars);
    if end <= param.values.len() {
        param.values.drain(start..end);
        param.count = (param.values.len() / scalars.max(1)) as i16;
    }
}

pub fn make_new_action(actions: &MeshMapActions) -> MapActionRecord {
    let mut rec = MapActionRecord {
        identifier: next_unique_action_id(actions),
        kind: 0,
        tag: u32::MAX,
        flags: MAP_ACTION_FLAG_INITIALLY_ACTIVE,
        delay: 0,
        delay_range: 0,
        field_1c: 0,
        time: 0,
        param_offset: 0,
        param_size: 0,
        parameters: Vec::new(),
    };
    set_action_name(&mut rec, "New Action");
    rec
}

pub fn duplicate_action_record(
    actions: &MeshMapActions,
    source_idx: usize,
) -> Option<MapActionRecord> {
    let mut dup = actions.actions.get(source_idx)?.clone();
    dup.identifier = next_unique_action_id(actions);
    let name = action_display_name(&dup);
    if !name.is_empty() {
        set_action_name(&mut dup, &format!("{name} (Copy)"));
    }
    Some(dup)
}

pub fn format_marker_entry_label(
    editable: &M3EditableMesh,
    marker: &MarkerEntry,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
) -> String {
    let ty_label = palette_type_label(marker.marker_type);
    if let Some(pal) = editable.mesh.palette_for_marker(marker) {
        let tag_label = palette_type_tag_group(pal.marker_type)
            .and_then(|grp| {
                let key = TagKey::new(grp, pal.tag_id);
                project
                    .get_tag(key)
                    .map(|t| t.header.name_as_str().into_owned())
                    .or_else(|| catalog.and_then(|c| c.get(key)).map(|e| e.name.clone()))
            })
            .unwrap_or_else(|| {
                if u32::from_be_bytes(pal.tag_id.0) == u32::MAX {
                    "observer".to_owned()
                } else {
                    pal.tag_id.to_string()
                }
            });
        format!("{ty_label} · {tag_label} (T:{})", pal.team_index())
    } else {
        format!("{ty_label} (pal #{})", marker.palette_index)
    }
}

pub fn resolve_marker_label(
    editable: &M3EditableMesh,
    kind: i16,
    marker_id: i16,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
) -> Option<String> {
    let preferred_type = parameter_marker_type(kind);
    let marker = editable
        .mesh
        .markers
        .iter()
        .find(|m| m.marker_id == marker_id && preferred_type.is_none_or(|ty| m.marker_type == ty))
        .or_else(|| {
            editable
                .mesh
                .markers
                .iter()
                .find(|m| m.marker_id == marker_id)
        })?;
    Some(format_marker_entry_label(
        editable, marker, project, catalog,
    ))
}

pub(super) fn resolve_marker_labels_batch(
    editable: &M3EditableMesh,
    kind: i16,
    values: &[i32],
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
) -> HashMap<i16, String> {
    if values.is_empty() {
        return HashMap::new();
    }
    let preferred_type = parameter_marker_type(kind);
    let wanted: HashSet<i16> = values.iter().map(|&v| v as i16).collect();
    let mut matched: HashMap<i16, (&MarkerEntry, bool)> = HashMap::with_capacity(wanted.len());
    for m in &editable.mesh.markers {
        if !wanted.contains(&m.marker_id) {
            continue;
        }
        let is_preferred = preferred_type.is_none_or(|ty| m.marker_type == ty);
        match matched.get(&m.marker_id) {
            Some(&(_, true)) => {}
            Some(&(_, false)) if is_preferred => {
                matched.insert(m.marker_id, (m, true));
            }
            Some(_) => {}
            None => {
                matched.insert(m.marker_id, (m, is_preferred));
            }
        }
    }
    matched
        .into_iter()
        .map(|(id, (m, _))| (id, format_marker_entry_label(editable, m, project, catalog)))
        .collect()
}

pub fn find_mesh_marker_indices_for_param(
    editable: &M3EditableMesh,
    kind: i16,
    values: &[i32],
) -> HashSet<usize> {
    let preferred_type = parameter_marker_type(kind);
    let wanted: HashSet<i16> = values.iter().map(|&v| v as i16).collect();
    if wanted.is_empty() {
        return HashSet::new();
    }
    let mut typed_matches = HashSet::new();
    let mut any_matches = HashSet::new();
    for (idx, m) in editable.mesh.markers.iter().enumerate() {
        if wanted.contains(&m.marker_id) {
            any_matches.insert(idx);
            if preferred_type.is_none_or(|ty| m.marker_type == ty) {
                typed_matches.insert(idx);
            }
        }
    }
    if !typed_matches.is_empty() {
        typed_matches
    } else {
        any_matches
    }
}

pub fn append_selected_markers_to_param(
    editable: &M3EditableMesh,
    selected_markers: &HashSet<usize>,
    param: &mut MapActionParameter,
) -> (usize, usize) {
    if param.count < 0 {
        param.count = 0;
        param.values.clear();
    }
    let mut indices: Vec<usize> = selected_markers.iter().copied().collect();
    indices.sort_unstable();
    let mut existing: HashSet<i32> = param.values.iter().copied().collect();
    let mut added = 0usize;
    let mut skipped_zero = 0usize;
    for idx in indices {
        let Some(m) = editable.mesh.markers.get(idx) else {
            continue;
        };
        if m.marker_id == 0 {
            skipped_zero += 1;
            continue;
        }
        let val = i32::from(m.marker_id);
        if existing.insert(val) {
            param.values.push(val);
            added += 1;
        }
    }
    param.count = param.values.len().min(i16::MAX as usize) as i16;
    (added, skipped_zero)
}

pub fn append_selected_marker_pos_to_param(
    editable: &M3EditableMesh,
    selected_markers: &HashSet<usize>,
    param: &mut MapActionParameter,
) -> usize {
    let mut indices: Vec<usize> = selected_markers
        .iter()
        .copied()
        .filter(|&i| i < editable.mesh.markers.len())
        .collect();
    indices.sort_unstable();
    if indices.is_empty() {
        return 0;
    }
    if param.count < 0 {
        param.count = 0;
        param.values.clear();
    }
    match param.kind {
        13 => {
            let mut added = 0;
            for idx in indices {
                let m = &editable.mesh.markers[idx];
                param.values.extend_from_slice(&[m.x, m.y]);
                added += 1;
            }
            param.count = (param.values.len() / 2).min(i16::MAX as usize) as i16;
            added
        }
        18 => {
            let mut added = 0;
            for idx in indices {
                let m = &editable.mesh.markers[idx];
                param.values.extend_from_slice(&[m.x, m.y, m.z]);
                added += 1;
            }
            param.count = (param.values.len() / 3).min(i16::MAX as usize) as i16;
            added
        }
        14 => {
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            for &idx in &indices {
                let m = &editable.mesh.markers[idx];
                min_x = min_x.min(m.x);
                min_y = min_y.min(m.y);
                max_x = max_x.max(m.x);
                max_y = max_y.max(m.y);
            }
            if indices.len() == 1 {
                min_x = min_x.saturating_sub(512);
                min_y = min_y.saturating_sub(512);
                max_x = max_x.saturating_add(512);
                max_y = max_y.saturating_add(512);
            }
            param
                .values
                .extend_from_slice(&[min_x, min_y, max_x, max_y]);
            param.count = (param.values.len() / 4).min(i16::MAX as usize) as i16;
            1
        }
        _ => 0,
    }
}

pub(super) fn format_fourcc_editable(fcc: FourCC) -> String {
    if fcc.0.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        String::from_utf8_lossy(&fcc.0).into_owned()
    } else {
        format!("{:#010x}", u32::from_be_bytes(fcc.0))
    }
}
