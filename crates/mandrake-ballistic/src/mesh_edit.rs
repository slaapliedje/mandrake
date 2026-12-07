use std::collections::{HashMap, HashSet};
use std::f32::consts::PI;

use anyhow::{Result, bail};
use mandrake_common::FourCC;
use mandrake_m3_render::m3_cell_render_height;
use mandrake_tag::archive_writer::MonolithTag;
use mandrake_tag::header::SBTagHeader;
use mandrake_tag::m3::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3_MAX_SUBMESH_DIM, M3EditableMesh,
    M3MarkerExtra, slice_colormap_to_txst,
};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry, Myth2Cell};
use mandrake_tag::stli::StringListTag;

use crate::catalog::TagKey;
use crate::defaults::{default_payload_for_group, default_tag_version};
use crate::picking::{ClickTarget, MESH_FLAG_CELL_IS_MEDIA, MESH_FLAG_VERTEX_IS_MEDIA};
use crate::project::PluginProject;
use crate::undo::{MeshEditCommand, snapshot_markers};

pub const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
pub const MARKER_FLAG_STONE: u32 = 0x0002;
pub const MARKER_FLAG_DETONATES_IMMEDIATELY: u32 = 0x0004;
pub const MARKER_FLAG_INVISIBLE_OBSERVER: u32 = 0x0008;
pub const MARKER_FLAG_NETGAME_TARGET: u32 = 0x0010;

pub const PALETTE_FLAG_UNCONTROLLABLE: i16 = 0x0001;
pub const PALETTE_FLAG_MAY_BE_TRADED: i16 = 0x0002;
pub const PALETTE_FLAG_MAY_USE_VETERANS: i16 = 0x0004;
pub const PALETTE_FLAG_MUST_USE_VETERANS: i16 = 0x0008;
pub const PALETTE_FLAG_AMBIENT_LIFE: i16 = 0x0010;
pub const PALETTE_FLAG_HUNTED_CREATURE: i16 = 0x0020;

pub const NETGAME_TYPE_NAMES: [&str; 14] = [
    "Body Count",
    "Steal the Bacon",
    "Last Man on the Hill",
    "Scavenger Hunt",
    "Flag Rally",
    "Capture the Flag",
    "Balls on Parade",
    "Territories",
    "Captures",
    "King of the Hill",
    "Stampede!",
    "Assassination",
    "Hunting",
    "Custom",
];

pub const PALETTE_TYPE_OPTIONS: [(i16, &str, Option<FourCC>); 6] = [
    (
        MarkerPaletteEntry::TYPE_UNIT,
        "Units",
        Some(FourCC(*b"unit")),
    ),
    (
        MarkerPaletteEntry::TYPE_SCENERY,
        "Scenery",
        Some(FourCC(*b"scen")),
    ),
    (MarkerPaletteEntry::TYPE_OBSERVER, "Observers", None),
    (
        MarkerPaletteEntry::TYPE_SOUND,
        "Sounds",
        Some(FourCC(*b"amso")),
    ),
    (
        M3_MARKER_TYPE_PROJECTILE,
        "Projectiles",
        Some(FourCC(*b"proj")),
    ),
    (
        M3_MARKER_TYPE_LOCAL_PROJ_GROUP,
        "LPGRs",
        Some(FourCC(*b"lpgr")),
    ),
];

pub const MESH_PIXELS_PER_SUBMESH: u32 = 252;
pub const MESH_MIN_PIXELS: u32 = MESH_PIXELS_PER_SUBMESH;
pub const MESH_MAX_PIXELS: u32 = MESH_PIXELS_PER_SUBMESH * M3_MAX_SUBMESH_DIM as u32;

pub fn palette_type_label(marker_type: i16) -> &'static str {
    for &(ty, label, _) in &PALETTE_TYPE_OPTIONS {
        if ty == marker_type {
            return label;
        }
    }
    match marker_type {
        MarkerPaletteEntry::TYPE_MODEL => "Models",
        MarkerPaletteEntry::TYPE_MODEL_ANIM => "Model Animations",
        _ => "Other",
    }
}

pub fn palette_type_tag_group(marker_type: i16) -> Option<FourCC> {
    for &(ty, _, group) in &PALETTE_TYPE_OPTIONS {
        if ty == marker_type {
            return group;
        }
    }
    match marker_type {
        MarkerPaletteEntry::TYPE_MODEL => Some(FourCC(*b"geom")),
        MarkerPaletteEntry::TYPE_MODEL_ANIM => Some(FourCC(*b"anim")),
        _ => None,
    }
}

pub fn palette_extra_flags(entry: &MarkerPaletteEntry) -> u32 {
    u32::from_be_bytes([
        entry.user_data[4],
        entry.user_data[5],
        entry.user_data[6],
        entry.user_data[7],
    ])
}

pub fn set_palette_team_and_extra_flags(
    entry: &mut MarkerPaletteEntry,
    team_index: i16,
    extra_flags: u32,
) {
    entry.user_data[0..2].copy_from_slice(&team_index.to_be_bytes());
    entry.user_data[4..8].copy_from_slice(&extra_flags.to_be_bytes());
}

pub fn make_palette_entry(
    marker_type: i16,
    tag_id: FourCC,
    team_index: i16,
    flags: i16,
    extra_flags: u32,
) -> MarkerPaletteEntry {
    let mut entry = MarkerPaletteEntry {
        marker_type,
        flags,
        tag_id,
        user_data: [0u8; 24],
    };
    set_palette_team_and_extra_flags(&mut entry, team_index, extra_flags);
    entry
}

pub fn angle_to_degrees(angle: i16) -> f32 {
    f32::from(angle as u16) * 360.0 / 65536.0
}

pub fn degrees_to_angle(deg: f32) -> i16 {
    let norm = deg.rem_euclid(360.0);
    ((norm / 360.0) * 65536.0).round() as i64 as u16 as i16
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MeshEditTool {
    #[default]
    PullGrid,
    SmoothGrid,
    BandGrid,
    TerrainType,
    WaterMedia,
    BandMarkers,
    ColormapPaint,
}

impl MeshEditTool {
    pub const ALL: [Self; 7] = [
        Self::PullGrid,
        Self::SmoothGrid,
        Self::BandGrid,
        Self::TerrainType,
        Self::WaterMedia,
        Self::BandMarkers,
        Self::ColormapPaint,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::PullGrid => "Pull Grid",
            Self::SmoothGrid => "Smooth / Unsmooth",
            Self::BandGrid => "Band Grid",
            Self::TerrainType => "Terrain Type",
            Self::WaterMedia => "Water / Media",
            Self::BandMarkers => "Band Markers",
            Self::ColormapPaint => "Colormap Paint",
        }
    }

    pub const fn cycle_next(self) -> Self {
        match self {
            Self::PullGrid => Self::SmoothGrid,
            Self::SmoothGrid => Self::BandGrid,
            Self::BandGrid => Self::TerrainType,
            Self::TerrainType => Self::WaterMedia,
            Self::WaterMedia => Self::BandMarkers,
            Self::BandMarkers => Self::ColormapPaint,
            Self::ColormapPaint => Self::PullGrid,
        }
    }

    pub const fn uses_brush_cursor(self) -> bool {
        matches!(
            self,
            Self::PullGrid
                | Self::SmoothGrid
                | Self::TerrainType
                | Self::WaterMedia
                | Self::ColormapPaint
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BrushShape {
    #[default]
    Round,
    Square,
}

impl BrushShape {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Round => "Round",
            Self::Square => "Square",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AxisMode {
    #[default]
    Local,
    World,
}

impl AxisMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local Axis",
            Self::World => "World Axis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifyMask {
    pub render: bool,
    pub physics: bool,
    pub media: bool,
    pub markers_with_mesh: bool,
}

impl Default for ModifyMask {
    fn default() -> Self {
        Self {
            render: true,
            physics: true,
            media: false,
            markers_with_mesh: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushSettings {
    pub shape: BrushShape,
    pub radius: f32,
    pub softness: f32,
    pub clamp_min_enabled: bool,
    pub clamp_min: f32,
    pub clamp_max_enabled: bool,
    pub clamp_max: f32,
    pub click_target: ClickTarget,
    pub modify: ModifyMask,
    pub target_terrain_type: u8,
    pub target_media_height: i16,
    pub axis_mode: AxisMode,
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self {
            shape: BrushShape::Round,
            radius: 4.0,
            softness: 0.75,
            clamp_min_enabled: false,
            clamp_min: -16.0,
            clamp_max_enabled: false,
            clamp_max: 16.0,
            click_target: ClickTarget::Render,
            modify: ModifyMask::default(),
            target_terrain_type: 6,
            target_media_height: 0,
            axis_mode: AxisMode::Local,
        }
    }
}

impl BrushSettings {
    pub fn adjust_radius(&mut self, delta: f32) {
        self.radius = (self.radius + delta).clamp(0.5, 32.0);
    }

    pub fn adjust_softness(&mut self, delta: f32) {
        self.softness = (self.softness + delta).clamp(0.0, 1.0);
    }

    pub fn clamp_height_units(&self, val: i32) -> i16 {
        let mut v = val;
        if self.clamp_min_enabled {
            let lo = (self.clamp_min * 512.0).round() as i32;
            v = v.max(lo);
        }
        if self.clamp_max_enabled {
            let hi = (self.clamp_max * 512.0).round() as i32;
            v = v.min(hi);
        }
        v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    }
}

pub fn brush_weight(dx: f32, dy: f32, shape: BrushShape, radius: f32, softness: f32) -> f32 {
    if radius <= 1e-4 {
        return 0.0;
    }
    let dist = match shape {
        BrushShape::Round => dx.hypot(dy),
        BrushShape::Square => dx.abs().max(dy.abs()),
    };
    if dist >= radius {
        return 0.0;
    }
    if dist <= 1e-6 || softness <= 1e-4 {
        return 1.0;
    }
    let norm = (dist / radius).clamp(0.0, 1.0);
    let soft = softness.clamp(0.0, 1.0);
    let mc = PI * (0.005 + 0.95 * soft);
    let denom = 1.0 - mc.cos();
    if denom.abs() < 1e-6 {
        return 1.0;
    }
    (1.0 - (1.0 - (mc * norm).cos()) / denom).clamp(0.0, 1.0)
}

fn cell_render_height_i32(cell: &Myth2Cell) -> i32 {
    m3_cell_render_height(cell)
}

fn set_cell_heights(
    cell: &mut Myth2Cell,
    start: &Myth2Cell,
    delta_units: i32,
    settings: &BrushSettings,
) {
    let old_render = cell_render_height_i32(start);
    let new_phys = if settings.modify.physics {
        settings.clamp_height_units(i32::from(start.physical_height) + delta_units)
    } else {
        start.physical_height
    };
    let new_render = if settings.modify.render {
        i32::from(settings.clamp_height_units(old_render + delta_units))
    } else {
        old_render
    };
    cell.physical_height = new_phys;
    cell.model_index = (new_render - i32::from(new_phys) - 1)
        .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    if settings.modify.media {
        cell.media_height =
            settings.clamp_height_units(i32::from(start.media_height) + delta_units);
    }
}

fn set_cell_heights_lerp(
    cell: &mut Myth2Cell,
    start: &Myth2Cell,
    target_phys: f32,
    target_render: f32,
    target_media: f32,
    t: f32,
    settings: &BrushSettings,
) {
    let old_render = cell_render_height_i32(start) as f32;
    let new_phys = if settings.modify.physics {
        let interp =
            f32::from(start.physical_height) + t * (target_phys - f32::from(start.physical_height));
        settings.clamp_height_units(interp.round() as i32)
    } else {
        start.physical_height
    };
    let new_render = if settings.modify.render {
        let interp = old_render + t * (target_render - old_render);
        i32::from(settings.clamp_height_units(interp.round() as i32))
    } else {
        old_render.round() as i32
    };
    cell.physical_height = new_phys;
    cell.model_index = (new_render - i32::from(new_phys) - 1)
        .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    if settings.modify.media {
        let interp =
            f32::from(start.media_height) + t * (target_media - f32::from(start.media_height));
        cell.media_height = settings.clamp_height_units(interp.round() as i32);
    }
}

fn markers_over_cells(
    editable: &M3EditableMesh,
    cell_set: &HashSet<usize>,
) -> Vec<(usize, i32, i16)> {
    let cw = usize::from(editable.mesh.cell_width);
    let ch = usize::from(editable.mesh.cell_height);
    if cw == 0 || ch == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, m) in editable.mesh.markers.iter().enumerate() {
        let cx = (m.x >> 9).clamp(0, cw.saturating_sub(1) as i32) as usize;
        let cy = (m.y >> 9).clamp(0, ch.saturating_sub(1) as i32) as usize;
        let mut touches = false;
        for dr in 0..=1usize {
            for dc in 0..=1usize {
                let c = (cx + dc).min(cw - 1);
                let r = (cy + dr).min(ch - 1);
                if cell_set.contains(&(r * cw + c)) {
                    touches = true;
                }
            }
        }
        if touches {
            let h = editable.marker_height(idx);
            out.push((idx, m.z, h));
        }
    }
    out
}

fn sync_markers_after_terrain_change(
    editable: &mut M3EditableMesh,
    affected: &[(usize, i32, i16)],
    modify: ModifyMask,
) {
    if !modify.physics || affected.is_empty() {
        return;
    }
    if editable.marker_extras.len() < editable.mesh.markers.len() {
        editable
            .marker_extras
            .resize(editable.mesh.markers.len(), M3MarkerExtra::default());
    }
    for &(idx, orig_z, orig_h) in affected {
        let Some(m) = editable.mesh.markers.get(idx) else {
            continue;
        };
        let ground = (editable
            .mesh
            .terrain_height_at(m.x as f32 / 512.0, m.y as f32 / 512.0)
            * 512.0)
            .round() as i32;
        if modify.markers_with_mesh {
            editable.mesh.markers[idx].z = ground + i32::from(orig_h);
            editable.marker_extras[idx].height = orig_h;
        } else {
            editable.mesh.markers[idx].z = orig_z;
            editable.marker_extras[idx].height =
                (orig_z - ground).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    }
}

fn build_marker_height_diffs(
    editable: &M3EditableMesh,
    affected: &[(usize, i32, i16)],
) -> Vec<(usize, i32, i16, i32, i16)> {
    let mut diffs = Vec::new();
    for &(idx, old_z, old_h) in affected {
        let Some(m) = editable.mesh.markers.get(idx) else {
            continue;
        };
        let new_z = m.z;
        let new_h = editable.marker_height(idx);
        if new_z != old_z || new_h != old_h {
            diffs.push((idx, old_z, old_h, new_z, new_h));
        }
    }
    diffs
}

#[derive(Clone, Debug)]
pub struct PullGridSession {
    cells: Vec<(usize, f32, Myth2Cell)>,
    affected_markers: Vec<(usize, i32, i16)>,
    settings: BrushSettings,
}

impl PullGridSession {
    pub fn begin(
        editable: &M3EditableMesh,
        center_col: f32,
        center_row: f32,
        settings: BrushSettings,
    ) -> Option<Self> {
        let cw = usize::from(editable.mesh.cell_width);
        let ch = usize::from(editable.mesh.cell_height);
        if cw == 0 || ch == 0 {
            return None;
        }
        let r_ceil = settings.radius.ceil() as isize;
        let c0 = (center_col.floor() as isize - r_ceil).max(0) as usize;
        let c1 = (center_col.ceil() as isize + r_ceil).min(cw as isize - 1) as usize;
        let r0 = (center_row.floor() as isize - r_ceil).max(0) as usize;
        let r1 = (center_row.ceil() as isize + r_ceil).min(ch as isize - 1) as usize;

        let mut cells = Vec::new();
        let mut cell_set = HashSet::new();
        for r in r0..=r1 {
            for c in c0..=c1 {
                let w = brush_weight(
                    c as f32 - center_col,
                    r as f32 - center_row,
                    settings.shape,
                    settings.radius,
                    settings.softness,
                );
                if w > 0.0 {
                    let idx = r * cw + c;
                    if let Some(&cell) = editable.mesh.cells.get(idx) {
                        cells.push((idx, w, cell));
                        cell_set.insert(idx);
                    }
                }
            }
        }
        if cells.is_empty() {
            return None;
        }
        let affected_markers = markers_over_cells(editable, &cell_set);
        Some(Self {
            cells,
            affected_markers,
            settings,
        })
    }

    pub fn apply_delta(&self, editable: &mut M3EditableMesh, delta_world: f32) {
        for &(idx, weight, start) in &self.cells {
            if let Some(cell) = editable.mesh.cells.get_mut(idx) {
                let delta_units = (delta_world * weight * 512.0).round() as i32;
                set_cell_heights(cell, &start, delta_units, &self.settings);
            }
        }
        sync_markers_after_terrain_change(editable, &self.affected_markers, self.settings.modify);
    }

    pub fn finish(self, editable: &M3EditableMesh) -> MeshEditCommand {
        let mut changes = Vec::new();
        for (idx, _, start) in self.cells {
            if let Some(&after) = editable.mesh.cells.get(idx)
                && after != start
            {
                changes.push((idx, start, after));
            }
        }
        let marker_heights = build_marker_height_diffs(editable, &self.affected_markers);
        MeshEditCommand::Cells {
            label: "Pull Grid".to_owned(),
            changes,
            marker_heights,
            affects_water: self.settings.modify.media,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SmoothGridSession {
    cells: Vec<(usize, f32, Myth2Cell)>,
    affected_markers: Vec<(usize, i32, i16)>,
    target_phys: f32,
    target_render: f32,
    target_media: f32,
    settings: BrushSettings,
}

impl SmoothGridSession {
    pub fn begin(
        editable: &M3EditableMesh,
        center_col: f32,
        center_row: f32,
        settings: BrushSettings,
    ) -> Option<Self> {
        let pull = PullGridSession::begin(editable, center_col, center_row, settings)?;
        let mut sum_w = 0.0f32;
        let mut sum_phys = 0.0f32;
        let mut sum_render = 0.0f32;
        let mut sum_media = 0.0f32;
        for &(_, w, cell) in &pull.cells {
            sum_w += w;
            sum_phys += f32::from(cell.physical_height) * w;
            sum_render += cell_render_height_i32(&cell) as f32 * w;
            sum_media += f32::from(cell.media_height) * w;
        }
        if sum_w <= 1e-6 {
            return None;
        }
        Some(Self {
            cells: pull.cells,
            affected_markers: pull.affected_markers,
            target_phys: sum_phys / sum_w,
            target_render: sum_render / sum_w,
            target_media: sum_media / sum_w,
            settings,
        })
    }

    pub fn apply_delta(&self, editable: &mut M3EditableMesh, delta_world: f32) {
        let denom = (1.5 * self.settings.radius).max(1.0);
        let factor = delta_world / denom;
        for &(idx, weight, start) in &self.cells {
            if let Some(cell) = editable.mesh.cells.get_mut(idx) {
                let d = (factor * weight).clamp(-2.0, 1.0);
                set_cell_heights_lerp(
                    cell,
                    &start,
                    self.target_phys,
                    self.target_render,
                    self.target_media,
                    d,
                    &self.settings,
                );
            }
        }
        sync_markers_after_terrain_change(editable, &self.affected_markers, self.settings.modify);
    }

    pub fn finish(self, editable: &M3EditableMesh) -> MeshEditCommand {
        let mut changes = Vec::new();
        for (idx, _, start) in self.cells {
            if let Some(&after) = editable.mesh.cells.get(idx)
                && after != start
            {
                changes.push((idx, start, after));
            }
        }
        let marker_heights = build_marker_height_diffs(editable, &self.affected_markers);
        MeshEditCommand::Cells {
            label: "Smooth / Unsmooth".to_owned(),
            changes,
            marker_heights,
            affects_water: self.settings.modify.media,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BandGridSession {
    cells: Vec<(usize, Myth2Cell)>,
    affected_markers: Vec<(usize, i32, i16)>,
    settings: BrushSettings,
}

impl BandGridSession {
    pub fn begin(
        editable: &M3EditableMesh,
        selected_cells: &HashSet<usize>,
        settings: BrushSettings,
    ) -> Option<Self> {
        if selected_cells.is_empty() {
            return None;
        }
        let mut cells = Vec::with_capacity(selected_cells.len());
        for &idx in selected_cells {
            if let Some(&cell) = editable.mesh.cells.get(idx) {
                cells.push((idx, cell));
            }
        }
        if cells.is_empty() {
            return None;
        }
        let affected_markers = markers_over_cells(editable, selected_cells);
        Some(Self {
            cells,
            affected_markers,
            settings,
        })
    }

    pub fn apply_delta(&self, editable: &mut M3EditableMesh, delta_world: f32) {
        let delta_units = (delta_world * 512.0).round() as i32;
        for &(idx, start) in &self.cells {
            if let Some(cell) = editable.mesh.cells.get_mut(idx) {
                set_cell_heights(cell, &start, delta_units, &self.settings);
            }
        }
        sync_markers_after_terrain_change(editable, &self.affected_markers, self.settings.modify);
    }

    pub fn finish(self, editable: &M3EditableMesh) -> MeshEditCommand {
        let mut changes = Vec::new();
        for (idx, start) in self.cells {
            if let Some(&after) = editable.mesh.cells.get(idx)
                && after != start
            {
                changes.push((idx, start, after));
            }
        }
        let marker_heights = build_marker_height_diffs(editable, &self.affected_markers);
        MeshEditCommand::Cells {
            label: "Band Grid Elevate".to_owned(),
            changes,
            marker_heights,
            affects_water: self.settings.modify.media,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CellPaintStroke {
    label: String,
    originals: HashMap<usize, Myth2Cell>,
    affects_water: bool,
}

impl CellPaintStroke {
    pub fn new(label: impl Into<String>, affects_water: bool) -> Self {
        Self {
            label: label.into(),
            originals: HashMap::new(),
            affects_water,
        }
    }

    fn record(&mut self, editable: &M3EditableMesh, idx: usize) {
        if let Some(&cell) = editable.mesh.cells.get(idx) {
            self.originals.entry(idx).or_insert(cell);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_terrain_type(
        &mut self,
        editable: &mut M3EditableMesh,
        center_col: f32,
        center_row: f32,
        hit_cell: (usize, usize),
        tri_is_low_nibble: bool,
        shape: BrushShape,
        radius: f32,
        terrain_type: u8,
    ) -> bool {
        let cw = usize::from(editable.mesh.cell_width);
        let ch = usize::from(editable.mesh.cell_height);
        if cw == 0 || ch == 0 {
            return false;
        }
        let t = u16::from(terrain_type & 0x0f);
        let mut changed = false;

        if radius <= 0.75 {
            let (c, r) = hit_cell;
            if c < cw && r < ch {
                let idx = r * cw + c;
                self.record(editable, idx);
                let cell = &mut editable.mesh.cells[idx];
                let new_flags = if tri_is_low_nibble {
                    (cell.flags & !0x000f) | t
                } else {
                    (cell.flags & !0x00f0) | (t << 4)
                };
                if cell.flags != new_flags {
                    cell.flags = new_flags;
                    changed = true;
                }
            }
            return changed;
        }

        let r_ceil = radius.ceil() as isize;
        let c0 = (center_col.floor() as isize - r_ceil).max(0) as usize;
        let c1 = (center_col.ceil() as isize + r_ceil).min(cw as isize - 1) as usize;
        let r0 = (center_row.floor() as isize - r_ceil).max(0) as usize;
        let r1 = (center_row.ceil() as isize + r_ceil).min(ch as isize - 1) as usize;
        let both = (t << 4) | t;

        for r in r0..=r1 {
            for c in c0..=c1 {
                let dx = (c as f32 + 0.5) - center_col;
                let dy = (r as f32 + 0.5) - center_row;
                let inside = match shape {
                    BrushShape::Round => dx.hypot(dy) <= radius,
                    BrushShape::Square => dx.abs().max(dy.abs()) <= radius,
                };
                if inside {
                    let idx = r * cw + c;
                    self.record(editable, idx);
                    let cell = &mut editable.mesh.cells[idx];
                    let new_flags = (cell.flags & !0x00ff) | both;
                    if cell.flags != new_flags {
                        cell.flags = new_flags;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_water(
        &mut self,
        editable: &mut M3EditableMesh,
        center_col: f32,
        center_row: f32,
        shape: BrushShape,
        radius: f32,
        media_height: i16,
        enable: bool,
    ) -> bool {
        let cw = usize::from(editable.mesh.cell_width);
        let ch = usize::from(editable.mesh.cell_height);
        if cw == 0 || ch == 0 {
            return false;
        }
        let eff_r = radius.max(0.6);
        let r_ceil = eff_r.ceil() as isize;
        let c0 = (center_col.floor() as isize - r_ceil).max(0) as usize;
        let c1 = (center_col.ceil() as isize + r_ceil).min(cw as isize - 1) as usize;
        let r0 = (center_row.floor() as isize - r_ceil).max(0) as usize;
        let r1 = (center_row.ceil() as isize + r_ceil).min(ch as isize - 1) as usize;

        let mut changed = false;
        let mut corners_to_fix = Vec::new();
        for r in r0..=r1 {
            for c in c0..=c1 {
                let dx = (c as f32 + 0.5) - center_col;
                let dy = (r as f32 + 0.5) - center_row;
                let inside = match shape {
                    BrushShape::Round => dx.hypot(dy) <= eff_r,
                    BrushShape::Square => dx.abs().max(dy.abs()) <= eff_r,
                };
                if !inside {
                    continue;
                }
                if enable {
                    for dr in 0..=1usize {
                        for dc in 0..=1usize {
                            let cc = c + dc;
                            let rr = r + dr;
                            if cc < cw && rr < ch {
                                let idx = rr * cw + cc;
                                self.record(editable, idx);
                                let cell = &mut editable.mesh.cells[idx];
                                let prev = *cell;
                                cell.media_height = media_height;
                                cell.flags |= MESH_FLAG_VERTEX_IS_MEDIA;
                                if dc == 0 && dr == 0 {
                                    cell.flags |= MESH_FLAG_CELL_IS_MEDIA;
                                }
                                if *cell != prev {
                                    changed = true;
                                }
                            }
                        }
                    }
                } else {
                    let idx = r * cw + c;
                    self.record(editable, idx);
                    let cell = &mut editable.mesh.cells[idx];
                    let new_flags = cell.flags & !MESH_FLAG_CELL_IS_MEDIA;
                    if cell.flags != new_flags {
                        cell.flags = new_flags;
                        changed = true;
                    }
                    for dr in 0..=1usize {
                        for dc in 0..=1usize {
                            if c + dc < cw && r + dr < ch {
                                corners_to_fix.push((c + dc, r + dr));
                            }
                        }
                    }
                }
            }
        }

        if !enable {
            for (vx, vy) in corners_to_fix {
                let idx = vy * cw + vx;
                self.record(editable, idx);
                let mut any_adj_media = false;
                for dy in -1isize..=0 {
                    for dx in -1isize..=0 {
                        let nx = vx as isize + dx;
                        let ny = vy as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < cw && (ny as usize) < ch {
                            let ncell = editable.mesh.cells[ny as usize * cw + nx as usize];
                            if (ncell.flags & MESH_FLAG_CELL_IS_MEDIA) != 0 {
                                any_adj_media = true;
                            }
                        }
                    }
                }
                let cell = &mut editable.mesh.cells[idx];
                let prev = cell.flags;
                if any_adj_media {
                    cell.flags |= MESH_FLAG_VERTEX_IS_MEDIA;
                } else {
                    cell.flags &= !MESH_FLAG_VERTEX_IS_MEDIA;
                }
                if cell.flags != prev {
                    changed = true;
                }
            }
        }

        changed
    }

    pub fn finish(self, editable: &M3EditableMesh) -> MeshEditCommand {
        let mut changes = Vec::new();
        for (idx, before) in self.originals {
            if let Some(&after) = editable.mesh.cells.get(idx)
                && after != before
            {
                changes.push((idx, before, after));
            }
        }
        changes.sort_by_key(|&(idx, _, _)| idx);
        MeshEditCommand::Cells {
            label: self.label,
            changes,
            marker_heights: Vec::new(),
            affects_water: self.affects_water,
        }
    }
}

fn target_cell_indices(editable: &M3EditableMesh, selected_cells: &HashSet<usize>) -> Vec<usize> {
    if selected_cells.is_empty() {
        (0..editable.mesh.cells.len()).collect()
    } else {
        let mut list: Vec<usize> = selected_cells
            .iter()
            .copied()
            .filter(|&i| i < editable.mesh.cells.len())
            .collect();
        list.sort_unstable();
        list
    }
}

pub fn cmd_set_render_to_physical(
    editable: &mut M3EditableMesh,
    selected_cells: &HashSet<usize>,
) -> MeshEditCommand {
    let indices = target_cell_indices(editable, selected_cells);
    let mut changes = Vec::new();
    for idx in indices {
        let before = editable.mesh.cells[idx];
        let mut after = before;
        after.model_index = -1;
        if after != before {
            editable.mesh.cells[idx] = after;
            changes.push((idx, before, after));
        }
    }
    MeshEditCommand::Cells {
        label: "Set Render = Physical (F1)".to_owned(),
        changes,
        marker_heights: Vec::new(),
        affects_water: false,
    }
}

pub fn cmd_set_physical_to_render(
    editable: &mut M3EditableMesh,
    selected_cells: &HashSet<usize>,
    modify_markers_with_mesh: bool,
) -> MeshEditCommand {
    let indices = target_cell_indices(editable, selected_cells);
    let cell_set: HashSet<usize> = indices.iter().copied().collect();
    let affected = markers_over_cells(editable, &cell_set);
    let mut changes = Vec::new();
    for idx in indices {
        let before = editable.mesh.cells[idx];
        let render_h =
            cell_render_height_i32(&before).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let mut after = before;
        after.physical_height = render_h;
        after.model_index = -1;
        if after != before {
            editable.mesh.cells[idx] = after;
            changes.push((idx, before, after));
        }
    }
    let mask = ModifyMask {
        render: false,
        physics: true,
        media: false,
        markers_with_mesh: modify_markers_with_mesh,
    };
    sync_markers_after_terrain_change(editable, &affected, mask);
    let marker_heights = build_marker_height_diffs(editable, &affected);
    MeshEditCommand::Cells {
        label: "Set Physical = Render (F2)".to_owned(),
        changes,
        marker_heights,
        affects_water: false,
    }
}

pub fn media_depth_to_terrain_type(depth_units: i32) -> Option<u8> {
    if depth_units <= 0 {
        None
    } else if depth_units < 128 {
        Some(0)
    } else if depth_units < 256 {
        Some(1)
    } else if depth_units < 384 {
        Some(2)
    } else {
        Some(3)
    }
}

pub fn cmd_auto_set_media_terrain_type(
    editable: &mut M3EditableMesh,
    selected_cells: &HashSet<usize>,
) -> MeshEditCommand {
    let cw = usize::from(editable.mesh.cell_width);
    let ch = usize::from(editable.mesh.cell_height);
    if cw == 0 || ch == 0 {
        return MeshEditCommand::Cells {
            label: "Auto-Set Media Terrain (F3)".to_owned(),
            changes: Vec::new(),
            marker_heights: Vec::new(),
            affects_water: false,
        };
    }
    let indices = target_cell_indices(editable, selected_cells);
    let snapshot = editable.mesh.cells.clone();
    let corner_depth = |c: usize, r: usize| -> i32 {
        let cell = snapshot[r.min(ch - 1) * cw + c.min(cw - 1)];
        i32::from(cell.media_height) - i32::from(cell.physical_height)
    };

    let mut changes = Vec::new();
    for idx in indices {
        let before = snapshot[idx];
        if (before.flags & MESH_FLAG_CELL_IS_MEDIA) == 0 {
            continue;
        }
        let c = idx % cw;
        let r = idx / cw;
        let d00 = corner_depth(c, r);
        let d10 = corner_depth(c + 1, r);
        let d01 = corner_depth(c, r + 1);
        let d11 = corner_depth(c + 1, r + 1);

        let (hi_depth, lo_depth) = if ((c ^ r) & 1) == 0 {
            ((d00 + d01 + d11) / 3, (d00 + d11 + d10) / 3)
        } else {
            ((d00 + d01 + d10) / 3, (d10 + d01 + d11) / 3)
        };

        let mut flags = before.flags;
        if let Some(hi_t) = media_depth_to_terrain_type(hi_depth) {
            flags = (flags & !0x00f0) | (u16::from(hi_t) << 4);
        }
        if let Some(lo_t) = media_depth_to_terrain_type(lo_depth) {
            flags = (flags & !0x000f) | u16::from(lo_t);
        }
        if flags != before.flags {
            let mut after = before;
            after.flags = flags;
            editable.mesh.cells[idx] = after;
            changes.push((idx, before, after));
        }
    }
    MeshEditCommand::Cells {
        label: "Auto-Set Media Terrain (F3)".to_owned(),
        changes,
        marker_heights: Vec::new(),
        affects_water: false,
    }
}

pub fn cmd_raise_mesh_edges(
    editable: &mut M3EditableMesh,
    modify_markers_with_mesh: bool,
) -> MeshEditCommand {
    let cw = usize::from(editable.mesh.cell_width);
    let ch = usize::from(editable.mesh.cell_height);
    if cw < 4 || ch < 4 {
        return MeshEditCommand::Cells {
            label: "Raise Mesh Edges (F5)".to_owned(),
            changes: Vec::new(),
            marker_heights: Vec::new(),
            affects_water: false,
        };
    }

    let rim_for = |margin: i16, dim: usize| -> usize {
        let m = margin.max(0) as usize;
        if m > 0 && m < dim / 4 {
            m.clamp(2, 8)
        } else {
            2
        }
    };
    let left_rim = rim_for(editable.header.edge_margins[0], cw);
    let top_rim = rim_for(editable.header.edge_margins[1], ch);
    let right_rim = rim_for(editable.header.edge_margins[2], cw);
    let bottom_rim = rim_for(editable.header.edge_margins[3], ch);

    let mut cell_set = HashSet::new();
    let mut deltas = Vec::new();
    for r in 0..ch {
        for c in 0..cw {
            let dl = if c < left_rim {
                1.0 - (c as f32 / left_rim as f32)
            } else {
                0.0
            };
            let dr = if c >= cw - right_rim {
                1.0 - ((cw - 1 - c) as f32 / right_rim as f32)
            } else {
                0.0
            };
            let dt = if r < top_rim {
                1.0 - (r as f32 / top_rim as f32)
            } else {
                0.0
            };
            let db = if r >= ch - bottom_rim {
                1.0 - ((ch - 1 - r) as f32 / bottom_rim as f32)
            } else {
                0.0
            };
            let factor = dl.max(dr).max(dt).max(db);
            if factor > 0.0 {
                let idx = r * cw + c;
                let raise = (factor * 2048.0).round() as i32;
                cell_set.insert(idx);
                deltas.push((idx, raise));
            }
        }
    }

    let affected = markers_over_cells(editable, &cell_set);
    let mut changes = Vec::new();
    for (idx, raise) in deltas {
        let before = editable.mesh.cells[idx];
        let mut after = before;
        let new_phys = (i32::from(before.physical_height) + raise)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let old_render = cell_render_height_i32(&before);
        let new_render = (old_render + raise).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        after.physical_height = new_phys;
        after.model_index = (new_render - i32::from(new_phys) - 1)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        if after != before {
            editable.mesh.cells[idx] = after;
            changes.push((idx, before, after));
        }
    }

    let mask = ModifyMask {
        render: true,
        physics: true,
        media: false,
        markers_with_mesh: modify_markers_with_mesh,
    };
    sync_markers_after_terrain_change(editable, &affected, mask);
    let marker_heights = build_marker_height_diffs(editable, &affected);
    MeshEditCommand::Cells {
        label: "Raise Mesh Edges (F5)".to_owned(),
        changes,
        marker_heights,
        affects_water: false,
    }
}

pub fn cmd_clear_pitch_and_roll(
    editable: &mut M3EditableMesh,
    selected_markers: &HashSet<usize>,
) -> MeshEditCommand {
    let before = snapshot_markers(editable);
    let targets: Vec<usize> = if selected_markers.is_empty() {
        (0..editable.mesh.markers.len()).collect()
    } else {
        selected_markers
            .iter()
            .copied()
            .filter(|&i| i < editable.mesh.markers.len())
            .collect()
    };
    for idx in targets {
        let yaw = editable.mesh.markers[idx].yaw;
        editable.set_marker_orientation(idx, yaw, 0, 0);
        editable.mesh.markers[idx].roll = 0;
    }
    let after = snapshot_markers(editable);
    MeshEditCommand::Markers {
        label: "Clear Pitch & Roll".to_owned(),
        before,
        after,
    }
}

pub fn palette_index_for_global(
    editable: &M3EditableMesh,
    global_palette_idx: usize,
) -> Option<(i16, i16)> {
    let entry = editable.mesh.palettes.get(global_palette_idx)?;
    let local_idx = editable
        .mesh
        .palettes
        .iter()
        .take(global_palette_idx)
        .filter(|p| p.marker_type == entry.marker_type)
        .count() as i16;
    Some((entry.marker_type, local_idx))
}

pub fn global_palette_index_for_marker(
    editable: &M3EditableMesh,
    marker: &MarkerEntry,
) -> Option<usize> {
    editable
        .mesh
        .palettes
        .iter()
        .enumerate()
        .filter(|(_, p)| p.marker_type == marker.marker_type)
        .nth(marker.palette_index as usize)
        .map(|(gi, _)| gi)
}

pub fn palette_marker_counts(editable: &M3EditableMesh) -> Vec<(usize, usize)> {
    let mut counts = vec![(0usize, 0usize); editable.mesh.palettes.len()];
    for marker in &editable.mesh.markers {
        if let Some(gi) = global_palette_index_for_marker(editable, marker) {
            if (marker.flags & MARKER_FLAG_INVISIBLE) != 0 {
                counts[gi].1 += 1;
            } else {
                counts[gi].0 += 1;
            }
        }
    }
    counts
}

pub fn select_markers_for_palette(
    editable: &M3EditableMesh,
    global_palette_idx: usize,
) -> HashSet<usize> {
    let Some((marker_type, local_idx)) = palette_index_for_global(editable, global_palette_idx)
    else {
        return HashSet::new();
    };
    editable
        .mesh
        .markers
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if m.marker_type == marker_type && m.palette_index == local_idx {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

pub fn select_markers_for_team_group(
    editable: &M3EditableMesh,
    clicked_idx: usize,
) -> HashSet<usize> {
    let Some(clicked) = editable.mesh.markers.get(clicked_idx) else {
        return HashSet::new();
    };
    let Some(gi) = global_palette_index_for_marker(editable, clicked) else {
        return HashSet::from([clicked_idx]);
    };
    let pal = &editable.mesh.palettes[gi];
    let team = pal.team_index();
    let uses_team = matches!(
        pal.marker_type,
        MarkerPaletteEntry::TYPE_UNIT | MarkerPaletteEntry::TYPE_OBSERVER
    );
    editable
        .mesh
        .markers
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let m_gi = global_palette_index_for_marker(editable, m)?;
            let m_pal = &editable.mesh.palettes[m_gi];
            if uses_team {
                if m_pal.marker_type == pal.marker_type && m_pal.team_index() == team {
                    Some(i)
                } else {
                    None
                }
            } else if m_gi == gi {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

pub fn next_unique_marker_id(editable: &M3EditableMesh, marker_type: i16) -> i16 {
    let mut used: HashSet<i16> = editable
        .mesh
        .markers
        .iter()
        .filter(|m| m.marker_type == marker_type)
        .map(|m| m.marker_id)
        .collect();
    let start = match marker_type {
        MarkerPaletteEntry::TYPE_UNIT => 10000i16,
        _ => 1i16,
    };
    let mut candidate = start;
    while used.contains(&candidate) || candidate <= 0 {
        candidate = candidate.wrapping_add(1);
        if candidate == start {
            used.clear();
            break;
        }
    }
    candidate
}

pub fn cmd_place_marker(
    editable: &mut M3EditableMesh,
    global_palette_idx: usize,
    col: f32,
    row: f32,
) -> Option<(usize, MeshEditCommand)> {
    let (marker_type, local_idx) = palette_index_for_global(editable, global_palette_idx)?;
    let before = snapshot_markers(editable);
    let x = (col * 512.0).round() as i32;
    let y = (row * 512.0).round() as i32;
    let z = (editable.mesh.terrain_height_at(col, row) * 512.0).round() as i32;
    let marker_id = next_unique_marker_id(editable, marker_type);

    let marker = MarkerEntry {
        flags: 0,
        marker_type,
        palette_index: local_idx,
        marker_id,
        difficulty_flags: 0,
        x,
        y,
        z,
        yaw: 0,
        pitch: 0,
        roll: 0,
        type_data: [0u8; 32],
    };
    let new_idx = editable.mesh.markers.len();
    editable.mesh.markers.push(marker);
    if editable.marker_extras.len() < new_idx {
        editable
            .marker_extras
            .resize(new_idx, M3MarkerExtra::default());
    }
    editable.marker_extras.push(M3MarkerExtra::default());
    editable.mesh.marker_count = editable.mesh.markers.len() as u32;

    let after = snapshot_markers(editable);
    Some((
        new_idx,
        MeshEditCommand::Markers {
            label: "Place Marker".to_owned(),
            before,
            after,
        },
    ))
}

pub fn cmd_delete_markers(
    editable: &mut M3EditableMesh,
    selected: &HashSet<usize>,
) -> MeshEditCommand {
    let before = snapshot_markers(editable);
    let mut indices: Vec<usize> = selected
        .iter()
        .copied()
        .filter(|&i| i < editable.mesh.markers.len())
        .collect();
    indices.sort_unstable();
    for idx in indices.into_iter().rev() {
        editable.mesh.markers.remove(idx);
        if idx < editable.marker_extras.len() {
            editable.marker_extras.remove(idx);
        }
    }
    editable.mesh.marker_count = editable.mesh.markers.len() as u32;
    let after = snapshot_markers(editable);
    MeshEditCommand::Markers {
        label: "Delete Markers".to_owned(),
        before,
        after,
    }
}

#[derive(Clone, Copy, Debug)]
struct MarkerDragOrigin {
    idx: usize,
    x: i32,
    y: i32,
    z: i32,
    height: i16,
    yaw: i16,
    pitch: i16,
    roll: i16,
}

#[derive(Clone, Debug)]
pub struct MarkerDragSession {
    before_all: Vec<(MarkerEntry, M3MarkerExtra)>,
    selected: Vec<MarkerDragOrigin>,
}

impl MarkerDragSession {
    pub fn begin(editable: &M3EditableMesh, selected: &HashSet<usize>) -> Option<Self> {
        if selected.is_empty() {
            return None;
        }
        let before_all = snapshot_markers(editable);
        let mut list = Vec::with_capacity(selected.len());
        for &idx in selected {
            if let Some(m) = editable.mesh.markers.get(idx) {
                let height = editable.marker_height(idx);
                let roll = editable.marker_roll(idx).unwrap_or(m.roll);
                list.push(MarkerDragOrigin {
                    idx,
                    x: m.x,
                    y: m.y,
                    z: m.z,
                    height,
                    yaw: m.yaw,
                    pitch: m.pitch,
                    roll,
                });
            }
        }
        if list.is_empty() {
            return None;
        }
        Some(Self {
            before_all,
            selected: list,
        })
    }

    pub fn apply_translate_xz(&self, editable: &mut M3EditableMesh, dcol: f32, drow: f32) {
        let dx = (dcol * 512.0).round() as i32;
        let dy = (drow * 512.0).round() as i32;
        let max_x = i32::from(editable.mesh.cell_width) * 512 - 1;
        let max_y = i32::from(editable.mesh.cell_height) * 512 - 1;
        for orig in &self.selected {
            if orig.idx >= editable.mesh.markers.len() {
                continue;
            }
            let new_x = (orig.x + dx).clamp(0, max_x.max(0));
            let new_y = (orig.y + dy).clamp(0, max_y.max(0));
            let col = new_x as f32 / 512.0;
            let row = new_y as f32 / 512.0;
            let ground = (editable.mesh.terrain_height_at(col, row) * 512.0).round() as i32;
            let m = &mut editable.mesh.markers[orig.idx];
            m.x = new_x;
            m.y = new_y;
            m.z = ground + i32::from(orig.height);
        }
    }

    pub fn apply_elevate_z(&self, editable: &mut M3EditableMesh, dz_world: f32) {
        let dz = (dz_world * 512.0).round() as i32;
        if editable.marker_extras.len() < editable.mesh.markers.len() {
            editable
                .marker_extras
                .resize(editable.mesh.markers.len(), M3MarkerExtra::default());
        }
        for orig in &self.selected {
            if orig.idx >= editable.mesh.markers.len() {
                continue;
            }
            let new_z = orig.z + dz;
            let ground = (editable
                .mesh
                .terrain_height_at(orig.x as f32 / 512.0, orig.y as f32 / 512.0)
                * 512.0)
                .round() as i32;
            editable.mesh.markers[orig.idx].z = new_z;
            editable.marker_extras[orig.idx].height =
                (new_z - ground).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    }

    pub fn apply_rotate_yaw(&self, editable: &mut M3EditableMesh, delta_deg: f32) {
        let delta_angle = ((delta_deg / 360.0) * 65536.0).round() as i32;
        for orig in &self.selected {
            let new_yaw = (i32::from(orig.yaw) + delta_angle) as i16;
            editable.set_marker_orientation(orig.idx, new_yaw, orig.pitch, orig.roll);
            if let Some(m) = editable.mesh.markers.get_mut(orig.idx) {
                m.roll = orig.roll;
            }
        }
    }

    pub fn finish(self, editable: &M3EditableMesh, label: &str) -> MeshEditCommand {
        let after = snapshot_markers(editable);
        MeshEditCommand::Markers {
            label: label.to_owned(),
            before: self.before_all,
            after,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeightLockMode {
    #[default]
    LockElevation,
    LockZ,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarkerEditPatch {
    pub x_world: Option<f32>,
    pub y_world: Option<f32>,
    pub z_world: Option<f32>,
    pub elevation_world: Option<f32>,
    pub lock_mode: HeightLockMode,
    pub yaw_deg: Option<f32>,
    pub pitch_deg: Option<f32>,
    pub roll_deg: Option<f32>,
    pub difficulty: Option<i16>,
    pub flag_invisible: Option<bool>,
    pub flag_stone: Option<bool>,
    pub flag_detonates_immediately: Option<bool>,
    pub flag_invisible_observer: Option<bool>,
    pub flag_netgame_target: Option<bool>,
}

fn apply_flag_bit(flags: &mut u32, bit: u32, value: Option<bool>) {
    if let Some(set) = value {
        if set {
            *flags |= bit;
        } else {
            *flags &= !bit;
        }
    }
}

pub fn cmd_batch_edit_markers(
    editable: &mut M3EditableMesh,
    selected: &HashSet<usize>,
    patch: &MarkerEditPatch,
) -> MeshEditCommand {
    let before = snapshot_markers(editable);
    let single = selected.len() == 1;
    if editable.marker_extras.len() < editable.mesh.markers.len() {
        editable
            .marker_extras
            .resize(editable.mesh.markers.len(), M3MarkerExtra::default());
    }

    let mut indices: Vec<usize> = selected
        .iter()
        .copied()
        .filter(|&i| i < editable.mesh.markers.len())
        .collect();
    indices.sort_unstable();

    for idx in indices {
        if single {
            if let Some(xw) = patch.x_world {
                editable.mesh.markers[idx].x = (xw * 512.0).round() as i32;
            }
            if let Some(yw) = patch.y_world {
                editable.mesh.markers[idx].y = (yw * 512.0).round() as i32;
            }
        }
        let col = editable.mesh.markers[idx].x as f32 / 512.0;
        let row = editable.mesh.markers[idx].y as f32 / 512.0;
        let ground = (editable.mesh.terrain_height_at(col, row) * 512.0).round() as i32;

        if let Some(zw) = patch.z_world {
            let new_z = (zw * 512.0).round() as i32;
            editable.mesh.markers[idx].z = new_z;
            editable.marker_extras[idx].height =
                (new_z - ground).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        } else if let Some(ew) = patch.elevation_world {
            let new_h = (ew * 512.0)
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
            editable.marker_extras[idx].height = new_h;
            editable.mesh.markers[idx].z = ground + i32::from(new_h);
        } else if single && (patch.x_world.is_some() || patch.y_world.is_some()) {
            match patch.lock_mode {
                HeightLockMode::LockElevation => {
                    let h = editable.marker_extras[idx].height;
                    editable.mesh.markers[idx].z = ground + i32::from(h);
                }
                HeightLockMode::LockZ => {
                    let z = editable.mesh.markers[idx].z;
                    editable.marker_extras[idx].height =
                        (z - ground).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                }
            }
        }

        let cur_yaw = editable.mesh.markers[idx].yaw;
        let cur_pitch = editable.mesh.markers[idx].pitch;
        let cur_roll = editable
            .marker_roll(idx)
            .unwrap_or(editable.mesh.markers[idx].roll);
        let new_yaw = patch.yaw_deg.map_or(cur_yaw, degrees_to_angle);
        let new_pitch = patch.pitch_deg.map_or(cur_pitch, degrees_to_angle);
        let new_roll = patch.roll_deg.map_or(cur_roll, degrees_to_angle);
        if new_yaw != cur_yaw || new_pitch != cur_pitch || new_roll != cur_roll {
            editable.set_marker_orientation(idx, new_yaw, new_pitch, new_roll);
            editable.mesh.markers[idx].roll = new_roll;
        }

        if let Some(diff) = patch.difficulty {
            editable.mesh.markers[idx].difficulty_flags = diff;
        }
        let flags = &mut editable.mesh.markers[idx].flags;
        apply_flag_bit(flags, MARKER_FLAG_INVISIBLE, patch.flag_invisible);
        apply_flag_bit(flags, MARKER_FLAG_STONE, patch.flag_stone);
        apply_flag_bit(
            flags,
            MARKER_FLAG_DETONATES_IMMEDIATELY,
            patch.flag_detonates_immediately,
        );
        apply_flag_bit(
            flags,
            MARKER_FLAG_INVISIBLE_OBSERVER,
            patch.flag_invisible_observer,
        );
        apply_flag_bit(flags, MARKER_FLAG_NETGAME_TARGET, patch.flag_netgame_target);
    }

    let after = snapshot_markers(editable);
    MeshEditCommand::Markers {
        label: if single {
            "Edit Marker".to_owned()
        } else {
            "Batch Edit Markers".to_owned()
        },
        before,
        after,
    }
}

pub fn cmd_add_palette(
    editable: &mut M3EditableMesh,
    entry: MarkerPaletteEntry,
) -> (usize, MeshEditCommand) {
    let before_palettes = editable.mesh.palettes.clone();
    let before_markers = snapshot_markers(editable);
    let idx = editable.mesh.palettes.len();
    editable.mesh.palettes.push(entry);
    editable.mesh.palette_count = editable.mesh.palettes.len() as u32;
    let after_palettes = editable.mesh.palettes.clone();
    let after_markers = snapshot_markers(editable);
    (
        idx,
        MeshEditCommand::PalettesAndMarkers {
            label: "New Marker Palette".to_owned(),
            before_palettes,
            after_palettes,
            before_markers,
            after_markers,
        },
    )
}

pub fn cmd_edit_palette(
    editable: &mut M3EditableMesh,
    global_idx: usize,
    entry: MarkerPaletteEntry,
) -> Option<MeshEditCommand> {
    if global_idx >= editable.mesh.palettes.len() {
        return None;
    }
    let before_palettes = editable.mesh.palettes.clone();
    let before_markers = snapshot_markers(editable);
    editable.mesh.palettes[global_idx] = entry;
    let after_palettes = editable.mesh.palettes.clone();
    let after_markers = snapshot_markers(editable);
    Some(MeshEditCommand::PalettesAndMarkers {
        label: "Edit Marker Palette".to_owned(),
        before_palettes,
        after_palettes,
        before_markers,
        after_markers,
    })
}

pub fn cmd_delete_palette(
    editable: &mut M3EditableMesh,
    global_idx: usize,
) -> Option<MeshEditCommand> {
    let (marker_type, local_idx) = palette_index_for_global(editable, global_idx)?;
    let before_palettes = editable.mesh.palettes.clone();
    let before_markers = snapshot_markers(editable);

    editable.mesh.palettes.remove(global_idx);
    editable.mesh.palette_count = editable.mesh.palettes.len() as u32;

    let mut kept_markers = Vec::with_capacity(editable.mesh.markers.len());
    let mut kept_extras = Vec::with_capacity(editable.mesh.markers.len());
    for (i, mut marker) in editable.mesh.markers.drain(..).enumerate() {
        let extra = editable.marker_extras.get(i).copied().unwrap_or_default();
        if marker.marker_type == marker_type {
            if marker.palette_index == local_idx {
                continue;
            }
            if marker.palette_index > local_idx {
                marker.palette_index -= 1;
            }
        }
        kept_markers.push(marker);
        kept_extras.push(extra);
    }
    editable.mesh.markers = kept_markers;
    editable.marker_extras = kept_extras;
    editable.mesh.marker_count = editable.mesh.markers.len() as u32;

    let after_palettes = editable.mesh.palettes.clone();
    let after_markers = snapshot_markers(editable);
    Some(MeshEditCommand::PalettesAndMarkers {
        label: "Delete Marker Palette".to_owned(),
        before_palettes,
        after_palettes,
        before_markers,
        after_markers,
    })
}

pub fn snap_mesh_pixels(px: u32) -> (u16, u32) {
    let clamped = px.clamp(MESH_MIN_PIXELS, MESH_MAX_PIXELS);
    let submeshes = ((clamped + MESH_PIXELS_PER_SUBMESH / 2) / MESH_PIXELS_PER_SUBMESH)
        .clamp(1, u32::from(M3_MAX_SUBMESH_DIM)) as u16;
    (submeshes, u32::from(submeshes) * MESH_PIXELS_PER_SUBMESH)
}

#[derive(Clone, Debug)]
pub struct NewMeshSpec {
    pub mesh_id: FourCC,
    pub name: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedMeshBundle {
    pub mesh_key: TagKey,
    pub txst_key: TagKey,
    pub glli_key: TagKey,
    pub stli_key: TagKey,
    pub submesh_w: u16,
    pub submesh_h: u16,
}

fn encode_mac_roman_32(s: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    let encoded = mandrake_common::mac_roman::encode(s);
    let len = encoded.len().min(31);
    out[..len].copy_from_slice(&encoded[..len]);
    out
}

fn make_monolith_tag(group: FourCC, id: FourCC, name: &str, data: Vec<u8>) -> MonolithTag {
    let header = SBTagHeader {
        identifier: 0,
        flags: 0,
        tag_type_idx: 0,
        name: encode_mac_roman_32(name),
        tag_type: group,
        tag_id: id,
        tag_data_offset: 0,
        tag_data_size: data.len() as i32,
        user_data: 0,
        version: default_tag_version(group),
        destination: 0,
        owner_index: 0,
        signature: SBTagHeader::SIGNATURE,
    };
    MonolithTag { header, data }
}

fn pick_free_id(project: &PluginProject, group: FourCC, preferred: FourCC) -> FourCC {
    if !project.contains(TagKey::new(group, preferred)) {
        return preferred;
    }
    let prefix = &preferred.0[0..3];
    for ch in b"0123456789abcdefghijklmnopqrstuvwxyz" {
        let candidate = FourCC([prefix[0], prefix[1], prefix[2], *ch]);
        if !project.contains(TagKey::new(group, candidate)) {
            return candidate;
        }
    }
    preferred
}

pub fn create_new_mesh_in_project(
    project: &mut PluginProject,
    spec: &NewMeshSpec,
) -> Result<CreatedMeshBundle> {
    let mesh_key = TagKey::new(FourCC(*b"mesh"), spec.mesh_id);
    if project.contains(mesh_key) {
        bail!("Plugin already contains mesh {mesh_key}");
    }
    let (submesh_w, snapped_w) = snap_mesh_pixels(spec.pixel_width);
    let (submesh_h, snapped_h) = snap_mesh_pixels(spec.pixel_height);

    let effective_name = {
        let trimmed = spec.name.trim();
        if trimmed.is_empty() {
            spec.mesh_id.as_str().to_owned()
        } else {
            trimmed.to_owned()
        }
    };

    let txst_id = pick_free_id(project, FourCC(*b"txst"), spec.mesh_id);
    let glli_id = pick_free_id(project, FourCC(*b"glli"), spec.mesh_id);
    let stli_id = pick_free_id(project, FourCC(*b"stli"), spec.mesh_id);

    let mut rgba = vec![0u8; (snapped_w as usize) * (snapped_h as usize) * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = 96;
        px[1] = 122;
        px[2] = 74;
        px[3] = 255;
    }
    let txst = slice_colormap_to_txst(&rgba, snapped_w, snapped_h, submesh_w, submesh_h, 75)?;
    let txst_bytes = txst.to_bytes()?;
    let glli_bytes = default_payload_for_group(FourCC(*b"glli"), &effective_name)?;
    let stli_bytes = StringListTag {
        strings: vec![effective_name.clone()],
    }
    .to_bytes();

    let mut editable = M3EditableMesh::new_flat(submesh_w, submesh_h)?;
    editable.header.terrain_txst = Some(txst_id);
    editable.header.global_lighting_tag = Some(glli_id);
    editable.header.string_list_tag = Some(stli_id);
    editable.mesh.mesh_id = spec.mesh_id;
    editable.mesh.landscape_tag = txst_id;
    editable.mesh.string_list_tag = Some(stli_id);
    let mesh_bytes = editable.to_bytes()?;

    let txst_name = format!("{effective_name} colormap");
    let glli_name = format!("{effective_name} lighting");
    let stli_name = format!("{effective_name} strings");

    project.tags.push(make_monolith_tag(
        FourCC(*b"txst"),
        txst_id,
        &txst_name,
        txst_bytes,
    ));
    project.tags.push(make_monolith_tag(
        FourCC(*b"glli"),
        glli_id,
        &glli_name,
        glli_bytes,
    ));
    project.tags.push(make_monolith_tag(
        FourCC(*b"stli"),
        stli_id,
        &stli_name,
        stli_bytes,
    ));
    project.tags.push(make_monolith_tag(
        FourCC(*b"mesh"),
        spec.mesh_id,
        &effective_name,
        mesh_bytes,
    ));
    project.sync_entry_tags_from_meshes();
    project.dirty = true;

    Ok(CreatedMeshBundle {
        mesh_key,
        txst_key: TagKey::new(FourCC(*b"txst"), txst_id),
        glli_key: TagKey::new(FourCC(*b"glli"), glli_id),
        stli_key: TagKey::new(FourCC(*b"stli"), stli_id),
        submesh_w,
        submesh_h,
    })
}
