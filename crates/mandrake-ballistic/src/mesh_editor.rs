use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub const MESH_LINT_DEBOUNCE: Duration = Duration::from_millis(250);

use anyhow::Result;
use egui::{
    Color32, CornerRadius, Margin, PointerButton, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use mandrake_common::FourCC;
use mandrake_m3_in_m2::{TeamPointBudget, TeamPointImbalance};
use mandrake_tag::m3::M3EditableMesh;

use crate::camera::EditorCamera;
use crate::catalog::TagKey;
use crate::colormap_paint::{
    ColormapBrushMode, ColormapBrushSettings, ColormapBrushShape, ColormapCanvas, PixelRect,
};
use crate::lightmap_bake::{BakedLightmap, LightmapBakeOptions};
use crate::map_actions_ui::MapActionsEditorState;
use crate::map_linter::{LintFilterState, LintReport, LintTarget};
use crate::map_script::{ScriptCompileError, compile_map_actions, decompile_map_actions};
use crate::mesh_edit::{
    AxisMode, BandGridSession, BrushSettings, BrushShape, CellPaintStroke, MarkerDragSession,
    MeshEditTool, PALETTE_TYPE_OPTIONS, PullGridSession, SmoothGridSession,
    cmd_auto_set_media_terrain_type, cmd_clear_pitch_and_roll, cmd_delete_markers,
    cmd_delete_palette, cmd_place_marker, cmd_raise_mesh_edges, cmd_set_physical_to_render,
    cmd_set_render_to_physical, palette_marker_counts, palette_type_label, palette_type_tag_group,
    select_markers_for_palette, select_markers_for_team_group,
};
use crate::overlays::{BrushCursorOverlay, MarkerOverlayInput, TERRAIN_TYPES};
use crate::picking::{
    ClickTarget, MeshPickHit, cells_in_screen_rect, markers_in_screen_rect, pick_marker,
    pick_mesh_grid, ray_horizontal_plane_xz, ray_vertical_axis_y,
};
use crate::theme::BallisticPalette;
use crate::undo::{MeshEditCommand, MeshSyncScope, MeshUndoStack};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MeshBottomDrawer {
    #[default]
    None,
    Details,
    MapActions,
    Problems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColormapAccess {
    MissingTag,
    ReadOnly(TagKey),
    Editable(TagKey),
}

#[derive(Clone, Debug)]
pub enum ActiveViewportDrag {
    None,
    PullGrid {
        session: PullGridSession,
        anchor_world: [f32; 3],
        start_y: f32,
        start_screen_y: f32,
        last_delta: f32,
    },
    SmoothGrid {
        session: SmoothGridSession,
        anchor_world: [f32; 3],
        start_y: f32,
        start_screen_y: f32,
        last_delta: f32,
    },
    BandGridMarquee {
        start: Pos2,
        current: Pos2,
        base_selection: HashSet<usize>,
        remove: bool,
    },
    BandGridElevate {
        session: BandGridSession,
        anchor_world: [f32; 3],
        start_y: f32,
        start_screen_y: f32,
        last_delta: f32,
    },
    TerrainPaint {
        stroke: CellPaintStroke,
    },
    WaterPaint {
        stroke: CellPaintStroke,
        enable: bool,
    },
    MarkerMarquee {
        start: Pos2,
        current: Pos2,
        base_selection: HashSet<usize>,
        remove: bool,
    },
    MarkerMoveXZ {
        session: MarkerDragSession,
        plane_y: f32,
        start_col: f32,
        start_row: f32,
        last_offset: [f32; 2],
    },
    MarkerElevateZ {
        session: MarkerDragSession,
        anchor_world: [f32; 3],
        start_y: f32,
        start_screen_y: f32,
        last_delta: f32,
    },
    MarkerRotateYaw {
        session: MarkerDragSession,
        start_screen_x: f32,
        last_delta_deg: f32,
    },
    ColormapPaint {
        last_cell: Option<(f32, f32)>,
    },
}

#[derive(Clone, Debug)]
pub enum MeshUiAction {
    CopyMeshToPlugin,
    CopyColormapToPlugin,
    PersistAndSync {
        scope: MeshSyncScope,
        status: String,
    },
    LiveSync(MeshSyncScope),
    UploadColormapRegion(PixelRect),
    CommitColormapTiles {
        status: String,
    },
    SyncColormapFromUndo {
        rects: Vec<PixelRect>,
        status: String,
    },
    OpenBakeLightmapModal,
    JumpToLintTarget(LintTarget),
    OpenEditMarkerDialog,
    OpenNewPaletteDialog,
    OpenEditPaletteDialog(usize),
    ConvertMeshToNativeM2,
    ImportMapActions,
    ExportMapActions,
    Undo,
    Redo,
    StatusMessage(String),
    ReadOnlyBlocked,
}

#[derive(Clone, Debug)]
pub struct M2PaletteRowInfo {
    pub original_tag: FourCC,
    pub resolved_m2_tag: FourCC,
    pub unit_name: String,
    pub point_cost: i16,
    pub is_missing: bool,
}

#[derive(Clone, Debug)]
pub struct M2PaletteSidebarView {
    pub budgets: Vec<TeamPointBudget>,
    pub imbalance: Option<TeamPointImbalance>,
    pub native_m2_units: bool,
    pub unit_rows: HashMap<usize, M2PaletteRowInfo>,
}

pub struct MeshEditorSession {
    pub editable: M3EditableMesh,
    pub undo: MeshUndoStack,
    pub tool: MeshEditTool,
    pub brush: BrushSettings,
    pub colormap_brush: ColormapBrushSettings,
    pub colormap_canvas: Option<ColormapCanvas>,
    pub colormap_error: Option<String>,
    pub colormap_quality: u8,
    pub lightmap_options: LightmapBakeOptions,
    pub last_baked_lightmap: Option<BakedLightmap>,
    pub last_baked_lightmap_options: Option<LightmapBakeOptions>,
    pub lightmap_preview_active: bool,
    pub lint_report: Option<LintReport>,
    pub lint_filter: LintFilterState,
    pub lint_dirty: bool,
    pub lint_dirty_since: Option<Instant>,
    pub water_erase_mode: bool,
    pub marker_place_mode: bool,
    pub selected_cells: HashSet<usize>,
    pub selected_markers: HashSet<usize>,
    pub selected_palette: Option<usize>,
    pub palette_type_filter: Option<i16>,
    pub show_palette_sidebar: bool,
    pub bottom_drawer: MeshBottomDrawer,
    pub hover_hit: Option<MeshPickHit>,
    pub active_drag: ActiveViewportDrag,
    pub script_text: String,
    pub script_dirty: bool,
    pub script_error: Option<ScriptCompileError>,
    pub script_action_count: usize,
    pub map_actions_ui: MapActionsEditorState,
}

impl MeshEditorSession {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let editable = M3EditableMesh::from_bytes(data)?;
        let script_text = decompile_map_actions(&editable.map_actions);
        let script_action_count = editable.map_actions.actions.len();
        let selected_palette = if editable.mesh.palettes.is_empty() {
            None
        } else {
            Some(0)
        };
        Ok(Self {
            editable,
            undo: MeshUndoStack::default(),
            tool: MeshEditTool::PullGrid,
            brush: BrushSettings::default(),
            colormap_brush: ColormapBrushSettings::default(),
            colormap_canvas: None,
            colormap_error: None,
            colormap_quality: 85,
            lightmap_options: LightmapBakeOptions::default(),
            last_baked_lightmap: None,
            last_baked_lightmap_options: None,
            lightmap_preview_active: false,
            lint_report: None,
            lint_filter: LintFilterState::default(),
            lint_dirty: true,
            lint_dirty_since: None,
            water_erase_mode: false,
            marker_place_mode: false,
            selected_cells: HashSet::new(),
            selected_markers: HashSet::new(),
            selected_palette,
            palette_type_filter: None,
            show_palette_sidebar: false,
            bottom_drawer: MeshBottomDrawer::None,
            hover_hit: None,
            active_drag: ActiveViewportDrag::None,
            script_text,
            script_dirty: false,
            script_error: None,
            script_action_count,
            map_actions_ui: MapActionsEditorState {
                selected_action: (script_action_count > 0).then_some(0),
                ..MapActionsEditorState::default()
            },
        })
    }

    pub fn reload_from_bytes(&mut self, data: &[u8]) -> Result<()> {
        let editable = M3EditableMesh::from_bytes(data)?;
        self.editable = editable;
        self.undo.clear();
        self.colormap_canvas = None;
        self.colormap_error = None;
        self.last_baked_lightmap = None;
        self.last_baked_lightmap_options = None;
        self.lightmap_preview_active = false;
        self.lint_report = None;
        self.lint_dirty = true;
        self.lint_dirty_since = None;
        self.selected_cells.clear();
        self.selected_markers.clear();
        self.active_drag = ActiveViewportDrag::None;
        self.selected_palette = if self.editable.mesh.palettes.is_empty() {
            None
        } else {
            Some(0)
        };
        self.reload_script_from_mesh();
        self.map_actions_ui.bump_revision();
        self.map_actions_ui.pending_point_pick = None;
        self.map_actions_ui.pending_edit = None;
        self.ensure_selected_action_valid();
        Ok(())
    }

    pub fn mark_lint_dirty(&mut self) {
        self.lint_dirty = true;
        self.lint_dirty_since = Some(Instant::now());
    }

    pub fn debounced_lint_wait(&self, now: Instant) -> Option<Duration> {
        if self.lint_report.is_none() {
            return Some(Duration::ZERO);
        }
        if !self.lint_dirty {
            return None;
        }
        let Some(since) = self.lint_dirty_since else {
            return Some(Duration::ZERO);
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= MESH_LINT_DEBOUNCE {
            Some(Duration::ZERO)
        } else {
            Some(MESH_LINT_DEBOUNCE.saturating_sub(elapsed))
        }
    }

    pub fn invalidate_colormap_cache(&mut self) {
        self.colormap_canvas = None;
        self.colormap_error = None;
        self.undo.prune_colormap_commands();
    }

    pub fn invalidate_baked_lightmap(&mut self) {
        self.last_baked_lightmap = None;
        self.last_baked_lightmap_options = None;
    }

    pub fn apply_colormap_stroke_points(
        &mut self,
        points: &[(f32, f32)],
        actions: &mut Vec<MeshUiAction>,
    ) -> usize {
        let cw = self.editable.mesh.cell_width;
        let ch = self.editable.mesh.cell_height;
        let Some(canvas) = self.colormap_canvas.as_mut() else {
            return 0;
        };
        canvas.begin_stroke();
        let mut merged_rect: Option<PixelRect> = None;
        for &(col, row) in points {
            if let Some(rect) = canvas.apply_dab(col, row, cw, ch, &self.colormap_brush) {
                merged_rect = Some(match merged_rect {
                    Some(prev) => merge_pixel_rects(prev, rect),
                    None => rect,
                });
            }
        }
        if let Some(rect) = merged_rect {
            actions.push(MeshUiAction::UploadColormapRegion(rect));
        }
        let patches = canvas.finish_stroke();
        let count = patches.len();
        if !patches.is_empty() {
            let label = format!("Colormap {}", self.colormap_brush.mode.label());
            self.undo.push(MeshEditCommand::ColormapTiles {
                label: label.clone(),
                tiles: patches,
            });
            actions.push(MeshUiAction::CommitColormapTiles {
                status: format!("{label} ({count} tile(s))"),
            });
        }
        count
    }

    pub fn reload_script_from_mesh(&mut self) {
        self.script_text = decompile_map_actions(&self.editable.map_actions);
        self.script_dirty = false;
        self.script_error = None;
        self.script_action_count = self.editable.map_actions.actions.len();
    }

    pub fn validate_script(&mut self) {
        match compile_map_actions(&self.script_text) {
            Ok(compiled) => {
                self.script_error = None;
                self.script_action_count = compiled.actions.len();
            }
            Err(err) => {
                self.script_error = Some(err);
            }
        }
    }

    pub fn apply_script_to_mesh(&mut self) -> std::result::Result<MeshSyncScope, String> {
        let compiled = compile_map_actions(&self.script_text).map_err(|e| {
            self.script_error = Some(e.clone());
            e.to_string()
        })?;
        self.script_error = None;
        self.script_action_count = compiled.actions.len();
        let before = self.editable.map_actions.clone();
        self.editable.map_actions = compiled.clone();
        self.map_actions_ui.bump_revision();
        self.undo.push(MeshEditCommand::MapActions {
            label: "Edit Map Actions".to_owned(),
            before,
            after: compiled,
        });
        self.script_dirty = false;
        Ok(MeshSyncScope::MAP_ACTIONS)
    }

    pub fn set_tool(&mut self, tool: MeshEditTool) {
        self.tool = tool;
        self.active_drag = ActiveViewportDrag::None;
        if tool == MeshEditTool::BandMarkers {
            self.show_palette_sidebar = true;
        }
    }

    pub fn cycle_tool(&mut self) {
        let next = self.tool.cycle_next();
        self.set_tool(next);
    }

    pub fn current_marquee(&self) -> Option<(Pos2, Pos2, Color32)> {
        match &self.active_drag {
            ActiveViewportDrag::BandGridMarquee {
                start,
                current,
                remove,
                ..
            }
            | ActiveViewportDrag::MarkerMarquee {
                start,
                current,
                remove,
                ..
            } => {
                let color = if *remove {
                    Color32::from_rgb(245, 92, 92)
                } else {
                    Color32::from_rgb(250, 224, 72)
                };
                Some((*start, *current, color))
            }
            _ => None,
        }
    }

    pub fn current_brush_cursor(&self) -> Option<BrushCursorOverlay> {
        if !self.tool.uses_brush_cursor() {
            return None;
        }
        let hit = self.hover_hit?;
        if self.tool == MeshEditTool::ColormapPaint {
            let cw = f32::from(self.editable.mesh.cell_width).max(1.0);
            let canvas_w = self.colormap_canvas.as_ref().map_or_else(
                || (usize::from(self.editable.mesh.submesh_w) * 256).max(1) as f32,
                |c| c.width().max(1) as f32,
            );
            let px_per_cell = (canvas_w / cw).max(1.0);
            let radius = (self.colormap_brush.radius_px / px_per_cell).max(0.15);
            let shape = match self.colormap_brush.shape {
                ColormapBrushShape::Round => BrushShape::Round,
                ColormapBrushShape::Square => BrushShape::Square,
            };
            let color = match self.colormap_brush.mode {
                ColormapBrushMode::Eyedropper => [0.25, 0.92, 1.0, 0.98],
                ColormapBrushMode::Smudge => [1.0, 0.78, 0.25, 0.98],
                ColormapBrushMode::Paint | ColormapBrushMode::Tint => [
                    f32::from(self.colormap_brush.color[0]) / 255.0,
                    f32::from(self.colormap_brush.color[1]) / 255.0,
                    f32::from(self.colormap_brush.color[2]) / 255.0,
                    0.98,
                ],
            };
            return Some(BrushCursorOverlay {
                center_col: hit.col,
                center_row: hit.row,
                radius,
                softness: self.colormap_brush.softness,
                shape,
                grid_kind: crate::overlays::GridOverlayKind::Render,
                default_media_height: self.brush.target_media_height,
                color,
            });
        }
        let (grid_kind, color) = match self.tool {
            MeshEditTool::PullGrid => (
                self.brush.click_target.to_grid_overlay_kind(),
                [0.24, 0.94, 0.45, 0.95],
            ),
            MeshEditTool::SmoothGrid => (
                self.brush.click_target.to_grid_overlay_kind(),
                [0.32, 0.80, 1.0, 0.95],
            ),
            MeshEditTool::TerrainType => {
                let rgb = TERRAIN_TYPES[usize::from(self.brush.target_terrain_type) & 0xf].color;
                (
                    self.brush.click_target.to_grid_overlay_kind(),
                    [rgb[0], rgb[1], rgb[2], 0.98],
                )
            }
            MeshEditTool::WaterMedia => (
                crate::overlays::GridOverlayKind::Media,
                if self.water_erase_mode {
                    [1.0, 0.36, 0.32, 0.95]
                } else {
                    [0.22, 0.72, 1.0, 0.95]
                },
            ),
            _ => return None,
        };
        let softness = match self.tool {
            MeshEditTool::PullGrid | MeshEditTool::SmoothGrid => self.brush.softness,
            _ => 0.0,
        };
        Some(BrushCursorOverlay {
            center_col: hit.col,
            center_row: hit.row,
            radius: self.brush.radius,
            softness,
            shape: self.brush.shape,
            grid_kind,
            default_media_height: self.brush.target_media_height,
            color,
        })
    }

    pub fn hover_status_text(&self) -> Option<String> {
        let hit = self.hover_hit?;
        let cell = self.editable.mesh.cell_at(hit.cell_c, hit.cell_r)?;
        let (hi_t, lo_t) = cell.terrain_types();
        let t = if hit.tri_is_low_nibble { lo_t } else { hi_t };
        let tname = TERRAIN_TYPES[usize::from(t) & 0xf].name;
        Some(format!(
            "Cell ({}, {})  phys={:.2}  ren={:.2}  med={:.2}  [{tname}]",
            hit.cell_c,
            hit.cell_r,
            f32::from(cell.physical_height) / 512.0,
            mandrake_m3_render::m3_cell_render_height(cell) as f32 / 512.0,
            f32::from(cell.media_height) / 512.0,
        ))
    }

    pub fn run_undo(&mut self, actions: &mut Vec<MeshUiAction>) {
        if let Some((label, scope, rects)) = self
            .undo
            .undo_with_colormap(&mut self.editable, self.colormap_canvas.as_mut())
        {
            self.clamp_selections();
            if scope.map_actions {
                self.map_actions_ui.bump_revision();
                self.reload_script_from_mesh();
            }
            if scope.colormap {
                actions.push(MeshUiAction::SyncColormapFromUndo {
                    rects,
                    status: format!("Undo: {label}"),
                });
            } else {
                actions.push(MeshUiAction::PersistAndSync {
                    scope,
                    status: format!("Undo: {label}"),
                });
            }
        }
    }

    pub fn run_redo(&mut self, actions: &mut Vec<MeshUiAction>) {
        if let Some((label, scope, rects)) = self
            .undo
            .redo_with_colormap(&mut self.editable, self.colormap_canvas.as_mut())
        {
            self.clamp_selections();
            if scope.map_actions {
                self.map_actions_ui.bump_revision();
                self.reload_script_from_mesh();
            }
            if scope.colormap {
                actions.push(MeshUiAction::SyncColormapFromUndo {
                    rects,
                    status: format!("Redo: {label}"),
                });
            } else {
                actions.push(MeshUiAction::PersistAndSync {
                    scope,
                    status: format!("Redo: {label}"),
                });
            }
        }
    }

    pub fn run_f1_render_eq_physical(&mut self, actions: &mut Vec<MeshUiAction>) {
        let cmd = cmd_set_render_to_physical(&mut self.editable, &self.selected_cells);
        if !cmd.is_noop() {
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope::TERRAIN,
                status: "F1: Set Render Height = Physical Height".to_owned(),
            });
        }
    }

    pub fn run_f2_physical_eq_render(&mut self, actions: &mut Vec<MeshUiAction>) {
        let cmd = cmd_set_physical_to_render(
            &mut self.editable,
            &self.selected_cells,
            self.brush.modify.markers_with_mesh,
        );
        if !cmd.is_noop() {
            let sync_markers = matches!(
                &cmd,
                MeshEditCommand::Cells { marker_heights, .. } if !marker_heights.is_empty()
            );
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope {
                    terrain: true,
                    water: false,
                    markers: sync_markers,
                    map_actions: false,
                    colormap: false,
                    lightmap: false,
                },
                status: "F2: Set Physical Height = Render Height".to_owned(),
            });
        }
    }

    pub fn run_f3_auto_media_terrain(&mut self, actions: &mut Vec<MeshUiAction>) {
        let cmd = cmd_auto_set_media_terrain_type(&mut self.editable, &self.selected_cells);
        if !cmd.is_noop() {
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope::TERRAIN,
                status: "F3: Auto-set Terrain Type for Media depth".to_owned(),
            });
        } else {
            actions.push(MeshUiAction::StatusMessage(
                "F3: No submerged media cells required terrain-type updates".to_owned(),
            ));
        }
    }

    pub fn run_f5_raise_edges(&mut self, actions: &mut Vec<MeshUiAction>) {
        let cmd = cmd_raise_mesh_edges(&mut self.editable, self.brush.modify.markers_with_mesh);
        if !cmd.is_noop() {
            let sync_markers = matches!(
                &cmd,
                MeshEditCommand::Cells { marker_heights, .. } if !marker_heights.is_empty()
            );
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope {
                    terrain: true,
                    water: false,
                    markers: sync_markers,
                    map_actions: false,
                    colormap: false,
                    lightmap: false,
                },
                status: "F5: Raised mesh edges".to_owned(),
            });
        }
    }

    pub fn run_clear_pitch_roll(&mut self, actions: &mut Vec<MeshUiAction>) {
        let cmd = cmd_clear_pitch_and_roll(&mut self.editable, &self.selected_markers);
        if !cmd.is_noop() {
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope::MARKERS,
                status: "Cleared pitch and roll".to_owned(),
            });
        }
    }

    pub fn run_delete_selected_markers(&mut self, actions: &mut Vec<MeshUiAction>) {
        if self.selected_markers.is_empty() {
            return;
        }
        let count = self.selected_markers.len();
        let cmd = cmd_delete_markers(&mut self.editable, &self.selected_markers);
        self.selected_markers.clear();
        if !cmd.is_noop() {
            self.undo.push(cmd);
            actions.push(MeshUiAction::PersistAndSync {
                scope: MeshSyncScope::MARKERS,
                status: format!("Deleted {count} marker(s)"),
            });
        }
    }

    fn clamp_selections(&mut self) {
        let max_c = self.editable.mesh.cells.len();
        self.selected_cells.retain(|&i| i < max_c);
        let max_m = self.editable.mesh.markers.len();
        self.selected_markers.retain(|&i| i < max_m);
        if let Some(p) = self.selected_palette
            && p >= self.editable.mesh.palettes.len()
        {
            self.selected_palette = self.editable.mesh.palettes.len().checked_sub(1);
        }
        self.ensure_selected_action_valid();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle_viewport_input(
        &mut self,
        rect: Rect,
        response: &egui::Response,
        ctx: &egui::Context,
        camera: &EditorCamera,
        markers: &[MarkerOverlayInput],
        is_read_only: bool,
        colormap_access: ColormapAccess,
        actions: &mut Vec<MeshUiAction>,
    ) {
        let viewport_px = [rect.width().max(1.0), rect.height().max(1.0)];
        let effective_click_target = match self.tool {
            MeshEditTool::WaterMedia => ClickTarget::Media,
            MeshEditTool::ColormapPaint => ClickTarget::Render,
            MeshEditTool::TerrainType | MeshEditTool::BandMarkers => {
                if self.brush.click_target == ClickTarget::None {
                    ClickTarget::Render
                } else {
                    self.brush.click_target
                }
            }
            _ => self.brush.click_target,
        };

        let pointer_pos = response
            .hover_pos()
            .or_else(|| ctx.input(|i| i.pointer.interact_pos()));

        if let Some(pos) = pointer_pos
            && rect.contains(pos)
        {
            let local = [pos.x - rect.min.x, pos.y - rect.min.y];
            self.hover_hit = pick_mesh_grid(
                &self.editable.mesh,
                camera,
                local,
                viewport_px,
                effective_click_target,
                self.brush.target_media_height,
            );
        } else if matches!(self.active_drag, ActiveViewportDrag::None) {
            self.hover_hit = None;
        }

        let modifiers = ctx.input(|i| i.modifiers);
        let primary_down = ctx.input(|i| i.pointer.button_down(PointerButton::Primary));
        let primary_pressed =
            response.hovered() && ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary));
        let primary_released = ctx.input(|i| i.pointer.button_released(PointerButton::Primary));

        if response.double_clicked_by(PointerButton::Primary)
            && self.tool == MeshEditTool::BandMarkers
            && let Some(pos) = pointer_pos
            && rect.contains(pos)
        {
            let local = [pos.x - rect.min.x, pos.y - rect.min.y];
            if let Some(m_idx) = pick_marker(markers, camera, local, viewport_px) {
                self.selected_markers.clear();
                self.selected_markers.insert(m_idx);
                if is_read_only {
                    actions.push(MeshUiAction::ReadOnlyBlocked);
                } else {
                    actions.push(MeshUiAction::OpenEditMarkerDialog);
                }
                return;
            }
        }

        if primary_pressed
            && let Some(pos) = pointer_pos
            && rect.contains(pos)
        {
            let local = [pos.x - rect.min.x, pos.y - rect.min.y];

            if !modifiers.alt && self.map_actions_ui.pending_point_pick.is_some() {
                if is_read_only {
                    self.map_actions_ui.pending_point_pick = None;
                    actions.push(MeshUiAction::ReadOnlyBlocked);
                    return;
                }
                let hit = pick_mesh_grid(
                    &self.editable.mesh,
                    camera,
                    local,
                    viewport_px,
                    ClickTarget::Physics,
                    self.brush.target_media_height,
                )
                .or(self.hover_hit);
                if let Some(hit) = hit {
                    self.apply_picked_map_point(
                        hit.col,
                        hit.row,
                        hit.world_pos[1],
                        modifiers.shift,
                        actions,
                    );
                } else {
                    actions.push(MeshUiAction::StatusMessage(
                        "Click on the mesh terrain to pick a map coordinate".to_owned(),
                    ));
                }
                return;
            }

            if self.tool == MeshEditTool::BandMarkers
                && modifiers.alt
                && let Some(m_idx) = pick_marker(markers, camera, local, viewport_px)
            {
                let group = select_markers_for_team_group(&self.editable, m_idx);
                if modifiers.shift {
                    self.selected_markers.extend(group);
                } else {
                    self.selected_markers = group;
                }
                actions.push(MeshUiAction::StatusMessage(format!(
                    "Selected {} marker(s) in team/palette group",
                    self.selected_markers.len()
                )));
                return;
            }
            if modifiers.alt {
                return;
            }

            if is_read_only {
                match self.tool {
                    MeshEditTool::BandMarkers => {
                        if let Some(m_idx) = pick_marker(markers, camera, local, viewport_px) {
                            if modifiers.shift {
                                if !self.selected_markers.remove(&m_idx) {
                                    self.selected_markers.insert(m_idx);
                                }
                            } else {
                                self.selected_markers.clear();
                                self.selected_markers.insert(m_idx);
                            }
                            actions.push(MeshUiAction::ReadOnlyBlocked);
                            return;
                        }
                    }
                    MeshEditTool::ColormapPaint
                        if self.colormap_brush.mode == ColormapBrushMode::Eyedropper =>
                    {
                        self.try_sample_colormap_at_hover(actions);
                        return;
                    }
                    _ => {
                        actions.push(MeshUiAction::ReadOnlyBlocked);
                        return;
                    }
                }
                actions.push(MeshUiAction::ReadOnlyBlocked);
                return;
            }

            match self.tool {
                MeshEditTool::PullGrid => {
                    if let Some(hit) = self.hover_hit
                        && let Some(session) =
                            PullGridSession::begin(&self.editable, hit.col, hit.row, self.brush)
                    {
                        let start_y =
                            ray_vertical_axis_y(camera, local, viewport_px, hit.world_pos)
                                .unwrap_or(hit.world_pos[1]);
                        self.active_drag = ActiveViewportDrag::PullGrid {
                            session,
                            anchor_world: hit.world_pos,
                            start_y,
                            start_screen_y: local[1],
                            last_delta: 0.0,
                        };
                    }
                }
                MeshEditTool::SmoothGrid => {
                    if let Some(hit) = self.hover_hit
                        && let Some(session) =
                            SmoothGridSession::begin(&self.editable, hit.col, hit.row, self.brush)
                    {
                        let start_y =
                            ray_vertical_axis_y(camera, local, viewport_px, hit.world_pos)
                                .unwrap_or(hit.world_pos[1]);
                        self.active_drag = ActiveViewportDrag::SmoothGrid {
                            session,
                            anchor_world: hit.world_pos,
                            start_y,
                            start_screen_y: local[1],
                            last_delta: 0.0,
                        };
                    }
                }
                MeshEditTool::BandGrid => {
                    let cw = usize::from(self.editable.mesh.cell_width);
                    let hit_selected = self
                        .hover_hit
                        .is_some_and(|h| self.selected_cells.contains(&(h.cell_r * cw + h.cell_c)));
                    if hit_selected && !modifiers.shift && !modifiers.command {
                        if let Some(hit) = self.hover_hit
                            && let Some(session) = BandGridSession::begin(
                                &self.editable,
                                &self.selected_cells,
                                self.brush,
                            )
                        {
                            let start_y =
                                ray_vertical_axis_y(camera, local, viewport_px, hit.world_pos)
                                    .unwrap_or(hit.world_pos[1]);
                            self.active_drag = ActiveViewportDrag::BandGridElevate {
                                session,
                                anchor_world: hit.world_pos,
                                start_y,
                                start_screen_y: local[1],
                                last_delta: 0.0,
                            };
                        }
                    } else {
                        let base_selection = if modifiers.shift || modifiers.command {
                            self.selected_cells.clone()
                        } else {
                            self.selected_cells.clear();
                            HashSet::new()
                        };
                        self.active_drag = ActiveViewportDrag::BandGridMarquee {
                            start: pos,
                            current: pos,
                            base_selection,
                            remove: modifiers.command,
                        };
                    }
                }
                MeshEditTool::TerrainType => {
                    let mut stroke = CellPaintStroke::new("Paint Terrain Type", false);
                    if let Some(hit) = self.hover_hit
                        && stroke.paint_terrain_type(
                            &mut self.editable,
                            hit.col,
                            hit.row,
                            (hit.cell_c, hit.cell_r),
                            hit.tri_is_low_nibble,
                            self.brush.shape,
                            self.brush.radius,
                            self.brush.target_terrain_type,
                        )
                    {
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::TERRAIN));
                    }
                    self.active_drag = ActiveViewportDrag::TerrainPaint { stroke };
                }
                MeshEditTool::WaterMedia => {
                    let enable = !self.water_erase_mode && !modifiers.shift;
                    let mut stroke = CellPaintStroke::new(
                        if enable { "Paint Media" } else { "Clear Media" },
                        true,
                    );
                    if let Some(hit) = self.hover_hit
                        && stroke.paint_water(
                            &mut self.editable,
                            hit.col,
                            hit.row,
                            self.brush.shape,
                            self.brush.radius,
                            self.brush.target_media_height,
                            enable,
                        )
                    {
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::TERRAIN_AND_WATER));
                    }
                    self.active_drag = ActiveViewportDrag::WaterPaint { stroke, enable };
                }
                MeshEditTool::BandMarkers => {
                    let want_place = self.marker_place_mode || modifiers.command;
                    if want_place {
                        if let Some(pal_idx) = self.selected_palette {
                            if let Some(hit) = pick_mesh_grid(
                                &self.editable.mesh,
                                camera,
                                local,
                                viewport_px,
                                ClickTarget::Physics,
                                self.brush.target_media_height,
                            ) && let Some((new_idx, cmd)) =
                                cmd_place_marker(&mut self.editable, pal_idx, hit.col, hit.row)
                            {
                                self.selected_markers.clear();
                                self.selected_markers.insert(new_idx);
                                self.undo.push(cmd);
                                actions.push(MeshUiAction::PersistAndSync {
                                    scope: MeshSyncScope::MARKERS,
                                    status: format!("Placed marker #{new_idx}"),
                                });
                            }
                        } else {
                            actions.push(MeshUiAction::StatusMessage(
                                "Select or create a Marker Palette entry first".to_owned(),
                            ));
                        }
                        return;
                    }

                    if let Some(m_idx) = pick_marker(markers, camera, local, viewport_px) {
                        if modifiers.shift {
                            if !self.selected_markers.remove(&m_idx) {
                                self.selected_markers.insert(m_idx);
                            }
                        } else if !self.selected_markers.contains(&m_idx) {
                            self.selected_markers.clear();
                            self.selected_markers.insert(m_idx);
                        }
                        if let Some(session) =
                            MarkerDragSession::begin(&self.editable, &self.selected_markers)
                            && let Some(m_overlay) = markers.get(m_idx)
                        {
                            if modifiers.shift {
                                let start_y = ray_vertical_axis_y(
                                    camera,
                                    local,
                                    viewport_px,
                                    m_overlay.world_pos,
                                )
                                .unwrap_or(m_overlay.world_pos[1]);
                                self.active_drag = ActiveViewportDrag::MarkerElevateZ {
                                    session,
                                    anchor_world: m_overlay.world_pos,
                                    start_y,
                                    start_screen_y: local[1],
                                    last_delta: 0.0,
                                };
                            } else {
                                let plane_y = m_overlay.world_pos[1];
                                let half_w = f32::from(self.editable.mesh.cell_width) * 0.5;
                                let half_d = f32::from(self.editable.mesh.cell_height) * 0.5;
                                let start_pt =
                                    ray_horizontal_plane_xz(camera, local, viewport_px, plane_y)
                                        .unwrap_or(m_overlay.world_pos);
                                self.active_drag = ActiveViewportDrag::MarkerMoveXZ {
                                    session,
                                    plane_y,
                                    start_col: half_w - start_pt[0],
                                    start_row: start_pt[2] + half_d,
                                    last_offset: [0.0, 0.0],
                                };
                            }
                        }
                    } else {
                        let base_selection = if modifiers.shift {
                            self.selected_markers.clone()
                        } else {
                            self.selected_markers.clear();
                            HashSet::new()
                        };
                        self.active_drag = ActiveViewportDrag::MarkerMarquee {
                            start: pos,
                            current: pos,
                            base_selection,
                            remove: false,
                        };
                    }
                }
                MeshEditTool::ColormapPaint => {
                    if self.colormap_brush.mode == ColormapBrushMode::Eyedropper {
                        self.try_sample_colormap_at_hover(actions);
                        return;
                    }
                    if !matches!(colormap_access, ColormapAccess::Editable(_)) {
                        actions.push(MeshUiAction::ReadOnlyBlocked);
                        return;
                    }
                    let cw = self.editable.mesh.cell_width;
                    let ch = self.editable.mesh.cell_height;
                    if let (Some(hit), Some(canvas)) =
                        (self.hover_hit, self.colormap_canvas.as_mut())
                    {
                        canvas.begin_stroke();
                        if let Some(rect) =
                            canvas.apply_dab(hit.col, hit.row, cw, ch, &self.colormap_brush)
                        {
                            actions.push(MeshUiAction::UploadColormapRegion(rect));
                        }
                        self.active_drag = ActiveViewportDrag::ColormapPaint {
                            last_cell: Some((hit.col, hit.row)),
                        };
                    }
                }
            }
            return;
        }

        if primary_down
            && !matches!(self.active_drag, ActiveViewportDrag::None)
            && let Some(pos) = pointer_pos
        {
            let local = [pos.x - rect.min.x, pos.y - rect.min.y];
            match &mut self.active_drag {
                ActiveViewportDrag::PullGrid {
                    session,
                    anchor_world,
                    start_y,
                    start_screen_y,
                    last_delta,
                } => {
                    let delta = ray_vertical_axis_y(camera, local, viewport_px, *anchor_world)
                        .map(|y| y - *start_y)
                        .unwrap_or((*start_screen_y - local[1]) * 0.04)
                        .clamp(-40.0, 40.0);
                    if (delta - *last_delta).abs() > 1e-5 {
                        *last_delta = delta;
                        session.apply_delta(&mut self.editable, delta);
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        }));
                    }
                }
                ActiveViewportDrag::SmoothGrid {
                    session,
                    anchor_world,
                    start_y,
                    start_screen_y,
                    last_delta,
                } => {
                    let delta = ray_vertical_axis_y(camera, local, viewport_px, *anchor_world)
                        .map(|y| y - *start_y)
                        .unwrap_or((*start_screen_y - local[1]) * 0.04)
                        .clamp(-40.0, 40.0);
                    if (delta - *last_delta).abs() > 1e-5 {
                        *last_delta = delta;
                        session.apply_delta(&mut self.editable, delta);
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        }));
                    }
                }
                ActiveViewportDrag::BandGridMarquee {
                    start,
                    current,
                    base_selection,
                    remove,
                } => {
                    *current = pos;
                    let a = [start.x - rect.min.x, start.y - rect.min.y];
                    let b = [current.x - rect.min.x, current.y - rect.min.y];
                    let inside = cells_in_screen_rect(
                        &self.editable.mesh,
                        camera,
                        a,
                        b,
                        viewport_px,
                        effective_click_target,
                        self.brush.target_media_height,
                    );
                    let mut next = base_selection.clone();
                    if *remove {
                        for idx in inside {
                            next.remove(&idx);
                        }
                    } else {
                        next.extend(inside);
                    }
                    self.selected_cells = next;
                }
                ActiveViewportDrag::BandGridElevate {
                    session,
                    anchor_world,
                    start_y,
                    start_screen_y,
                    last_delta,
                } => {
                    let delta = ray_vertical_axis_y(camera, local, viewport_px, *anchor_world)
                        .map(|y| y - *start_y)
                        .unwrap_or((*start_screen_y - local[1]) * 0.04)
                        .clamp(-40.0, 40.0);
                    if (delta - *last_delta).abs() > 1e-5 {
                        *last_delta = delta;
                        session.apply_delta(&mut self.editable, delta);
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        }));
                    }
                }
                ActiveViewportDrag::TerrainPaint { stroke } => {
                    if let Some(hit) = self.hover_hit
                        && stroke.paint_terrain_type(
                            &mut self.editable,
                            hit.col,
                            hit.row,
                            (hit.cell_c, hit.cell_r),
                            hit.tri_is_low_nibble,
                            self.brush.shape,
                            self.brush.radius,
                            self.brush.target_terrain_type,
                        )
                    {
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::TERRAIN));
                    }
                }
                ActiveViewportDrag::WaterPaint { stroke, enable } => {
                    if let Some(hit) = self.hover_hit
                        && stroke.paint_water(
                            &mut self.editable,
                            hit.col,
                            hit.row,
                            self.brush.shape,
                            self.brush.radius,
                            self.brush.target_media_height,
                            *enable,
                        )
                    {
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::TERRAIN_AND_WATER));
                    }
                }
                ActiveViewportDrag::MarkerMarquee {
                    start,
                    current,
                    base_selection,
                    remove,
                } => {
                    *current = pos;
                    let a = [start.x - rect.min.x, start.y - rect.min.y];
                    let b = [current.x - rect.min.x, current.y - rect.min.y];
                    let inside = markers_in_screen_rect(markers, camera, a, b, viewport_px);
                    let mut next = base_selection.clone();
                    if *remove {
                        for idx in inside {
                            next.remove(&idx);
                        }
                    } else {
                        next.extend(inside);
                    }
                    self.selected_markers = next;
                }
                ActiveViewportDrag::MarkerMoveXZ {
                    session,
                    plane_y,
                    start_col,
                    start_row,
                    last_offset,
                } => {
                    if let Some(pt) = ray_horizontal_plane_xz(camera, local, viewport_px, *plane_y)
                    {
                        let half_w = f32::from(self.editable.mesh.cell_width) * 0.5;
                        let half_d = f32::from(self.editable.mesh.cell_height) * 0.5;
                        let dc = (half_w - pt[0]) - *start_col;
                        let dr = (pt[2] + half_d) - *start_row;
                        if (dc - last_offset[0]).abs() > 1e-5 || (dr - last_offset[1]).abs() > 1e-5
                        {
                            *last_offset = [dc, dr];
                            session.apply_translate_xz(&mut self.editable, dc, dr);
                            actions.push(MeshUiAction::LiveSync(MeshSyncScope::MARKERS));
                        }
                    }
                }
                ActiveViewportDrag::MarkerElevateZ {
                    session,
                    anchor_world,
                    start_y,
                    start_screen_y,
                    last_delta,
                } => {
                    let delta = ray_vertical_axis_y(camera, local, viewport_px, *anchor_world)
                        .map(|y| y - *start_y)
                        .unwrap_or((*start_screen_y - local[1]) * 0.04)
                        .clamp(-40.0, 40.0);
                    if (delta - *last_delta).abs() > 1e-5 {
                        *last_delta = delta;
                        session.apply_elevate_z(&mut self.editable, delta);
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::MARKERS));
                    }
                }
                ActiveViewportDrag::MarkerRotateYaw {
                    session,
                    start_screen_x,
                    last_delta_deg,
                } => {
                    let delta_deg = (local[0] - *start_screen_x) * 0.75;
                    if (delta_deg - *last_delta_deg).abs() > 1e-5 {
                        *last_delta_deg = delta_deg;
                        session.apply_rotate_yaw(&mut self.editable, delta_deg);
                        actions.push(MeshUiAction::LiveSync(MeshSyncScope::MARKERS));
                    }
                }
                ActiveViewportDrag::ColormapPaint { last_cell } => {
                    let cw = self.editable.mesh.cell_width;
                    let ch = self.editable.mesh.cell_height;
                    if let (Some(hit), Some(canvas)) =
                        (self.hover_hit, self.colormap_canvas.as_mut())
                    {
                        let (prev_col, prev_row) = last_cell.unwrap_or((hit.col, hit.row));
                        let dist = (hit.col - prev_col).hypot(hit.row - prev_row);
                        if last_cell.is_none() || dist >= 0.05 {
                            let px_per_cell =
                                (canvas.width() as f32 / f32::from(cw.max(1))).max(1.0);
                            let radius_cells =
                                (self.colormap_brush.radius_px / px_per_cell).max(0.15);
                            let step = (radius_cells * 0.35).max(0.15);
                            let steps = if dist < 1e-4 {
                                1usize
                            } else {
                                (dist / step).ceil().clamp(1.0, 32.0) as usize
                            };
                            let mut merged_rect: Option<PixelRect> = None;
                            for s in 1..=steps {
                                let t = s as f32 / steps as f32;
                                let c = prev_col + (hit.col - prev_col) * t;
                                let r = prev_row + (hit.row - prev_row) * t;
                                if let Some(rect) =
                                    canvas.apply_dab(c, r, cw, ch, &self.colormap_brush)
                                {
                                    merged_rect = Some(match merged_rect {
                                        Some(prev) => merge_pixel_rects(prev, rect),
                                        None => rect,
                                    });
                                }
                            }
                            *last_cell = Some((hit.col, hit.row));
                            if let Some(rect) = merged_rect {
                                actions.push(MeshUiAction::UploadColormapRegion(rect));
                            }
                        }
                    }
                }
                ActiveViewportDrag::None => {}
            }
        }

        if primary_released && !matches!(self.active_drag, ActiveViewportDrag::None) {
            let drag = std::mem::replace(&mut self.active_drag, ActiveViewportDrag::None);
            match drag {
                ActiveViewportDrag::PullGrid { session, .. } => {
                    let cmd = session.finish(&self.editable);
                    if !cmd.is_noop() {
                        let scope = MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        };
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope,
                            status: "Applied Pull Grid".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::SmoothGrid { session, .. } => {
                    let cmd = session.finish(&self.editable);
                    if !cmd.is_noop() {
                        let scope = MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        };
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope,
                            status: "Applied Smooth / Unsmooth".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::BandGridElevate { session, .. } => {
                    let cmd = session.finish(&self.editable);
                    if !cmd.is_noop() {
                        let scope = MeshSyncScope {
                            terrain: true,
                            water: self.brush.modify.media,
                            markers: self.brush.modify.physics,
                            map_actions: false,
                            colormap: false,
                            lightmap: false,
                        };
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope,
                            status: "Elevated selected cells".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::TerrainPaint { stroke } => {
                    let cmd = stroke.finish(&self.editable);
                    if !cmd.is_noop() {
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope: MeshSyncScope::TERRAIN,
                            status: "Painted Terrain Type".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::WaterPaint { stroke, enable } => {
                    let cmd = stroke.finish(&self.editable);
                    if !cmd.is_noop() {
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope: MeshSyncScope::TERRAIN_AND_WATER,
                            status: if enable {
                                "Painted Water / Media".to_owned()
                            } else {
                                "Cleared Water / Media".to_owned()
                            },
                        });
                    }
                }
                ActiveViewportDrag::MarkerMoveXZ { session, .. } => {
                    let cmd = session.finish(&self.editable, "Move Markers");
                    if !cmd.is_noop() {
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope: MeshSyncScope::MARKERS,
                            status: "Moved selected marker(s)".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::MarkerElevateZ { session, .. } => {
                    let cmd = session.finish(&self.editable, "Elevate Markers");
                    if !cmd.is_noop() {
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope: MeshSyncScope::MARKERS,
                            status: "Elevated selected marker(s)".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::MarkerRotateYaw { session, .. } => {
                    let cmd = session.finish(&self.editable, "Rotate Markers");
                    if !cmd.is_noop() {
                        self.undo.push(cmd);
                        actions.push(MeshUiAction::PersistAndSync {
                            scope: MeshSyncScope::MARKERS,
                            status: "Rotated selected marker(s)".to_owned(),
                        });
                    }
                }
                ActiveViewportDrag::BandGridMarquee { .. } => {
                    actions.push(MeshUiAction::StatusMessage(format!(
                        "Selected {} cell(s)",
                        self.selected_cells.len()
                    )));
                }
                ActiveViewportDrag::MarkerMarquee { .. } => {
                    actions.push(MeshUiAction::StatusMessage(format!(
                        "Selected {} marker(s)",
                        self.selected_markers.len()
                    )));
                }
                ActiveViewportDrag::ColormapPaint { .. } => {
                    if let Some(canvas) = self.colormap_canvas.as_mut() {
                        let patches = canvas.finish_stroke();
                        if !patches.is_empty() {
                            let tile_count = patches.len();
                            let label = format!("Colormap {}", self.colormap_brush.mode.label());
                            self.undo.push(MeshEditCommand::ColormapTiles {
                                label: label.clone(),
                                tiles: patches,
                            });
                            actions.push(MeshUiAction::CommitColormapTiles {
                                status: format!("{label} ({tile_count} tile(s))"),
                            });
                        }
                    }
                }
                ActiveViewportDrag::None => {}
            }
        }
    }

    fn try_sample_colormap_at_hover(&mut self, actions: &mut Vec<MeshUiAction>) {
        if let (Some(hit), Some(canvas)) = (self.hover_hit, self.colormap_canvas.as_ref())
            && let Some(rgb) = canvas.sample_color(
                hit.col,
                hit.row,
                self.editable.mesh.cell_width,
                self.editable.mesh.cell_height,
            )
        {
            self.colormap_brush.color = rgb;
            actions.push(MeshUiAction::StatusMessage(format!(
                "Sampled colormap RGB({}, {}, {})",
                rgb[0], rgb[1], rgb[2]
            )));
        }
    }

    pub fn render_tools_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        is_read_only: bool,
        colormap_access: ColormapAccess,
        actions: &mut Vec<MeshUiAction>,
    ) {
        let palette = BallisticPalette::for_ui(ui);
        egui::ScrollArea::vertical()
            .id_salt("mesh_tools_sidebar_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if is_read_only {
                    egui::Frame::new()
                        .fill(palette.readonly_banner_bg)
                        .stroke(Stroke::new(1.0, palette.readonly_banner_border))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Read-Only Archive Mesh")
                                    .small()
                                    .strong()
                                    .color(palette.readonly_banner_text),
                            );
                            if ui
                                .button(RichText::new("Copy Mesh to Active Plugin to Edit").small())
                                .clicked()
                            {
                                actions.push(MeshUiAction::CopyMeshToPlugin);
                            }
                        });
                    ui.add_space(4.0);
                }

                ui.horizontal(|ui| {
                    let undo_text = self
                        .undo
                        .undo_label()
                        .map_or_else(|| "Undo".to_owned(), |l| format!("Undo ({l})"));
                    let redo_text = self
                        .undo
                        .redo_label()
                        .map_or_else(|| "Redo".to_owned(), |l| format!("Redo ({l})"));
                    if ui
                        .add_enabled(
                            !is_read_only && self.undo.can_undo(),
                            egui::Button::new("Undo").small(),
                        )
                        .on_hover_text(undo_text)
                        .clicked()
                    {
                        actions.push(MeshUiAction::Undo);
                    }
                    if ui
                        .add_enabled(
                            !is_read_only && self.undo.can_redo(),
                            egui::Button::new("Redo").small(),
                        )
                        .on_hover_text(redo_text)
                        .clicked()
                    {
                        actions.push(MeshUiAction::Redo);
                    }
                });
                ui.separator();

                ui.label(RichText::new("Tools (T cycles)").small().strong());
                for tool in MeshEditTool::ALL {
                    let selected = self.tool == tool;
                    if ui.selectable_label(selected, tool.label()).clicked() {
                        self.set_tool(tool);
                    }
                }
                ui.separator();

                match self.tool {
                    MeshEditTool::PullGrid | MeshEditTool::SmoothGrid => {
                        self.render_brush_controls(ui, true);
                        self.render_plateau_clamps(ui);
                    }
                    MeshEditTool::BandGrid => {
                        ui.label(
                            RichText::new(format!(
                                "Selected cells: {}",
                                self.selected_cells.len()
                            ))
                            .small(),
                        );
                        ui.horizontal(|ui| {
                            if ui.small_button("Clear Sel").clicked() {
                                self.selected_cells.clear();
                            }
                            if ui.small_button("Select All").clicked() {
                                self.selected_cells = (0..self.editable.mesh.cells.len()).collect();
                            }
                        });
                        ui.label(
                            RichText::new("Drag box to select; drag selected cell vertically to raise/lower.")
                                .small()
                                .color(palette.muted_text),
                        );
                        self.render_plateau_clamps(ui);
                    }
                    MeshEditTool::TerrainType => {
                        self.render_brush_controls(ui, false);
                        ui.add_space(4.0);
                        ui.label(RichText::new("Terrain Type").small().strong());
                        for info in TERRAIN_TYPES {
                            let c = Color32::from_rgb(
                                (info.color[0] * 255.0).round() as u8,
                                (info.color[1] * 255.0).round() as u8,
                                (info.color[2] * 255.0).round() as u8,
                            );
                            let selected = self.brush.target_terrain_type == info.index;
                            ui.horizontal(|ui| {
                                let (swatch, _) =
                                    ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                ui.painter().rect_filled(swatch, 2.0, c);
                                ui.painter().rect_stroke(
                                    swatch,
                                    2.0,
                                    Stroke::new(1.0, palette.panel_border),
                                    egui::StrokeKind::Inside,
                                );
                                if ui
                                    .selectable_label(
                                        selected,
                                        RichText::new(format!("{}: {}", info.index, info.name))
                                            .small(),
                                    )
                                    .clicked()
                                {
                                    self.brush.target_terrain_type = info.index;
                                }
                            });
                        }
                    }
                    MeshEditTool::WaterMedia => {
                        self.render_brush_controls(ui, false);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Media Height:").small());
                            let mut h_world = f32::from(self.brush.target_media_height) / 512.0;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut h_world)
                                        .speed(0.05)
                                        .range(-63.0..=63.0),
                                )
                                .changed()
                            {
                                self.brush.target_media_height = (h_world * 512.0)
                                    .round()
                                    .clamp(f32::from(i16::MIN), f32::from(i16::MAX))
                                    as i16;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.water_erase_mode, false, "Paint Media");
                            ui.selectable_value(&mut self.water_erase_mode, true, "Erase Media");
                        });
                    }
                    MeshEditTool::BandMarkers => {
                        ui.label(
                            RichText::new(format!(
                                "Selected markers: {}",
                                self.selected_markers.len()
                            ))
                            .small(),
                        );
                        ui.checkbox(&mut self.marker_place_mode, "Click-Place Mode");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.brush.axis_mode,
                                AxisMode::Local,
                                "Local Axis",
                            );
                            ui.selectable_value(
                                &mut self.brush.axis_mode,
                                AxisMode::World,
                                "World Axis",
                            );
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !is_read_only && !self.selected_markers.is_empty(),
                                    egui::Button::new("Edit Marker...").small(),
                                )
                                .clicked()
                            {
                                actions.push(MeshUiAction::OpenEditMarkerDialog);
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && !self.selected_markers.is_empty(),
                                    egui::Button::new("Delete").small(),
                                )
                                .clicked()
                            {
                                self.run_delete_selected_markers(actions);
                            }
                            if ui
                                .add_enabled(
                                    !self.selected_markers.is_empty(),
                                    egui::Button::new("Clear Sel").small(),
                                )
                                .clicked()
                            {
                                self.selected_markers.clear();
                            }
                        });
                        if !is_read_only && !self.selected_markers.is_empty() {
                            ui.horizontal(|ui| {
                                if ui.small_button("Yaw -15°").clicked() {
                                    self.rotate_selected_markers_step(-15.0, actions);
                                }
                                if ui.small_button("Yaw +15°").clicked() {
                                    self.rotate_selected_markers_step(15.0, actions);
                                }
                            });
                        }
                        ui.label(
                            RichText::new(
                                "Click/box select; Shift multi; Alt+click team; drag XZ, Shift+drag Z; Ctrl+click place.",
                            )
                            .small()
                            .color(palette.muted_text),
                        );
                    }
                    MeshEditTool::ColormapPaint => {
                        match colormap_access {
                            ColormapAccess::MissingTag => {
                                egui::Frame::new()
                                    .fill(palette.warn_banner_bg)
                                    .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::same(6))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(
                                                "No terrain colormap (terrain_txst) assigned in Mesh Header.",
                                            )
                                            .small()
                                            .color(palette.warn_banner_text),
                                        );
                                    });
                                ui.add_space(4.0);
                            }
                            ColormapAccess::ReadOnly(txst_key) => {
                                egui::Frame::new()
                                    .fill(palette.readonly_banner_bg)
                                    .stroke(Stroke::new(1.0, palette.readonly_banner_border))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::same(6))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Colormap {txst_key} is read-only"
                                            ))
                                            .small()
                                            .strong()
                                            .color(palette.readonly_banner_text),
                                        );
                                        if ui
                                            .button(
                                                RichText::new("Copy Colormap to Plugin").small(),
                                            )
                                            .clicked()
                                        {
                                            actions.push(MeshUiAction::CopyColormapToPlugin);
                                        }
                                    });
                                ui.add_space(4.0);
                            }
                            ColormapAccess::Editable(_) => {}
                        }

                        if let Some(err) = self.colormap_error.as_deref() {
                            ui.colored_label(palette.status_error_text, RichText::new(err).small());
                            ui.add_space(4.0);
                        }

                        ui.label(RichText::new("Brush Mode").small().strong());
                        ui.horizontal_wrapped(|ui| {
                            for mode in ColormapBrushMode::ALL {
                                ui.selectable_value(
                                    &mut self.colormap_brush.mode,
                                    mode,
                                    RichText::new(mode.label()).small(),
                                );
                            }
                        });

                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Shape:").small());
                            for shape in ColormapBrushShape::ALL {
                                ui.selectable_value(
                                    &mut self.colormap_brush.shape,
                                    shape,
                                    RichText::new(shape.label()).small(),
                                );
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Color:").small());
                            ui.color_edit_button_srgb(&mut self.colormap_brush.color);
                            let [r, g, b] = self.colormap_brush.color;
                            ui.label(
                                RichText::new(format!("#{r:02X}{g:02X}{b:02X}"))
                                    .monospace()
                                    .small()
                                    .color(palette.muted_text),
                            );
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Size (px):").small());
                            ui.add(
                                egui::DragValue::new(&mut self.colormap_brush.radius_px)
                                    .speed(0.5)
                                    .range(1.0..=128.0),
                            );
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Softness:").small());
                            let mut pct = self.colormap_brush.softness * 100.0;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut pct)
                                        .speed(2.0)
                                        .range(0.0..=100.0)
                                        .suffix("%"),
                                )
                                .changed()
                            {
                                self.colormap_brush.softness = (pct / 100.0).clamp(0.0, 1.0);
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Opacity:").small());
                            let mut pct = self.colormap_brush.opacity * 100.0;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut pct)
                                        .speed(2.0)
                                        .range(1.0..=100.0)
                                        .suffix("%"),
                                )
                                .changed()
                            {
                                self.colormap_brush.opacity = (pct / 100.0).clamp(0.01, 1.0);
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("JPEG Quality:").small());
                            ui.add(
                                egui::DragValue::new(&mut self.colormap_quality)
                                    .speed(1.0)
                                    .range(1..=100),
                            );
                        });

                        ui.add_space(4.0);
                        if ui.small_button("Bake Lightmap...").clicked() {
                            actions.push(MeshUiAction::OpenBakeLightmapModal);
                        }
                        if let Some(canvas) = self.colormap_canvas.as_ref() {
                            ui.label(
                                RichText::new(format!(
                                    "Canvas: {}x{} px ({}x{} tiles)",
                                    canvas.width(),
                                    canvas.height(),
                                    canvas.tiles_x(),
                                    canvas.tiles_y(),
                                ))
                                .small()
                                .color(palette.muted_text),
                            );
                        }
                        ui.label(
                            RichText::new(
                                "Click/drag on terrain to paint. Eyedropper samples active color.",
                            )
                            .small()
                            .color(palette.muted_text),
                        );
                    }
                }

                ui.separator();
                ui.label(RichText::new("Click Grid").small().strong());
                ui.horizontal_wrapped(|ui| {
                    for target in ClickTarget::ALL {
                        ui.selectable_value(&mut self.brush.click_target, target, target.label());
                    }
                });

                ui.add_space(4.0);
                ui.label(RichText::new("Modify Grids").small().strong());
                ui.checkbox(&mut self.brush.modify.render, "Render Grid");
                ui.checkbox(&mut self.brush.modify.physics, "Physics Grid");
                ui.checkbox(&mut self.brush.modify.media, "Media Grid");
                ui.checkbox(
                    &mut self.brush.modify.markers_with_mesh,
                    "Modify Markers with Mesh",
                );

                ui.separator();
                ui.label(RichText::new("Utilities").small().strong());
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("F1 Ren=Phys").small())
                        .clicked()
                    {
                        self.run_f1_render_eq_physical(actions);
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("F2 Phys=Ren").small())
                        .clicked()
                    {
                        self.run_f2_physical_eq_render(actions);
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("F3 Auto Media").small())
                        .clicked()
                    {
                        self.run_f3_auto_media_terrain(actions);
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("F5 Raise Edges").small())
                        .clicked()
                    {
                        self.run_f5_raise_edges(actions);
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("Clear Pitch/Roll").small())
                        .clicked()
                    {
                        self.run_clear_pitch_roll(actions);
                    }
                });
            });
    }

    fn rotate_selected_markers_step(&mut self, delta_deg: f32, actions: &mut Vec<MeshUiAction>) {
        if let Some(session) = MarkerDragSession::begin(&self.editable, &self.selected_markers) {
            session.apply_rotate_yaw(&mut self.editable, delta_deg);
            let cmd = session.finish(&self.editable, "Rotate Markers");
            if !cmd.is_noop() {
                self.undo.push(cmd);
                actions.push(MeshUiAction::PersistAndSync {
                    scope: MeshSyncScope::MARKERS,
                    status: format!("Rotated selected marker(s) by {delta_deg:+.0}°"),
                });
            }
        }
    }

    fn render_brush_controls(&mut self, ui: &mut egui::Ui, show_softness: bool) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.brush.shape, BrushShape::Round, "Round");
            ui.selectable_value(&mut self.brush.shape, BrushShape::Square, "Square");
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Width (< >):").small());
            ui.add(
                egui::DragValue::new(&mut self.brush.radius)
                    .speed(0.25)
                    .range(0.5..=32.0),
            );
        });
        if show_softness {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Soft ([ ]):").small());
                let mut pct = self.brush.softness * 100.0;
                if ui
                    .add(
                        egui::DragValue::new(&mut pct)
                            .speed(2.0)
                            .range(0.0..=100.0)
                            .suffix("%"),
                    )
                    .changed()
                {
                    self.brush.softness = (pct / 100.0).clamp(0.0, 1.0);
                }
            });
        }
    }

    fn render_plateau_clamps(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.brush.clamp_min_enabled, "Min Y");
            ui.add_enabled(
                self.brush.clamp_min_enabled,
                egui::DragValue::new(&mut self.brush.clamp_min)
                    .speed(0.1)
                    .range(-63.0..=63.0),
            );
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.brush.clamp_max_enabled, "Max Y");
            ui.add_enabled(
                self.brush.clamp_max_enabled,
                egui::DragValue::new(&mut self.brush.clamp_max)
                    .speed(0.1)
                    .range(-63.0..=63.0),
            );
        });
    }

    pub fn render_palette_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        is_read_only: bool,
        tag_name_lookup: impl Fn(FourCC, FourCC) -> Option<String>,
        m2_view: Option<&M2PaletteSidebarView>,
        actions: &mut Vec<MeshUiAction>,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Marker Palette").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("x").clicked() {
                    self.show_palette_sidebar = false;
                }
            });
        });

        let palette = BallisticPalette::for_ui(ui);
        if let Some(m2) = m2_view {
            egui::Frame::new()
                .fill(palette.card_bg)
                .stroke(Stroke::new(
                    1.0,
                    if m2.imbalance.is_some() {
                        palette.warn_banner_border
                    } else {
                        palette.card_border
                    },
                ))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Myth II Team Budgets")
                                .small()
                                .strong()
                                .color(palette.heading_text),
                        );
                        let mode_lbl = if m2.native_m2_units {
                            "Native M2"
                        } else {
                            "M3->M2 Map"
                        };
                        let mode_col = if m2.native_m2_units {
                            palette.status_ok_text
                        } else {
                            palette.accent_text
                        };
                        ui.label(RichText::new(mode_lbl).small().color(mode_col));
                    });

                    if m2.budgets.is_empty() {
                        ui.label(
                            RichText::new("No unit markers placed.")
                                .small()
                                .color(palette.muted_text),
                        );
                    } else {
                        for b in &m2.budgets {
                            let team_lbl = if b.team_index < 0 {
                                "Neutral".to_owned()
                            } else {
                                format!("Team {}", b.team_index)
                            };
                            let text_color = match &m2.imbalance {
                                Some(imb)
                                    if b.team_index == imb.min_team
                                        || b.team_index == imb.max_team =>
                                {
                                    palette.status_warn_text
                                }
                                _ => palette.body_text,
                            };
                            let inv_suffix = if b.invisible_unit_count > 0 {
                                format!(" +{} inv", b.invisible_unit_count)
                            } else {
                                String::new()
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{team_lbl}: {} pts ({}u{inv_suffix})",
                                    b.total_points, b.visible_unit_count
                                ))
                                .small()
                                .color(text_color),
                            );
                        }
                    }

                    if let Some(imb) = &m2.imbalance {
                        ui.label(
                            RichText::new(format!(
                                "Imbalance: T{} ({}) vs T{} ({}) [diff {} pts]",
                                imb.max_team,
                                imb.max_points,
                                imb.min_team,
                                imb.min_points,
                                imb.difference
                            ))
                            .small()
                            .strong()
                            .color(palette.status_warn_text),
                        );
                    }

                    if !m2.native_m2_units && !is_read_only {
                        ui.add_space(2.0);
                        if ui
                            .small_button("Convert Units to Native M2")
                            .on_hover_text(
                                "Rewrite unit palettes to resolved Myth II unit FourCCs and mark native_m2_units = true",
                            )
                            .clicked()
                        {
                            actions.push(MeshUiAction::ConvertMeshToNativeM2);
                        }
                    }
                });
            ui.add_space(4.0);
        }

        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.palette_type_filter.is_none(), "All")
                .clicked()
            {
                self.palette_type_filter = None;
            }
            for &(ty, label, _) in &PALETTE_TYPE_OPTIONS {
                if ui
                    .selectable_label(self.palette_type_filter == Some(ty), label)
                    .clicked()
                {
                    self.palette_type_filter = Some(ty);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!is_read_only, egui::Button::new("New").small())
                .clicked()
            {
                actions.push(MeshUiAction::OpenNewPaletteDialog);
            }
            let has_sel = self.selected_palette.is_some();
            if ui
                .add_enabled(!is_read_only && has_sel, egui::Button::new("Edit").small())
                .clicked()
                && let Some(idx) = self.selected_palette
            {
                actions.push(MeshUiAction::OpenEditPaletteDialog(idx));
            }
            if ui
                .add_enabled(
                    !is_read_only && has_sel,
                    egui::Button::new("Delete").small(),
                )
                .clicked()
                && let Some(idx) = self.selected_palette
                && let Some(cmd) = cmd_delete_palette(&mut self.editable, idx)
            {
                self.undo.push(cmd);
                self.clamp_selections();
                actions.push(MeshUiAction::PersistAndSync {
                    scope: MeshSyncScope::MARKERS,
                    status: "Deleted marker palette entry".to_owned(),
                });
            }
            if ui
                .add_enabled(has_sel, egui::Button::new("Select").small())
                .clicked()
                && let Some(idx) = self.selected_palette
            {
                self.selected_markers = select_markers_for_palette(&self.editable, idx);
                self.tool = MeshEditTool::BandMarkers;
                actions.push(MeshUiAction::StatusMessage(format!(
                    "Selected {} marker(s) for palette #{idx}",
                    self.selected_markers.len()
                )));
            }
        });
        ui.separator();

        let counts = palette_marker_counts(&self.editable);
        egui::ScrollArea::vertical()
            .id_salt("marker_palette_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.editable.mesh.palettes.is_empty() {
                    ui.label(
                        RichText::new("No palettes on mesh. Click New to add one.")
                            .small()
                            .color(palette.muted_text),
                    );
                    return;
                }
                for (gi, pal) in self.editable.mesh.palettes.iter().enumerate() {
                    if let Some(filter_ty) = self.palette_type_filter
                        && pal.marker_type != filter_ty
                    {
                        continue;
                    }
                    let (vis, inv) = counts.get(gi).copied().unwrap_or((0, 0));
                    let type_label = palette_type_label(pal.marker_type);
                    let mut text_color = None;
                    let row = if let Some(m2_row) = m2_view.and_then(|v| v.unit_rows.get(&gi)) {
                        if m2_row.is_missing {
                            text_color = Some(palette.status_error_text);
                            format!(
                                "[{type_label}] {} (MISSING M2)  T:{}  ({vis}/{inv})",
                                m2_row.original_tag,
                                pal.team_index()
                            )
                        } else if m2_row.original_tag != m2_row.resolved_m2_tag {
                            format!(
                                "[{type_label}] {}->{} {} ({}pt)  T:{}  ({vis}/{inv})",
                                m2_row.original_tag,
                                m2_row.resolved_m2_tag,
                                m2_row.unit_name,
                                m2_row.point_cost,
                                pal.team_index()
                            )
                        } else {
                            format!(
                                "[{type_label}] {} {} ({}pt)  T:{}  ({vis}/{inv})",
                                m2_row.resolved_m2_tag,
                                m2_row.unit_name,
                                m2_row.point_cost,
                                pal.team_index()
                            )
                        }
                    } else {
                        let tag_desc = palette_type_tag_group(pal.marker_type)
                            .and_then(|grp| tag_name_lookup(grp, pal.tag_id))
                            .unwrap_or_else(|| {
                                if u32::from_be_bytes(pal.tag_id.0) == u32::MAX {
                                    "(observer)".to_owned()
                                } else {
                                    pal.tag_id.to_string()
                                }
                            });
                        format!(
                            "[{type_label}] {tag_desc}  T:{}  ({vis}/{inv})",
                            pal.team_index()
                        )
                    };
                    let selected = self.selected_palette == Some(gi);
                    let mut rich = RichText::new(row).small();
                    if let Some(col) = text_color {
                        rich = rich.color(col);
                    }
                    let resp = ui.selectable_label(selected, rich);
                    if resp.clicked() {
                        self.selected_palette = Some(gi);
                    }
                    if resp.double_clicked() && !is_read_only {
                        self.selected_palette = Some(gi);
                        actions.push(MeshUiAction::OpenEditPaletteDialog(gi));
                    }
                }
            });
    }
}

fn merge_pixel_rects(a: PixelRect, b: PixelRect) -> PixelRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.x.saturating_add(a.width).max(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .max(b.y.saturating_add(b.height));
    PixelRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}
