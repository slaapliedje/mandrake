use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};
use mandrake_common::FourCC;
use mandrake_m3_in_m2::{
    M3BalanceOverlay, UnitMappingSource, check_team_point_imbalance,
    collect_solid_m3_scenery_cells, compute_team_point_budgets, is_m2_terrain_impassable_at,
    map_m3_unit_to_m2_optional,
};
use mandrake_m3_render::m3_cell_render_height;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3EditableMesh, M3SceneryTag,
    M3UnitTag, TxstTag,
};
use mandrake_tag::mesh::MarkerPaletteEntry;
use mandrake_tag::unit::MonsterTerrain;

use crate::catalog::{TagCatalog, TagKey};
use crate::m2_target::validate_project_self_contained;
use crate::map_actions_ui::{
    action_display_name, param_value_to_action_id, parameter_marker_type, parameter_tag_group,
};
use crate::mesh_edit::{
    global_palette_index_for_marker, palette_type_label, palette_type_tag_group,
};
use crate::overlays::TERRAIN_TYPES;
use crate::picking::{MESH_FLAG_CELL_IS_MEDIA, MESH_FLAG_CELL_VOID};
use crate::project::PluginProject;
use crate::theme::BallisticPalette;

const WORLD_UNITS_PER_CELL: i32 = 512;
const MAX_STARTING_LOCATIONS: i32 = 16;
const RENDER_PHYSICS_DIVERGENCE_THRESHOLD: i32 = 4 * WORLD_UNITS_PER_CELL;
const MARKER_UNDERGROUND_THRESHOLD: i32 = 2 * WORLD_UNITS_PER_CELL;
const MARKER_SKY_THRESHOLD: i32 = 32 * WORLD_UNITS_PER_CELL;
const MAX_TERRAIN_CELL_ISSUES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LintSeverity {
    Error,
    Warning,
    Info,
}

impl LintSeverity {
    pub const ALL: [Self; 3] = [Self::Error, Self::Warning, Self::Info];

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
pub enum LintCategory {
    MapActions,
    Markers,
    Palettes,
    MeshHeader,
    Media,
    Terrain,
    Myth2Target,
}

impl LintCategory {
    pub const ALL: [Self; 7] = [
        Self::MapActions,
        Self::Markers,
        Self::Palettes,
        Self::MeshHeader,
        Self::Media,
        Self::Terrain,
        Self::Myth2Target,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MapActions => "Map Actions",
            Self::Markers => "Markers",
            Self::Palettes => "Palettes",
            Self::MeshHeader => "Mesh Header",
            Self::Media => "Media",
            Self::Terrain => "Terrain",
            Self::Myth2Target => "Myth II Target",
        }
    }
}

#[derive(Clone, Copy)]
pub struct M2LintContext<'a> {
    pub m2_archive: &'a TagArchive,
    pub native_m2_units: bool,
    pub check_self_contained: bool,
    pub balance_overlay: Option<&'a M3BalanceOverlay>,
    pub team_imbalance_threshold: f32,
}

impl<'a> M2LintContext<'a> {
    pub const DEFAULT_TEAM_IMBALANCE_THRESHOLD: f32 = 0.15;

    pub fn new(m2_archive: &'a TagArchive, native_m2_units: bool) -> Self {
        Self {
            m2_archive,
            native_m2_units,
            check_self_contained: false,
            balance_overlay: None,
            team_imbalance_threshold: Self::DEFAULT_TEAM_IMBALANCE_THRESHOLD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LintTarget {
    Marker(u16),
    Palette(usize),
    MapAction(u16),
    Cell(usize, usize),
    MeshHeader,
}

impl LintTarget {
    pub fn label(self) -> String {
        match self {
            Self::Marker(idx) => format!("Marker #{idx}"),
            Self::Palette(idx) => format!("Palette #{idx}"),
            Self::MapAction(id) => format!("Action #{id}"),
            Self::Cell(c, r) => format!("Cell ({c}, {r})"),
            Self::MeshHeader => "Mesh Header".to_owned(),
        }
    }

    pub fn resolve_marker_index(self, editable: &M3EditableMesh) -> Option<usize> {
        match self {
            Self::Marker(idx) => {
                let i = usize::from(idx);
                (i < editable.mesh.markers.len()).then_some(i)
            }
            _ => None,
        }
    }

    pub fn resolve_action_index(self, editable: &M3EditableMesh) -> Option<usize> {
        match self {
            Self::MapAction(id) => editable
                .map_actions
                .actions
                .iter()
                .position(|a| a.identifier == id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintIssue {
    pub severity: LintSeverity,
    pub category: LintCategory,
    pub code: &'static str,
    pub message: String,
    pub target: LintTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintFilterState {
    pub show_errors: bool,
    pub show_warnings: bool,
    pub show_info: bool,
    pub category: Option<LintCategory>,
    pub search_query: String,
}

impl Default for LintFilterState {
    fn default() -> Self {
        Self {
            show_errors: true,
            show_warnings: true,
            show_info: true,
            category: None,
            search_query: String::new(),
        }
    }
}

impl LintFilterState {
    pub fn matches(&self, issue: &LintIssue) -> bool {
        let sev_ok = match issue.severity {
            LintSeverity::Error => self.show_errors,
            LintSeverity::Warning => self.show_warnings,
            LintSeverity::Info => self.show_info,
        };
        if !sev_ok {
            return false;
        }
        if let Some(cat) = self.category
            && issue.category != cat
        {
            return false;
        }
        let needle = self.search_query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        issue.message.to_ascii_lowercase().contains(&needle)
            || issue.code.to_ascii_lowercase().contains(&needle)
            || issue
                .category
                .label()
                .to_ascii_lowercase()
                .contains(&needle)
            || issue.target.label().to_ascii_lowercase().contains(&needle)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LintReport {
    pub issues: Vec<LintIssue>,
}

impl LintReport {
    pub fn error_count(&self) -> usize {
        self.count_by_severity(LintSeverity::Error)
    }

    pub fn warning_count(&self) -> usize {
        self.count_by_severity(LintSeverity::Warning)
    }

    pub fn info_count(&self) -> usize {
        self.count_by_severity(LintSeverity::Info)
    }

    pub fn count_by_severity(&self, severity: LintSeverity) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .count()
    }

    pub fn count_by_category(&self, category: LintCategory) -> usize {
        self.issues
            .iter()
            .filter(|i| i.category == category)
            .count()
    }

    pub fn has_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|i| i.severity == LintSeverity::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn filtered_issues<'a>(&'a self, filter: &LintFilterState) -> Vec<&'a LintIssue> {
        self.issues.iter().filter(|i| filter.matches(i)).collect()
    }

    fn push(
        &mut self,
        severity: LintSeverity,
        category: LintCategory,
        code: &'static str,
        message: impl Into<String>,
        target: LintTarget,
    ) {
        self.issues.push(LintIssue {
            severity,
            category,
            code,
            message: message.into(),
            target,
        });
    }
}

fn is_unset_fourcc(fcc: FourCC) -> bool {
    let raw = u32::from_be_bytes(fcc.0);
    raw == 0 || raw == u32::MAX
}

fn tag_exists(project: &PluginProject, catalog: Option<&TagCatalog>, key: TagKey) -> bool {
    project.contains(key) || catalog.is_some_and(|c| c.get(key).is_some())
}

fn resolve_tag_cow<'a>(
    project: &'a PluginProject,
    catalog: Option<&TagCatalog>,
    key: TagKey,
) -> Option<Cow<'a, [u8]>> {
    if let Some(tag) = project.get_tag(key) {
        return Some(Cow::Borrowed(&tag.data));
    }
    catalog
        .and_then(|c| c.read_tag_bytes(key).ok())
        .map(Cow::Owned)
}

struct UnitLintCache<'a> {
    project: &'a PluginProject,
    catalog: Option<&'a TagCatalog>,
    unit_monsters: HashMap<FourCC, Option<FourCC>>,
    mons_exists: HashMap<FourCC, bool>,
    mons_terrain: HashMap<FourCC, Option<MonsterTerrain>>,
}

impl<'a> UnitLintCache<'a> {
    fn new(project: &'a PluginProject, catalog: Option<&'a TagCatalog>) -> Self {
        Self {
            project,
            catalog,
            unit_monsters: HashMap::new(),
            mons_exists: HashMap::new(),
            mons_terrain: HashMap::new(),
        }
    }

    fn unit_monster_tag(&mut self, unit_id: FourCC) -> Option<FourCC> {
        if let Some(&cached) = self.unit_monsters.get(&unit_id) {
            return cached;
        }
        let key = TagKey::new(FourCC(*b"unit"), unit_id);
        let resolved = resolve_tag_cow(self.project, self.catalog, key)
            .and_then(|bytes| M3UnitTag::from_bytes(&bytes).ok())
            .map(|unit| unit.monster_tag);
        self.unit_monsters.insert(unit_id, resolved);
        resolved
    }

    fn monster_exists(&mut self, mons_id: FourCC) -> bool {
        if let Some(&cached) = self.mons_exists.get(&mons_id) {
            return cached;
        }
        let exists = tag_exists(
            self.project,
            self.catalog,
            TagKey::new(FourCC(*b"mons"), mons_id),
        );
        self.mons_exists.insert(mons_id, exists);
        exists
    }

    fn unit_monster_terrain(&mut self, unit_id: FourCC) -> Option<&MonsterTerrain> {
        let mons_id = self.unit_monster_tag(unit_id)?;
        if is_unset_fourcc(mons_id) {
            return None;
        }
        if !self.mons_terrain.contains_key(&mons_id) {
            let terrain = resolve_tag_cow(
                self.project,
                self.catalog,
                TagKey::new(FourCC(*b"mons"), mons_id),
            )
            .and_then(|bytes| MonsterTerrain::from_mons_bytes(&bytes).ok());
            self.mons_terrain.insert(mons_id, terrain);
        }
        self.mons_terrain.get(&mons_id).and_then(Option::as_ref)
    }
}

fn cell_terrain_type_at(flags: u16, x: i32, y: i32) -> u8 {
    let fx = x & 0x1ff;
    let fy = y & 0x1ff;
    let cx = x >> 9;
    let cy = y >> 9;
    let use_low = if ((cx ^ cy) & 1) != 0 {
        fy >= 0x200 - fx
    } else {
        fx >= fy
    };
    if use_low {
        (flags & 0x0f) as u8
    } else {
        ((flags >> 4) & 0x0f) as u8
    }
}

fn point_in_world_bounds(x: i32, y: i32, max_x: i32, max_y: i32) -> bool {
    x >= 0 && x <= max_x && y >= 0 && y <= max_y
}

pub fn lint_mesh<'a>(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: impl Into<Option<&'a TagCatalog>>,
) -> LintReport {
    lint_mesh_with_m2_target(editable, project, catalog, None)
}

pub fn lint_mesh_with_m2_target<'a>(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: impl Into<Option<&'a TagCatalog>>,
    m2_ctx: Option<M2LintContext<'_>>,
) -> LintReport {
    let catalog = catalog.into();
    let mut report = LintReport::default();
    let mut unit_cache = UnitLintCache::new(project, catalog);

    lint_mesh_header_and_media(editable, project, catalog, &mut report);
    lint_terrain(editable, &mut report);
    lint_palettes(
        editable,
        project,
        catalog,
        m2_ctx.as_ref(),
        &mut unit_cache,
        &mut report,
    );
    lint_markers(editable, &mut unit_cache, &mut report);
    lint_map_actions(editable, project, catalog, &mut report);
    if let Some(m2) = m2_ctx {
        lint_m2_target(editable, project, catalog, m2, &mut report);
    }

    report
        .issues
        .sort_by_key(|issue| (issue.severity, issue.category));
    report
}

fn lint_mesh_header_and_media(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    report: &mut LintReport,
) {
    let hdr = &editable.header;
    let cw = i32::from(editable.mesh.cell_width);
    let ch = i32::from(editable.mesh.cell_height);

    match hdr.terrain_txst {
        None => {
            report.push(
                LintSeverity::Error,
                LintCategory::MeshHeader,
                "header.missing_terrain_txst",
                "Mesh header has no landscape colormap (terrain_txst) assigned",
                LintTarget::MeshHeader,
            );
        }
        Some(txst_id) => {
            let key = TagKey::new(FourCC(*b"txst"), txst_id);
            match resolve_tag_cow(project, catalog, key) {
                None => {
                    report.push(
                        LintSeverity::Error,
                        LintCategory::MeshHeader,
                        "header.missing_tag",
                        format!("Missing terrain colormap tag {key}"),
                        LintTarget::MeshHeader,
                    );
                }
                Some(bytes) => match TxstTag::validate_structure_and_stack_count(&bytes) {
                    Err(e) => {
                        report.push(
                            LintSeverity::Error,
                            LintCategory::MeshHeader,
                            "header.txst_invalid",
                            format!("Terrain colormap {key} failed to parse: {e}"),
                            LintTarget::MeshHeader,
                        );
                    }
                    Ok(stack_count) => {
                        let required = usize::from(editable.mesh.submesh_w)
                            .saturating_mul(2)
                            .saturating_mul(usize::from(editable.mesh.submesh_h).saturating_mul(2));
                        if stack_count < required {
                            report.push(
                                LintSeverity::Error,
                                LintCategory::MeshHeader,
                                "header.txst_stack_count",
                                format!(
                                    "Terrain colormap {key} has {stack_count} stack(s), but {}x{} submeshes require at least {required}",
                                    editable.mesh.submesh_w,
                                    editable.mesh.submesh_h,
                                ),
                                LintTarget::MeshHeader,
                            );
                        }
                    }
                },
            }
        }
    }

    if hdr.global_lighting_tag.is_none() {
        report.push(
            LintSeverity::Warning,
            LintCategory::MeshHeader,
            "header.missing_glli",
            "Mesh header has no global lighting (glli) tag assigned",
            LintTarget::MeshHeader,
        );
    }

    let header_refs: &[(&str, FourCC, Option<FourCC>)] = &[
        ("Global lighting", FourCC(*b"glli"), hdr.global_lighting_tag),
        ("Detail texture stack", FourCC(*b"txst"), hdr.detail_txst),
        ("Ground sprites", FourCC(*b"grsp"), hdr.ground_sprites_tag),
        ("Media / water", FourCC(*b"medi"), hdr.media_tag),
        ("Ambient sound", FourCC(*b"amso"), hdr.ambient_sound_tag),
        ("Wind", FourCC(*b"wind"), hdr.wind_tag),
        ("String list", FourCC(*b"stli"), hdr.string_list_tag),
    ];

    for &(label, group, opt_id) in header_refs {
        if let Some(id) = opt_id {
            let key = TagKey::new(group, id);
            if !tag_exists(project, catalog, key) {
                report.push(
                    LintSeverity::Error,
                    LintCategory::MeshHeader,
                    "header.missing_tag",
                    format!("{label} tag {key} not found in project or catalog"),
                    LintTarget::MeshHeader,
                );
            }
        }
    }

    if hdr.starting_locations <= 0 || hdr.starting_locations > MAX_STARTING_LOCATIONS {
        report.push(
            LintSeverity::Error,
            LintCategory::MeshHeader,
            "header.starting_locations",
            format!(
                "Invalid starting_locations value {} (expected 1..={MAX_STARTING_LOCATIONS})",
                hdr.starting_locations
            ),
            LintTarget::MeshHeader,
        );
    }

    let [top, left, bottom, right] = hdr.edge_margins;
    if top < 0 || left < 0 || bottom < 0 || right < 0 {
        report.push(
            LintSeverity::Error,
            LintCategory::MeshHeader,
            "header.edge_margins",
            format!(
                "Negative edge_margins [{top}, {left}, {bottom}, {right}] (top, left, bottom, right)"
            ),
            LintTarget::MeshHeader,
        );
    } else {
        let vert_sum = i32::from(top) + i32::from(bottom);
        let horiz_sum = i32::from(left) + i32::from(right);
        if (ch > 0 && vert_sum >= ch) || (cw > 0 && horiz_sum >= cw) {
            report.push(
                LintSeverity::Error,
                LintCategory::MeshHeader,
                "header.edge_margins",
                format!(
                    "Edge margins [{top}, {left}, {bottom}, {right}] leave no playable area on {cw}x{ch} cell mesh"
                ),
                LintTarget::MeshHeader,
            );
        } else if (ch > 0 && vert_sum * 2 > ch) || (cw > 0 && horiz_sum * 2 > cw) {
            report.push(
                LintSeverity::Warning,
                LintCategory::MeshHeader,
                "header.edge_margins",
                format!(
                    "Edge margins [{top}, {left}, {bottom}, {right}] consume over half of {cw}x{ch} cell mesh"
                ),
                LintTarget::MeshHeader,
            );
        }
    }

    let media_cell_count = editable
        .mesh
        .cells
        .iter()
        .filter(|cell| (cell.flags & MESH_FLAG_CELL_IS_MEDIA) != 0)
        .count();

    if media_cell_count > 0 && hdr.media_tag.is_none() {
        report.push(
            LintSeverity::Error,
            LintCategory::Media,
            "media.missing_tag",
            format!(
                "{media_cell_count} cell(s) have media flags set, but mesh header has no media (medi) tag"
            ),
            LintTarget::MeshHeader,
        );
    } else if media_cell_count == 0 && hdr.media_tag.is_some() {
        report.push(
            LintSeverity::Info,
            LintCategory::Media,
            "media.unused_tag",
            "Mesh header specifies a media (medi) tag, but 0 cells have media flags set",
            LintTarget::MeshHeader,
        );
    }
}

fn lint_terrain(editable: &M3EditableMesh, report: &mut LintReport) {
    let cw = usize::from(editable.mesh.cell_width);
    let ch = usize::from(editable.mesh.cell_height);
    if cw == 0 || ch == 0 {
        return;
    }

    let mut reported = 0usize;
    let mut suppressed = 0usize;
    let mut first_cell: Option<(usize, usize)> = None;

    for r in 0..ch {
        for c in 0..cw {
            let Some(cell) = editable.mesh.cell_at(c, r) else {
                continue;
            };
            if (cell.flags & MESH_FLAG_CELL_VOID) != 0 {
                continue;
            }
            let render_h = m3_cell_render_height(cell);
            let phys_h = i32::from(cell.physical_height);
            let diff = (render_h - phys_h).abs();
            if diff >= RENDER_PHYSICS_DIVERGENCE_THRESHOLD {
                if first_cell.is_none() {
                    first_cell = Some((c, r));
                }
                if reported < MAX_TERRAIN_CELL_ISSUES {
                    report.push(
                        LintSeverity::Warning,
                        LintCategory::Terrain,
                        "terrain.height_divergence",
                        format!(
                            "Cell ({c}, {r}) render vs physical height differs by {:.2} WU (render {:.2}, physical {:.2})",
                            diff as f32 / WORLD_UNITS_PER_CELL as f32,
                            render_h as f32 / WORLD_UNITS_PER_CELL as f32,
                            phys_h as f32 / WORLD_UNITS_PER_CELL as f32,
                        ),
                        LintTarget::Cell(c, r),
                    );
                    reported += 1;
                } else {
                    suppressed += 1;
                }
            }
        }
    }

    if suppressed > 0
        && let Some((c, r)) = first_cell
    {
        report.push(
            LintSeverity::Info,
            LintCategory::Terrain,
            "terrain.height_divergence_more",
            format!(
                "{suppressed} additional cell(s) also have extreme render vs physical height divergence"
            ),
            LintTarget::Cell(c, r),
        );
    }
}

fn lint_palettes(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    m2_ctx: Option<&M2LintContext<'_>>,
    unit_cache: &mut UnitLintCache<'_>,
    report: &mut LintReport,
) {
    for (pal_idx, pal) in editable.mesh.palettes.iter().enumerate() {
        let Some(group) = palette_type_tag_group(pal.marker_type) else {
            continue;
        };
        let ty_label = palette_type_label(pal.marker_type);
        if is_unset_fourcc(pal.tag_id) {
            report.push(
                LintSeverity::Error,
                LintCategory::Palettes,
                "palette.missing_tag",
                format!("Palette #{pal_idx} ({ty_label}) has no {group} tag assigned"),
                LintTarget::Palette(pal_idx),
            );
            continue;
        }
        if let Some(m2) = m2_ctx
            && pal.marker_type == MarkerPaletteEntry::TYPE_UNIT
            && m2
                .m2_archive
                .find_tag_by_id(FourCC(*b"unit"), pal.tag_id)
                .is_some()
        {
            continue;
        }
        if let Some(m2) = m2_ctx
            && pal.marker_type == MarkerPaletteEntry::TYPE_SCENERY
            && m2
                .m2_archive
                .find_tag_by_id(FourCC(*b"scen"), pal.tag_id)
                .is_some()
        {
            continue;
        }
        let key = TagKey::new(group, pal.tag_id);
        if !tag_exists(project, catalog, key) {
            if m2_ctx.is_some() && pal.marker_type == MarkerPaletteEntry::TYPE_UNIT {
                continue;
            }
            report.push(
                LintSeverity::Error,
                LintCategory::Palettes,
                "palette.missing_tag",
                format!("Palette #{pal_idx} ({ty_label}) references missing tag {key}"),
                LintTarget::Palette(pal_idx),
            );
            continue;
        }
        if pal.marker_type == MarkerPaletteEntry::TYPE_UNIT
            && let Some(monster_tag) = unit_cache.unit_monster_tag(pal.tag_id)
        {
            let mons_key = TagKey::new(FourCC(*b"mons"), monster_tag);
            if is_unset_fourcc(monster_tag) || !unit_cache.monster_exists(monster_tag) {
                report.push(
                    LintSeverity::Error,
                    LintCategory::Palettes,
                    "palette.missing_monster_tag",
                    format!(
                        "Palette #{pal_idx} (unit {key}) references missing monster tag {mons_key}"
                    ),
                    LintTarget::Palette(pal_idx),
                );
            }
        }
    }
}

fn lint_m2_target(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    m2: M2LintContext<'_>,
    report: &mut LintReport,
) {
    let unit_group = FourCC(*b"unit");
    let m3_effective = project.effective_archive(catalog).ok();

    for (pal_idx, pal) in editable.mesh.palettes.iter().enumerate() {
        match pal.marker_type {
            MarkerPaletteEntry::TYPE_UNIT => {
                if is_unset_fourcc(pal.tag_id) {
                    continue;
                }
                if m2.native_m2_units {
                    if m2
                        .m2_archive
                        .find_tag_by_id(unit_group, pal.tag_id)
                        .is_none()
                    {
                        report.push(
                            LintSeverity::Error,
                            LintCategory::Myth2Target,
                            "m2.missing_unit",
                            format!(
                                "Palette #{pal_idx}: Myth II unit tag '{}' not found in Myth II archive",
                                pal.tag_id
                            ),
                            LintTarget::Palette(pal_idx),
                        );
                    }
                } else {
                    let mapping = map_m3_unit_to_m2_optional(
                        pal.tag_id,
                        m2.m2_archive,
                        m3_effective.as_ref(),
                        false,
                    );
                    if m2
                        .m2_archive
                        .find_tag_by_id(unit_group, mapping.m2_tag)
                        .is_none()
                    {
                        report.push(
                            LintSeverity::Error,
                            LintCategory::Myth2Target,
                            "m2.missing_unit",
                            format!(
                                "Palette #{pal_idx}: unit '{}' mapped to missing Myth II unit '{}'",
                                pal.tag_id, mapping.m2_tag
                            ),
                            LintTarget::Palette(pal_idx),
                        );
                    } else if matches!(
                        mapping.source,
                        UnitMappingSource::ClassifiedFallback | UnitMappingSource::DefaultFallback
                    ) {
                        report.push(
                            LintSeverity::Warning,
                            LintCategory::Myth2Target,
                            "m2.fallback_unit",
                            format!(
                                "Palette #{pal_idx}: M3 unit '{}' is not in Myth II or the curated map (falls back to '{}')",
                                pal.tag_id, mapping.m2_tag
                            ),
                            LintTarget::Palette(pal_idx),
                        );
                    }
                }
            }
            M3_MARKER_TYPE_PROJECTILE | M3_MARKER_TYPE_LOCAL_PROJ_GROUP => {
                let kind = if pal.marker_type == M3_MARKER_TYPE_PROJECTILE {
                    "M3 Projectile (type 9)"
                } else {
                    "M3 Local Projectile Group (type 10)"
                };
                report.push(
                    LintSeverity::Warning,
                    LintCategory::Myth2Target,
                    "m2.stripped_marker_type",
                    format!(
                        "Palette #{pal_idx} ({kind}, '{}') will be stripped when running in Myth II",
                        pal.tag_id
                    ),
                    LintTarget::Palette(pal_idx),
                );
            }
            _ => {}
        }
    }

    if let Some(overlay) = m2.balance_overlay {
        for diag in overlay.validate_against_m2_archive(m2.m2_archive) {
            report.push(
                LintSeverity::Error,
                LintCategory::Myth2Target,
                "m2.balance_missing_unit",
                diag.message,
                LintTarget::MeshHeader,
            );
        }
    }

    let solid_cells =
        collect_solid_m3_scenery_cells(&editable.mesh, Some(m2.m2_archive), |scen_id| {
            let key = TagKey::new(FourCC(*b"scen"), scen_id);
            let bytes = resolve_tag_cow(project, catalog, key)?;
            M3SceneryTag::from_bytes(&bytes).ok().map(|s| s.flags)
        });

    let cw = i32::from(editable.mesh.cell_width);
    let ch = i32::from(editable.mesh.cell_height);
    let max_x = cw * WORLD_UNITS_PER_CELL;
    let max_y = ch * WORLD_UNITS_PER_CELL;

    for (idx, m) in editable.mesh.markers.iter().enumerate() {
        let target = LintTarget::Marker(u16::try_from(idx).unwrap_or(u16::MAX));
        if matches!(
            m.marker_type,
            M3_MARKER_TYPE_PROJECTILE | M3_MARKER_TYPE_LOCAL_PROJ_GROUP
        ) {
            if global_palette_index_for_marker(editable, m).is_none() {
                report.push(
                    LintSeverity::Warning,
                    LintCategory::Myth2Target,
                    "m2.stripped_marker_type",
                    format!(
                        "Marker #{idx} (M3 type {}, id {}) will be stripped in Myth II",
                        m.marker_type, m.marker_id
                    ),
                    target,
                );
            }
            continue;
        }

        if m.marker_type != MarkerPaletteEntry::TYPE_UNIT || (m.flags & 0x0001) != 0 {
            continue;
        }
        if cw == 0 || ch == 0 || !point_in_world_bounds(m.x, m.y, max_x, max_y) {
            continue;
        }
        let cell_c = (m.x >> 9).clamp(0, cw - 1) as usize;
        let cell_r = (m.y >> 9).clamp(0, ch - 1) as usize;

        if let Some(scenery_ids) = solid_cells.get(&(cell_c, cell_r)) {
            let tags_str = scenery_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            report.push(
                LintSeverity::Warning,
                LintCategory::Myth2Target,
                "m2.unit_on_solid_obstacle",
                format!(
                    "Unit marker #{idx} (id {}) overlaps stamped solid M3 obstacle ({tags_str}) at cell ({cell_c}, {cell_r})",
                    m.marker_id
                ),
                target,
            );
        }

        if let Some(cell) = editable.mesh.cell_at(cell_c, cell_r)
            && (cell.flags & MESH_FLAG_CELL_VOID) == 0
            && is_m2_terrain_impassable_at(cell.flags, m.x, m.y)
        {
            let t = cell_terrain_type_at(cell.flags, m.x, m.y);
            let t_name = TERRAIN_TYPES[usize::from(t & 0x0f)].name;
            report.push(
                LintSeverity::Warning,
                LintCategory::Myth2Target,
                "m2.unit_on_impassable_cell",
                format!(
                    "Unit marker #{idx} (id {}) spawns on impassable Myth II cell ({cell_c}, {cell_r}) ('{t_name}', type {t})",
                    m.marker_id
                ),
                target,
            );
        }
    }

    let budgets = compute_team_point_budgets(
        &editable.mesh,
        m2.m2_archive,
        m3_effective.as_ref(),
        m2.native_m2_units,
    );
    if let Some(imb) = check_team_point_imbalance(&budgets, m2.team_imbalance_threshold) {
        report.push(
            LintSeverity::Warning,
            LintCategory::Myth2Target,
            "m2.team_point_imbalance",
            format!(
                "Team starting point imbalance: Team {} has {} pts vs Team {} with {} pts (diff {} pts)",
                imb.max_team, imb.max_points, imb.min_team, imb.min_points, imb.difference
            ),
            LintTarget::MeshHeader,
        );
    }

    if m2.check_self_contained
        && let Ok(violations) =
            validate_project_self_contained(project, catalog, Some(m2.m2_archive))
    {
        for v in violations {
            report.push(
                LintSeverity::Error,
                LintCategory::Myth2Target,
                "m2.base_asset_violation",
                v.describe(),
                LintTarget::MeshHeader,
            );
        }
    }
}

fn lint_markers(
    editable: &M3EditableMesh,
    unit_cache: &mut UnitLintCache<'_>,
    report: &mut LintReport,
) {
    let cw = i32::from(editable.mesh.cell_width);
    let ch = i32::from(editable.mesh.cell_height);
    let max_x = cw * WORLD_UNITS_PER_CELL;
    let max_y = ch * WORLD_UNITS_PER_CELL;

    let [margin_top, margin_left, margin_bottom, margin_right] = editable.header.edge_margins;
    let margins_valid = margin_top >= 0
        && margin_left >= 0
        && margin_bottom >= 0
        && margin_right >= 0
        && i32::from(margin_top) + i32::from(margin_bottom) < ch
        && i32::from(margin_left) + i32::from(margin_right) < cw;

    let mut id_counts: HashMap<(i16, i16), usize> = HashMap::new();
    for m in &editable.mesh.markers {
        if m.marker_id != 0 && m.marker_id != -1 {
            *id_counts.entry((m.marker_type, m.marker_id)).or_insert(0) += 1;
        }
    }

    let mut margin_other_count = 0usize;
    let mut first_margin_other: Option<LintTarget> = None;

    for (idx, m) in editable.mesh.markers.iter().enumerate() {
        let target = LintTarget::Marker(u16::try_from(idx).unwrap_or(u16::MAX));
        let ty_label = palette_type_label(m.marker_type);

        if m.marker_id != 0
            && m.marker_id != -1
            && id_counts
                .get(&(m.marker_type, m.marker_id))
                .copied()
                .unwrap_or(0)
                > 1
        {
            report.push(
                LintSeverity::Error,
                LintCategory::Markers,
                "marker.duplicate_id",
                format!(
                    "Marker #{idx} ({ty_label}) has duplicate marker_id {}",
                    m.marker_id
                ),
                target,
            );
        }

        let resolved_pal = if m.palette_index < 0 {
            report.push(
                LintSeverity::Error,
                LintCategory::Markers,
                "marker.invalid_palette",
                format!(
                    "Marker #{idx} ({ty_label}, id {}) has negative palette_index {}",
                    m.marker_id, m.palette_index
                ),
                target,
            );
            None
        } else if let Some(gi) = global_palette_index_for_marker(editable, m) {
            editable.mesh.palettes.get(gi)
        } else {
            let detail = match editable.mesh.palettes.get(m.palette_index as usize) {
                Some(wrong) if wrong.marker_type != m.marker_type => format!(
                    "palette slot {} is for {} instead of {ty_label}",
                    m.palette_index,
                    palette_type_label(wrong.marker_type),
                ),
                _ => format!(
                    "palette_index {} is out of bounds for {ty_label}",
                    m.palette_index
                ),
            };
            report.push(
                LintSeverity::Error,
                LintCategory::Markers,
                "marker.invalid_palette",
                format!("Marker #{idx} ({ty_label}, id {}): {detail}", m.marker_id),
                target,
            );
            None
        };

        if cw == 0 || ch == 0 {
            continue;
        }

        if !point_in_world_bounds(m.x, m.y, max_x, max_y) {
            report.push(
                LintSeverity::Error,
                LintCategory::Markers,
                "marker.out_of_bounds",
                format!(
                    "Marker #{idx} ({ty_label}, id {}) at ({:.2}, {:.2}) WU is outside map bounds [0..{cw}, 0..{ch}]",
                    m.marker_id,
                    m.x as f32 / WORLD_UNITS_PER_CELL as f32,
                    m.y as f32 / WORLD_UNITS_PER_CELL as f32,
                ),
                target,
            );
            continue;
        }

        if margins_valid {
            let min_play_x = i32::from(margin_left) * WORLD_UNITS_PER_CELL;
            let max_play_x = (cw - i32::from(margin_right)) * WORLD_UNITS_PER_CELL;
            let min_play_y = i32::from(margin_top) * WORLD_UNITS_PER_CELL;
            let max_play_y = (ch - i32::from(margin_bottom)) * WORLD_UNITS_PER_CELL;
            if m.x < min_play_x || m.x > max_play_x || m.y < min_play_y || m.y > max_play_y {
                if m.marker_type == MarkerPaletteEntry::TYPE_UNIT
                    || m.marker_type == MarkerPaletteEntry::TYPE_OBSERVER
                {
                    report.push(
                        LintSeverity::Warning,
                        LintCategory::Markers,
                        "marker.inside_edge_margin",
                        format!(
                            "Marker #{idx} ({ty_label}, id {}) at ({:.2}, {:.2}) WU lies inside the map edge margin",
                            m.marker_id,
                            m.x as f32 / WORLD_UNITS_PER_CELL as f32,
                            m.y as f32 / WORLD_UNITS_PER_CELL as f32,
                        ),
                        target,
                    );
                } else {
                    if first_margin_other.is_none() {
                        first_margin_other = Some(target);
                    }
                    margin_other_count += 1;
                }
            }
        }

        let cell_c = (m.x >> 9).clamp(0, cw - 1) as usize;
        let cell_r = (m.y >> 9).clamp(0, ch - 1) as usize;
        if let Some(cell) = editable.mesh.cell_at(cell_c, cell_r) {
            if m.marker_type == MarkerPaletteEntry::TYPE_UNIT {
                if (cell.flags & MESH_FLAG_CELL_VOID) != 0 {
                    report.push(
                        LintSeverity::Error,
                        LintCategory::Markers,
                        "marker.unit_on_void",
                        format!(
                            "Unit marker #{idx} (id {}) spawns on void cell ({cell_c}, {cell_r})",
                            m.marker_id
                        ),
                        target,
                    );
                } else if let Some(pal) = resolved_pal
                    && !is_unset_fourcc(pal.tag_id)
                    && let Some(mons_terrain) = unit_cache.unit_monster_terrain(pal.tag_id)
                    && (mons_terrain.speeds.iter().any(|&s| s != 0)
                        || mons_terrain.costs.iter().any(|&c| c < 0))
                {
                    let t = cell_terrain_type_at(cell.flags, m.x, m.y);
                    let t_idx = usize::from(t & 0x0f);
                    let speed_impassable = mons_terrain.speeds.iter().any(|&s| s != 0)
                        && mons_terrain.speeds[t_idx] == 0;
                    let cost_impassable = mons_terrain.costs[t_idx] < 0;
                    if speed_impassable || cost_impassable {
                        let t_name = TERRAIN_TYPES[t_idx].name;
                        report.push(
                            LintSeverity::Warning,
                            LintCategory::Markers,
                            "marker.unit_on_impassable",
                            format!(
                                "Unit marker #{idx} (id {}, unit {}) spawns on impassable terrain '{t_name}' (type {t}) at cell ({cell_c}, {cell_r})",
                                m.marker_id, pal.tag_id
                            ),
                            target,
                        );
                    }
                }
            }

            if (cell.flags & MESH_FLAG_CELL_VOID) == 0 && m.z != 0 {
                let ground_wu = editable.mesh.terrain_height_at(
                    m.x as f32 / WORLD_UNITS_PER_CELL as f32,
                    m.y as f32 / WORLD_UNITS_PER_CELL as f32,
                );
                let ground_z = (ground_wu * WORLD_UNITS_PER_CELL as f32).round() as i32;
                let delta_z = m.z - ground_z;
                if delta_z < -MARKER_UNDERGROUND_THRESHOLD {
                    report.push(
                        LintSeverity::Warning,
                        LintCategory::Markers,
                        "marker.height_anomaly",
                        format!(
                            "Marker #{idx} ({ty_label}, id {}) is {:.2} WU below terrain surface",
                            m.marker_id,
                            (-delta_z) as f32 / WORLD_UNITS_PER_CELL as f32,
                        ),
                        target,
                    );
                } else if delta_z > MARKER_SKY_THRESHOLD
                    && m.marker_type != MarkerPaletteEntry::TYPE_OBSERVER
                {
                    report.push(
                        LintSeverity::Warning,
                        LintCategory::Markers,
                        "marker.height_anomaly",
                        format!(
                            "Marker #{idx} ({ty_label}, id {}) is {:.2} WU above terrain surface",
                            m.marker_id,
                            delta_z as f32 / WORLD_UNITS_PER_CELL as f32,
                        ),
                        target,
                    );
                }
            }
        }
    }

    if margin_other_count > 0
        && let Some(first_target) = first_margin_other
    {
        report.push(
            LintSeverity::Info,
            LintCategory::Markers,
            "marker.inside_edge_margin",
            format!("{margin_other_count} non-unit marker(s) lie inside the map edge margins"),
            first_target,
        );
    }
}

fn lint_map_actions(
    editable: &M3EditableMesh,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    report: &mut LintReport,
) {
    let actions = &editable.map_actions.actions;
    if actions.is_empty() {
        return;
    }

    let cw = i32::from(editable.mesh.cell_width);
    let ch = i32::from(editable.mesh.cell_height);
    let max_x = cw * WORLD_UNITS_PER_CELL;
    let max_y = ch * WORLD_UNITS_PER_CELL;

    let mut action_id_counts: HashMap<u16, usize> = HashMap::new();
    for a in actions {
        *action_id_counts.entry(a.identifier).or_insert(0) += 1;
    }

    let mut reported_dup_ids: HashSet<u16> = HashSet::new();
    for a in actions {
        if a.identifier == 0 {
            report.push(
                LintSeverity::Warning,
                LintCategory::MapActions,
                "action.reserved_id",
                "Map action uses reserved identifier #0",
                LintTarget::MapAction(0),
            );
        }
        let count = action_id_counts.get(&a.identifier).copied().unwrap_or(0);
        if count > 1 && reported_dup_ids.insert(a.identifier) {
            report.push(
                LintSeverity::Error,
                LintCategory::MapActions,
                "action.duplicate_id",
                format!(
                    "Duplicate map action ID #{} (defined {count} times)",
                    a.identifier
                ),
                LintTarget::MapAction(a.identifier),
            );
        }
    }

    let mut marker_types_by_id: HashMap<i16, Vec<i16>> = HashMap::new();
    for m in &editable.mesh.markers {
        let types = marker_types_by_id.entry(m.marker_id).or_default();
        if !types.contains(&m.marker_type) {
            types.push(m.marker_type);
        }
    }

    for action in actions {
        let target = LintTarget::MapAction(action.identifier);
        let name = action_display_name(action);
        let action_label = if name.is_empty() {
            format!("Action #{}", action.identifier)
        } else {
            format!("Action #{} ('{name}')", action.identifier)
        };

        for param in &action.parameters {
            if param.count <= 0 || param.values.is_empty() {
                continue;
            }
            if param.kind == 3 {
                for &raw_val in &param.values {
                    let ref_id = param_value_to_action_id(raw_val);
                    if !action_id_counts.contains_key(&ref_id) {
                        report.push(
                            LintSeverity::Error,
                            LintCategory::MapActions,
                            "action.broken_action_ref",
                            format!(
                                "{action_label} param '{}' references missing action ID #{ref_id}",
                                param.name
                            ),
                            target,
                        );
                    }
                }
            } else if let Some(expected_type) = parameter_marker_type(param.kind) {
                for &raw_val in &param.values {
                    let mid = raw_val as i16;
                    match marker_types_by_id.get(&mid) {
                        None => {
                            report.push(
                                LintSeverity::Error,
                                LintCategory::MapActions,
                                "action.broken_marker_ref",
                                format!(
                                    "{action_label} param '{}' references missing {} marker ID {mid}",
                                    param.name,
                                    palette_type_label(expected_type),
                                ),
                                target,
                            );
                        }
                        Some(actual_types) if !actual_types.contains(&expected_type) => {
                            let found_labels: Vec<&str> = actual_types
                                .iter()
                                .map(|&t| palette_type_label(t))
                                .collect();
                            report.push(
                                LintSeverity::Warning,
                                LintCategory::MapActions,
                                "action.wrong_marker_type",
                                format!(
                                    "{action_label} param '{}' expects {} marker ID {mid}, but marker ID {mid} is {}",
                                    param.name,
                                    palette_type_label(expected_type),
                                    found_labels.join("/"),
                                ),
                                target,
                            );
                        }
                        Some(_) => {}
                    }
                }
            } else if let Some(group) = parameter_tag_group(param.kind) {
                for &raw_val in &param.values {
                    let raw_u32 = raw_val as u32;
                    if raw_u32 == 0 || raw_u32 == u32::MAX {
                        continue;
                    }
                    let id = FourCC(raw_u32.to_be_bytes());
                    let key = TagKey::new(group, id);
                    if !tag_exists(project, catalog, key) {
                        report.push(
                            LintSeverity::Error,
                            LintCategory::MapActions,
                            "action.broken_tag_ref",
                            format!(
                                "{action_label} param '{}' references missing tag {key}",
                                param.name
                            ),
                            target,
                        );
                    }
                }
            } else if param.kind == 13 && cw > 0 && ch > 0 {
                for (i, chunk) in param.values.chunks(2).enumerate() {
                    if chunk.len() == 2 && !point_in_world_bounds(chunk[0], chunk[1], max_x, max_y)
                    {
                        report.push(
                            LintSeverity::Warning,
                            LintCategory::MapActions,
                            "action.point_oob",
                            format!(
                                "{action_label} param '{}' point2d[{i}] ({:.2}, {:.2}) WU is outside map bounds [0..{cw}, 0..{ch}]",
                                param.name,
                                chunk[0] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[1] as f32 / WORLD_UNITS_PER_CELL as f32,
                            ),
                            target,
                        );
                    }
                }
            } else if param.kind == 14 && cw > 0 && ch > 0 {
                for (i, chunk) in param.values.chunks(4).enumerate() {
                    if chunk.len() == 4
                        && (!point_in_world_bounds(chunk[0], chunk[1], max_x, max_y)
                            || !point_in_world_bounds(chunk[2], chunk[3], max_x, max_y))
                    {
                        report.push(
                            LintSeverity::Warning,
                            LintCategory::MapActions,
                            "action.point_oob",
                            format!(
                                "{action_label} param '{}' rect2d[{i}] ({:.2}, {:.2})..({:.2}, {:.2}) WU is outside map bounds [0..{cw}, 0..{ch}]",
                                param.name,
                                chunk[0] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[1] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[2] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[3] as f32 / WORLD_UNITS_PER_CELL as f32,
                            ),
                            target,
                        );
                    }
                }
            } else if param.kind == 18 && cw > 0 && ch > 0 {
                for (i, chunk) in param.values.chunks(3).enumerate() {
                    if chunk.len() == 3 && !point_in_world_bounds(chunk[0], chunk[1], max_x, max_y)
                    {
                        report.push(
                            LintSeverity::Warning,
                            LintCategory::MapActions,
                            "action.point_oob",
                            format!(
                                "{action_label} param '{}' point3d[{i}] ({:.2}, {:.2}, {:.2}) WU is outside map bounds [0..{cw}, 0..{ch}]",
                                param.name,
                                chunk[0] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[1] as f32 / WORLD_UNITS_PER_CELL as f32,
                                chunk[2] as f32 / WORLD_UNITS_PER_CELL as f32,
                            ),
                            target,
                        );
                    }
                }
            }
        }
    }
}

fn severity_badge_colors(palette: &BallisticPalette, severity: LintSeverity) -> (Color32, Color32) {
    match severity {
        LintSeverity::Error => (palette.badge_invalid_bg, palette.badge_text),
        LintSeverity::Warning => (palette.badge_unconfigured_bg, palette.badge_text),
        LintSeverity::Info => (palette.origin_plugin_bg, palette.badge_text),
    }
}

fn severity_dot_color(palette: &BallisticPalette, severity: LintSeverity) -> Color32 {
    match severity {
        LintSeverity::Error => palette.status_error_text,
        LintSeverity::Warning => palette.status_warn_text,
        LintSeverity::Info => palette.accent_text,
    }
}

fn render_severity_pill(
    ui: &mut egui::Ui,
    palette: &BallisticPalette,
    severity: LintSeverity,
    count: usize,
    active: &mut bool,
) {
    let (badge_bg, badge_fg) = severity_badge_colors(palette, severity);
    let fill = if *active {
        badge_bg
    } else {
        palette.meta_badge_bg
    };
    let text_color = if *active {
        badge_fg
    } else {
        palette.muted_text
    };
    let label = format!("{} {}", count, severity.label());
    let btn = egui::Button::new(RichText::new(label).small().strong().color(text_color))
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            if *active {
                badge_bg
            } else {
                palette.panel_border
            },
        ))
        .corner_radius(CornerRadius::same(4));
    if ui.add(btn).clicked() {
        *active = !*active;
    }
}

pub fn render_linter_panel(
    ui: &mut egui::Ui,
    report: &LintReport,
    filter: &mut LintFilterState,
) -> Option<LintTarget> {
    let palette = BallisticPalette::for_ui(ui);
    let mut jumped: Option<LintTarget> = None;

    let errors = report.error_count();
    let warnings = report.warning_count();
    let infos = report.info_count();

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Map Validation")
                .strong()
                .color(palette.heading_text),
        );
        ui.add_space(4.0);
        render_severity_pill(
            ui,
            &palette,
            LintSeverity::Error,
            errors,
            &mut filter.show_errors,
        );
        render_severity_pill(
            ui,
            &palette,
            LintSeverity::Warning,
            warnings,
            &mut filter.show_warnings,
        );
        render_severity_pill(
            ui,
            &palette,
            LintSeverity::Info,
            infos,
            &mut filter.show_info,
        );

        ui.separator();

        let selected_cat = filter
            .category
            .map_or("All Categories", LintCategory::label);
        egui::ComboBox::from_id_salt("linter_category_filter")
            .width(128.0)
            .selected_text(selected_cat)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut filter.category, None, "All Categories");
                for cat in LintCategory::ALL {
                    let count = report.count_by_category(cat);
                    let text = format!("{} ({count})", cat.label());
                    ui.selectable_value(&mut filter.category, Some(cat), text);
                }
            });

        ui.add(
            egui::TextEdit::singleline(&mut filter.search_query)
                .desired_width(180.0)
                .hint_text("Filter issues..."),
        );
        if !filter.search_query.is_empty() && ui.small_button("Clear").clicked() {
            filter.search_query.clear();
        }
    });

    ui.separator();

    let visible = report.filtered_issues(filter);
    if report.is_empty() {
        egui::Frame::new()
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.colored_label(
                    palette.status_ok_text,
                    "No issues found. Map passes all validation checks.",
                );
            });
        return None;
    }

    if visible.is_empty() {
        ui.colored_label(
            palette.muted_text,
            format!(
                "No issues match current filters ({} total hidden).",
                report.issues.len()
            ),
        );
        return None;
    }

    let row_height = (ui.text_style_height(&egui::TextStyle::Body) + 14.0).max(28.0);
    egui::ScrollArea::vertical()
        .id_salt("linter_issues_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, row_height, visible.len(), |ui, row_range| {
            for row_idx in row_range {
                let issue = visible[row_idx];
                let (sev_bg, sev_fg) = severity_badge_colors(&palette, issue.severity);
                let dot_color = severity_dot_color(&palette, issue.severity);
                let row_bg = if row_idx % 2 == 0 {
                    palette.card_bg
                } else {
                    palette.panel_bg
                };

                let frame_resp = egui::Frame::new()
                    .fill(row_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 3.5, dot_color);

                            egui::Frame::new()
                                .fill(sev_bg)
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(4, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(issue.severity.short_label())
                                            .small()
                                            .strong()
                                            .color(sev_fg),
                                    );
                                });

                            egui::Frame::new()
                                .fill(palette.meta_badge_bg)
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(5, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(issue.category.label())
                                            .small()
                                            .color(palette.meta_badge_text),
                                    );
                                });

                            ui.add(
                                egui::Label::new(
                                    RichText::new(&issue.message).color(palette.body_text),
                                )
                                .truncate(),
                            );

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let jump_btn = egui::Button::new(
                                        RichText::new(format!("Jump: {}", issue.target.label()))
                                            .small()
                                            .color(palette.accent_text),
                                    )
                                    .fill(palette.panel_bg)
                                    .stroke(Stroke::new(1.0, palette.panel_border));
                                    if ui.add(jump_btn).clicked() {
                                        jumped = Some(issue.target);
                                    }
                                },
                            );
                        });
                    });

                let row_click = ui
                    .interact(
                        frame_resp.response.rect,
                        ui.make_persistent_id(("linter_row", row_idx, issue.code)),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!(
                        "{} — click to jump to {}",
                        issue.code,
                        issue.target.label()
                    ));
                if row_click.hovered() {
                    ui.painter().rect_stroke(
                        frame_resp.response.rect,
                        CornerRadius::same(4),
                        Stroke::new(1.0, palette.accent_text),
                        egui::StrokeKind::Inside,
                    );
                }
                if row_click.clicked() {
                    jumped = Some(issue.target);
                }
            }
        });

    jumped
}
