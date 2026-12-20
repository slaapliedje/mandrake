mod inspector;
mod model;
mod param_widgets;
mod presets;

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_tag::map_action::MeshMapActions;

use crate::catalog::{TagCatalog, TagKey};
use crate::map_script::{
    MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE, MAP_ACTION_FLAG_INITIALLY_ACTIVE,
    MAP_ACTION_FLAG_NO_INITIAL_DELAY, MAP_ACTION_FLAG_ONLY_INITIAL_DELAY, decompile_map_actions,
};
use crate::mesh_editor::{MeshBottomDrawer, MeshEditorSession, MeshUiAction};
use crate::project::PluginProject;
use crate::theme::BallisticPalette;

pub use model::{
    ActionSummaryEntry, MapActionsCache, action_display_name, action_id_to_param_value,
    action_type_display, add_default_element, angle_deg_to_raw, angle_raw_to_deg,
    append_selected_marker_pos_to_param, append_selected_markers_to_param, deactivates_label,
    decode_string_param, default_parameter, duplicate_action_ids, duplicate_action_record,
    encode_string_param, find_mesh_marker_indices_for_param, format_action_tag_code,
    format_marker_entry_label, formation_label, is_marker_param_kind, make_new_action,
    next_unique_action_id, param_value_to_action_id, parameter_kind_label, parameter_marker_type,
    parameter_tag_group, remove_element_at, resolve_marker_label, set_action_name,
};
pub use presets::{
    CHAINING_PARAM_PRESETS, DEACTIVATES_OPTIONS, KNOWN_ACTION_TYPES, KNOWN_FORMATIONS,
    KnownActionType, ParamPreset, action_type_presets,
};

use model::format_fourcc_editable;

pub(super) const ACTION_KNOWN_FLAG_MASK: u32 = MAP_ACTION_FLAG_INITIALLY_ACTIVE
    | MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE
    | MAP_ACTION_FLAG_NO_INITIAL_DELAY
    | MAP_ACTION_FLAG_ONLY_INITIAL_DELAY;

pub(super) const TICKS_PER_SECOND: f32 = 30.0;
pub(super) const WORLD_UNITS_SCALE: f32 = 512.0;
pub(super) const FIXED_SCALE: f32 = 65536.0;
pub(super) const SCRIPT_DEBOUNCE_THRESHOLD: usize = 16_384;
pub(super) const SCRIPT_DEBOUNCE_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapActionsTab {
    #[default]
    Visual,
    ScriptText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapActionsPointPick {
    pub action_idx: usize,
    pub param_idx: usize,
    pub elem_idx: Option<usize>,
    pub rect_corner: u8,
    pub kind: i16,
}

#[derive(Clone, Debug)]
pub struct PendingMapActionsEdit {
    pub widget_id: egui::Id,
    pub label: String,
    pub before: MeshMapActions,
}

#[derive(Clone, Debug)]
pub struct MapActionsEditorState {
    pub tab: MapActionsTab,
    pub popped_out: bool,
    pub drawer_tall: bool,
    pub selected_action: Option<usize>,
    pub filter_query: String,
    pub action_type_filter: String,
    pub custom_param_open: bool,
    pub custom_param_kind: i16,
    pub custom_param_field: String,
    pub pending_point_pick: Option<MapActionsPointPick>,
    pub pending_edit: Option<PendingMapActionsEdit>,
    pub script_validate_at: Option<Instant>,
    pub revision: u64,
    pub(crate) cache: Arc<MapActionsCache>,
}

impl Default for MapActionsEditorState {
    fn default() -> Self {
        Self {
            tab: MapActionsTab::Visual,
            popped_out: false,
            drawer_tall: false,
            selected_action: None,
            filter_query: String::new(),
            action_type_filter: String::new(),
            custom_param_open: false,
            custom_param_kind: 5,
            custom_param_field: "para".to_owned(),
            pending_point_pick: None,
            pending_edit: None,
            script_validate_at: None,
            revision: 1,
            cache: Arc::new(MapActionsCache::default()),
        }
    }
}

impl MapActionsEditorState {
    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn ensure_cache(&mut self, actions: &MeshMapActions) -> Arc<MapActionsCache> {
        if !self.cache.is_fresh(actions, self.revision) {
            self.cache = Arc::new(MapActionsCache::build(actions, self.revision));
        }
        Arc::clone(&self.cache)
    }
}

impl MeshEditorSession {
    pub fn is_map_actions_open(&self) -> bool {
        self.bottom_drawer == MeshBottomDrawer::MapActions || self.map_actions_ui.popped_out
    }

    pub fn close_map_actions(&mut self) {
        if self.bottom_drawer == MeshBottomDrawer::MapActions {
            self.bottom_drawer = MeshBottomDrawer::None;
        }
        self.map_actions_ui.popped_out = false;
        self.map_actions_ui.pending_point_pick = None;
    }

    pub fn open_map_actions_docked(&mut self) {
        self.map_actions_ui.popped_out = false;
        self.bottom_drawer = MeshBottomDrawer::MapActions;
        self.ensure_selected_action_valid();
    }

    pub fn open_map_actions_popout(&mut self) {
        if self.bottom_drawer == MeshBottomDrawer::MapActions {
            self.bottom_drawer = MeshBottomDrawer::None;
        }
        self.map_actions_ui.popped_out = true;
        self.ensure_selected_action_valid();
    }

    pub fn ensure_selected_action_valid(&mut self) {
        let len = self.editable.map_actions.actions.len();
        if len == 0 {
            self.map_actions_ui.selected_action = None;
            self.map_actions_ui.pending_point_pick = None;
        } else {
            match self.map_actions_ui.selected_action {
                Some(idx) if idx < len => {}
                Some(_) => self.map_actions_ui.selected_action = Some(len - 1),
                None => self.map_actions_ui.selected_action = Some(0),
            }
        }
        if let Some(pick) = self.map_actions_ui.pending_point_pick {
            let valid = self
                .editable
                .map_actions
                .actions
                .get(pick.action_idx)
                .and_then(|a| a.parameters.get(pick.param_idx))
                .is_some_and(|p| p.kind == pick.kind);
            if !valid {
                self.map_actions_ui.pending_point_pick = None;
            }
        }
    }

    pub(super) fn commit_map_actions_edit_range(
        &mut self,
        label: String,
        before: MeshMapActions,
        after: MeshMapActions,
        actions: &mut Vec<MeshUiAction>,
    ) -> bool {
        if before == after {
            return false;
        }
        self.map_actions_ui.bump_revision();
        self.undo.push(crate::undo::MeshEditCommand::MapActions {
            label: label.clone(),
            before,
            after,
        });
        if !self.script_dirty {
            self.reload_script_from_mesh();
        }
        actions.push(MeshUiAction::PersistAndSync {
            scope: crate::undo::MeshSyncScope::MAP_ACTIONS,
            status: label,
        });
        true
    }

    pub fn flush_pending_map_actions_edit(&mut self, actions: &mut Vec<MeshUiAction>) -> bool {
        let Some(pending) = self.map_actions_ui.pending_edit.take() else {
            return false;
        };
        self.commit_map_actions_edit(pending.label, pending.before, actions)
    }

    pub fn flush_pending_map_actions_edit_to_undo(&mut self) -> bool {
        let Some(pending) = self.map_actions_ui.pending_edit.take() else {
            return false;
        };
        let after = self.editable.map_actions.clone();
        if pending.before == after {
            return false;
        }
        self.map_actions_ui.bump_revision();
        self.undo.push(crate::undo::MeshEditCommand::MapActions {
            label: pending.label,
            before: pending.before,
            after,
        });
        true
    }

    pub fn commit_map_actions_edit(
        &mut self,
        label: impl Into<String>,
        before: MeshMapActions,
        actions: &mut Vec<MeshUiAction>,
    ) -> bool {
        let after = self.editable.map_actions.clone();
        self.commit_map_actions_edit_range(label.into(), before, after, actions)
    }

    pub fn map_actions_add_new(&mut self, actions: &mut Vec<MeshUiAction>) -> usize {
        self.flush_pending_map_actions_edit(actions);
        let before = self.editable.map_actions.clone();
        let new_rec = make_new_action(&self.editable.map_actions);
        let new_id = new_rec.identifier;
        let insert_at = self
            .map_actions_ui
            .selected_action
            .map(|i| (i + 1).min(self.editable.map_actions.actions.len()))
            .unwrap_or(self.editable.map_actions.actions.len());
        self.editable.map_actions.actions.insert(insert_at, new_rec);
        self.map_actions_ui.selected_action = Some(insert_at);
        self.map_actions_ui.pending_point_pick = None;
        self.commit_map_actions_edit(format!("Add Map Action #{new_id}"), before, actions);
        insert_at
    }

    pub fn map_actions_duplicate_selected(
        &mut self,
        actions: &mut Vec<MeshUiAction>,
    ) -> Option<usize> {
        self.flush_pending_map_actions_edit(actions);
        let sel = self.map_actions_ui.selected_action?;
        let before = self.editable.map_actions.clone();
        let dup = duplicate_action_record(&self.editable.map_actions, sel)?;
        let dup_id = dup.identifier;
        let insert_at = (sel + 1).min(self.editable.map_actions.actions.len());
        self.editable.map_actions.actions.insert(insert_at, dup);
        self.map_actions_ui.selected_action = Some(insert_at);
        self.map_actions_ui.pending_point_pick = None;
        self.commit_map_actions_edit(format!("Duplicate Map Action #{dup_id}"), before, actions);
        Some(insert_at)
    }

    pub fn map_actions_delete_selected(&mut self, actions: &mut Vec<MeshUiAction>) -> bool {
        self.flush_pending_map_actions_edit(actions);
        let Some(sel) = self.map_actions_ui.selected_action else {
            return false;
        };
        if sel >= self.editable.map_actions.actions.len() {
            return false;
        }
        let before = self.editable.map_actions.clone();
        let removed = self.editable.map_actions.actions.remove(sel);
        let new_len = self.editable.map_actions.actions.len();
        self.map_actions_ui.selected_action = if new_len == 0 {
            None
        } else {
            Some(sel.min(new_len - 1))
        };
        self.map_actions_ui.pending_point_pick = None;
        self.commit_map_actions_edit(
            format!("Delete Map Action #{}", removed.identifier),
            before,
            actions,
        )
    }

    pub fn map_actions_move_selected(
        &mut self,
        delta: isize,
        actions: &mut Vec<MeshUiAction>,
    ) -> bool {
        self.flush_pending_map_actions_edit(actions);
        let Some(sel) = self.map_actions_ui.selected_action else {
            return false;
        };
        let len = self.editable.map_actions.actions.len();
        if sel >= len || delta == 0 {
            return false;
        }
        let target = sel as isize + delta;
        if target < 0 || target >= len as isize {
            return false;
        }
        let target = target as usize;
        let before = self.editable.map_actions.clone();
        self.editable.map_actions.actions.swap(sel, target);
        self.map_actions_ui.selected_action = Some(target);
        self.map_actions_ui.pending_point_pick = None;
        self.commit_map_actions_edit("Reorder Map Actions", before, actions)
    }

    pub fn map_actions_adjust_indent(
        &mut self,
        delta: i32,
        actions: &mut Vec<MeshUiAction>,
    ) -> bool {
        self.flush_pending_map_actions_edit(actions);
        let Some(sel) = self.map_actions_ui.selected_action else {
            return false;
        };
        let Some(act) = self.editable.map_actions.actions.get(sel) else {
            return false;
        };
        let next = (i32::from(act.field_1c) + delta).clamp(0, 16) as u16;
        if next == act.field_1c {
            return false;
        }
        let before = self.editable.map_actions.clone();
        self.editable.map_actions.actions[sel].field_1c = next;
        let label = if delta > 0 {
            "Indent Map Action"
        } else {
            "Outdent Map Action"
        };
        self.commit_map_actions_edit(label, before, actions)
    }

    pub fn apply_picked_map_point(
        &mut self,
        col: f32,
        row: f32,
        elev_world: f32,
        keep_picking: bool,
        actions: &mut Vec<MeshUiAction>,
    ) -> bool {
        self.flush_pending_map_actions_edit(actions);
        let Some(mut pick) = self.map_actions_ui.pending_point_pick else {
            return false;
        };
        let x = (col * WORLD_UNITS_SCALE).round() as i32;
        let y = (row * WORLD_UNITS_SCALE).round() as i32;
        let z = (elev_world * WORLD_UNITS_SCALE).round() as i32;

        let before = self.editable.map_actions.clone();
        let Some(action) = self.editable.map_actions.actions.get_mut(pick.action_idx) else {
            self.map_actions_ui.pending_point_pick = None;
            return false;
        };
        let action_id = action.identifier;
        let Some(param) = action.parameters.get_mut(pick.param_idx) else {
            self.map_actions_ui.pending_point_pick = None;
            return false;
        };
        let field_str = format_fourcc_editable(param.name);

        if param.count < 0 {
            param.count = 0;
            param.values.clear();
        }

        match param.kind {
            13 => {
                if let Some(ei) = pick.elem_idx
                    && ei * 2 + 1 < param.values.len()
                {
                    param.values[ei * 2] = x;
                    param.values[ei * 2 + 1] = y;
                } else {
                    param.values.extend_from_slice(&[x, y]);
                    param.count = (param.values.len() / 2).min(i16::MAX as usize) as i16;
                }
                if keep_picking {
                    pick.elem_idx = None;
                    self.map_actions_ui.pending_point_pick = Some(pick);
                } else {
                    self.map_actions_ui.pending_point_pick = None;
                }
            }
            18 => {
                if let Some(ei) = pick.elem_idx
                    && ei * 3 + 2 < param.values.len()
                {
                    param.values[ei * 3] = x;
                    param.values[ei * 3 + 1] = y;
                    param.values[ei * 3 + 2] = z;
                } else {
                    param.values.extend_from_slice(&[x, y, z]);
                    param.count = (param.values.len() / 3).min(i16::MAX as usize) as i16;
                }
                if keep_picking {
                    pick.elem_idx = None;
                    self.map_actions_ui.pending_point_pick = Some(pick);
                } else {
                    self.map_actions_ui.pending_point_pick = None;
                }
            }
            14 => {
                if pick.rect_corner == 0 {
                    let elem_idx = if let Some(ei) = pick.elem_idx
                        && ei * 4 + 3 < param.values.len()
                    {
                        param.values[ei * 4] = x;
                        param.values[ei * 4 + 1] = y;
                        param.values[ei * 4 + 2] = x;
                        param.values[ei * 4 + 3] = y;
                        ei
                    } else {
                        let ei = param.values.len() / 4;
                        param.values.extend_from_slice(&[x, y, x, y]);
                        param.count = (param.values.len() / 4).min(i16::MAX as usize) as i16;
                        ei
                    };
                    pick.elem_idx = Some(elem_idx);
                    pick.rect_corner = 1;
                    self.map_actions_ui.pending_point_pick = Some(pick);
                } else {
                    if let Some(ei) = pick.elem_idx
                        && ei * 4 + 3 < param.values.len()
                    {
                        let x0 = param.values[ei * 4];
                        let y0 = param.values[ei * 4 + 1];
                        param.values[ei * 4] = x0.min(x);
                        param.values[ei * 4 + 1] = y0.min(y);
                        param.values[ei * 4 + 2] = x0.max(x);
                        param.values[ei * 4 + 3] = y0.max(y);
                    }
                    self.map_actions_ui.pending_point_pick = None;
                }
            }
            _ => {
                self.map_actions_ui.pending_point_pick = None;
                return false;
            }
        }

        self.commit_map_actions_edit(
            format!(
                "Picked map coordinate ({:.2}, {:.2}) for Action #{action_id} '{field_str}'",
                col, row
            ),
            before,
            actions,
        )
    }

    pub fn pending_pick_banner_text(&self) -> Option<String> {
        let pick = self.map_actions_ui.pending_point_pick?;
        let action = self.editable.map_actions.actions.get(pick.action_idx)?;
        let param = action.parameters.get(pick.param_idx)?;
        let field = format_fourcc_editable(param.name);
        let msg = match pick.kind {
            14 if pick.rect_corner == 0 => format!(
                "Pick Rect (1/2) — Click terrain for first corner of Action #{} '{field}' (Esc to cancel)",
                action.identifier
            ),
            14 => format!(
                "Pick Rect (2/2) — Click terrain for opposite corner of Action #{} '{field}' (Esc to cancel)",
                action.identifier
            ),
            18 => format!(
                "Pick 3D Point — Click terrain for Action #{} '{field}' (Shift+click to keep appending, Esc to cancel)",
                action.identifier
            ),
            _ => format!(
                "Pick 2D Point — Click terrain for Action #{} '{field}' (Shift+click to keep appending, Esc to cancel)",
                action.identifier
            ),
        };
        Some(msg)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_map_actions_editor(
        &mut self,
        ui: &mut egui::Ui,
        mesh_key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        is_read_only: bool,
        in_window: bool,
        actions: &mut Vec<MeshUiAction>,
    ) {
        self.ensure_selected_action_valid();
        let palette = BallisticPalette::for_ui(ui);

        if let Some(deadline) = self.map_actions_ui.script_validate_at {
            let now = Instant::now();
            if now >= deadline {
                self.map_actions_ui.script_validate_at = None;
                self.validate_script();
            } else {
                ui.ctx().request_repaint_after(deadline - now);
            }
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Map Actions").strong());
            egui::Frame::new()
                .fill(palette.meta_badge_bg)
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(5, 1))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} action(s)",
                            self.editable.map_actions.actions.len()
                        ))
                        .small()
                        .color(palette.meta_badge_text),
                    );
                });
            ui.separator();

            if ui
                .selectable_label(
                    self.map_actions_ui.tab == MapActionsTab::Visual,
                    "Visual Editor",
                )
                .clicked()
            {
                self.map_actions_ui.tab = MapActionsTab::Visual;
            }
            let script_tab_label = if self.script_dirty {
                "Script Text *"
            } else {
                "Script Text"
            };
            if ui
                .selectable_label(
                    self.map_actions_ui.tab == MapActionsTab::ScriptText,
                    script_tab_label,
                )
                .clicked()
            {
                self.flush_pending_map_actions_edit(actions);
                if !self.script_dirty {
                    self.script_text = decompile_map_actions(&self.editable.map_actions);
                    self.script_action_count = self.editable.map_actions.actions.len();
                    self.script_error = None;
                }
                self.map_actions_ui.tab = MapActionsTab::ScriptText;
            }
            ui.separator();

            if ui
                .add_enabled(!is_read_only, egui::Button::new("Import...").small())
                .clicked()
            {
                actions.push(MeshUiAction::ImportMapActions);
            }
            if ui.small_button("Export...").clicked() {
                actions.push(MeshUiAction::ExportMapActions);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if in_window {
                    if ui.small_button("Dock").clicked() {
                        self.open_map_actions_docked();
                    }
                } else {
                    if ui.small_button("Close").clicked() {
                        self.flush_pending_map_actions_edit(actions);
                        self.close_map_actions();
                    }
                    if ui.small_button("Pop Out").clicked() {
                        self.open_map_actions_popout();
                    }
                    let size_lbl = if self.map_actions_ui.drawer_tall {
                        "Compact"
                    } else {
                        "Taller"
                    };
                    if ui.small_button(size_lbl).clicked() {
                        self.map_actions_ui.drawer_tall = !self.map_actions_ui.drawer_tall;
                    }
                }
            });
        });

        if is_read_only {
            ui.add_space(3.0);
            egui::Frame::new()
                .fill(palette.readonly_banner_bg)
                .stroke(Stroke::new(1.0, palette.readonly_banner_border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Read-only mesh — browsing & export enabled.")
                                .small()
                                .strong()
                                .color(palette.readonly_banner_text),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Copy Mesh to Active Plugin to Edit")
                                        .small()
                                        .strong()
                                        .color(palette.primary_btn_text),
                                )
                                .fill(palette.primary_btn_bg),
                            )
                            .clicked()
                        {
                            actions.push(MeshUiAction::CopyMeshToPlugin);
                        }
                    });
                });
        }

        ui.add_space(4.0);
        ui.separator();

        match self.map_actions_ui.tab {
            MapActionsTab::Visual => {
                self.render_visual_tab(ui, mesh_key, project, catalog, is_read_only, actions);
            }
            MapActionsTab::ScriptText => {
                self.render_script_tab(ui, is_read_only, actions);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_visual_tab(
        &mut self,
        ui: &mut egui::Ui,
        mesh_key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        is_read_only: bool,
        actions: &mut Vec<MeshUiAction>,
    ) {
        let palette = BallisticPalette::for_ui(ui);
        let avail = ui.available_size();
        let total_w = avail.x.max(320.0);
        let total_h = avail.y.max(120.0);
        let gap = 8.0;
        let left_w = (total_w * 0.35).clamp(245.0, 340.0).min(total_w * 0.46);
        let right_w = (total_w - left_w - gap).max(160.0);

        let (container_rect, _) =
            ui.allocate_exact_size(Vec2::new(total_w, total_h), egui::Sense::hover());
        let base_clip = ui.clip_rect();
        let left_rect = egui::Rect::from_min_size(container_rect.min, Vec2::new(left_w, total_h));
        let right_rect = egui::Rect::from_min_size(
            egui::Pos2::new(left_rect.max.x + gap, container_rect.min.y),
            Vec2::new(right_w, total_h),
        );

        let mut cache = self.map_actions_ui.ensure_cache(&self.editable.map_actions);

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
            |ui| {
                ui.set_clip_rect(left_rect.intersect(base_clip));
                egui::Frame::new()
                    .fill(palette.panel_bg)
                    .stroke(Stroke::new(1.0, palette.panel_border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        let inner_w = (left_w - 14.0).max(120.0);
                        let inner_h = (total_h - 14.0).max(80.0);
                        ui.set_width(inner_w);
                        ui.set_min_size(Vec2::new(inner_w, inner_h));
                        ui.set_max_size(Vec2::new(inner_w, inner_h));

                        ui.horizontal(|ui| {
                            let filter_w = (inner_w - 42.0).max(70.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.map_actions_ui.filter_query)
                                    .hint_text("Filter name, ID, 4CC...")
                                    .desired_width(filter_w),
                            );
                            if ui
                                .add_enabled(
                                    !self.map_actions_ui.filter_query.is_empty(),
                                    egui::Button::new("x").small(),
                                )
                                .on_hover_text("Clear filter")
                                .clicked()
                            {
                                self.map_actions_ui.filter_query.clear();
                            }
                        });

                        let has_sel = self.map_actions_ui.selected_action.is_some();
                        let sel_idx = self.map_actions_ui.selected_action;
                        let count = self.editable.map_actions.actions.len();
                        let mut mutated = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
                            if ui
                                .add_enabled(!is_read_only, egui::Button::new("+New").small())
                                .on_hover_text("Create a new map action")
                                .clicked()
                            {
                                self.map_actions_add_new(actions);
                                mutated = true;
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && has_sel,
                                    egui::Button::new("Dup").small(),
                                )
                                .on_hover_text("Duplicate selected action")
                                .clicked()
                            {
                                self.map_actions_duplicate_selected(actions);
                                mutated = true;
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && has_sel,
                                    egui::Button::new("Del").small(),
                                )
                                .on_hover_text("Delete selected action")
                                .clicked()
                            {
                                self.map_actions_delete_selected(actions);
                                mutated = true;
                            }
                            let can_up = sel_idx.is_some_and(|i| i > 0);
                            let can_down = sel_idx.is_some_and(|i| i + 1 < count);
                            if ui
                                .add_enabled(
                                    !is_read_only && can_up,
                                    egui::Button::new("Up").small(),
                                )
                                .on_hover_text("Move action up")
                                .clicked()
                            {
                                self.map_actions_move_selected(-1, actions);
                                mutated = true;
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && can_down,
                                    egui::Button::new("Dn").small(),
                                )
                                .on_hover_text("Move action down")
                                .clicked()
                            {
                                self.map_actions_move_selected(1, actions);
                                mutated = true;
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && has_sel,
                                    egui::Button::new(">").small(),
                                )
                                .on_hover_text("Indent action")
                                .clicked()
                            {
                                self.map_actions_adjust_indent(1, actions);
                                mutated = true;
                            }
                            if ui
                                .add_enabled(
                                    !is_read_only && has_sel,
                                    egui::Button::new("<").small(),
                                )
                                .on_hover_text("Outdent action")
                                .clicked()
                            {
                                self.map_actions_adjust_indent(-1, actions);
                                mutated = true;
                            }
                        });
                        if mutated {
                            cache = self.map_actions_ui.ensure_cache(&self.editable.map_actions);
                        }
                        ui.separator();

                        let needle = self.map_actions_ui.filter_query.trim().to_ascii_lowercase();
                        let list_h = ui.available_height().max(40.0);
                        if cache.summaries.is_empty() {
                            ui.label(
                                RichText::new("No map actions. Click '+ New' to add one.")
                                    .small()
                                    .color(palette.muted_text),
                            );
                            return;
                        }

                        let visible_indices: Vec<usize> = if needle.is_empty() {
                            (0..cache.summaries.len()).collect()
                        } else {
                            cache
                                .summaries
                                .iter()
                                .enumerate()
                                .filter_map(|(idx, entry)| {
                                    (entry.name_lower.contains(&needle)
                                        || entry.code_lower.contains(&needle)
                                        || entry.id_str.contains(&needle))
                                    .then_some(idx)
                                })
                                .collect()
                        };

                        if visible_indices.is_empty() {
                            ui.label(
                                RichText::new("No actions match filter.")
                                    .small()
                                    .color(palette.muted_text),
                            );
                            return;
                        }

                        let row_height =
                            (ui.text_style_height(&egui::TextStyle::Small) + 8.0).max(20.0);
                        egui::ScrollArea::vertical()
                            .id_salt(("map_actions_list", mesh_key.id.0))
                            .max_height(list_h)
                            .auto_shrink([false, false])
                            .show_rows(ui, row_height, visible_indices.len(), |ui, row_range| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                for row_idx in row_range {
                                    let entry = &cache.summaries[visible_indices[row_idx]];
                                    let idx = entry.index;
                                    let selected = self.map_actions_ui.selected_action == Some(idx);
                                    let indent_px = f32::from(entry.indent.min(10)) * 12.0;
                                    let initially_active =
                                        (entry.flags & MAP_ACTION_FLAG_INITIALLY_ACTIVE) != 0;
                                    let once =
                                        (entry.flags & MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE) != 0;
                                    let is_dup = cache.dup_ids.contains(&entry.id);

                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if indent_px > 0.0 {
                                            ui.add_space(indent_px);
                                            ui.label(
                                                RichText::new("└")
                                                    .small()
                                                    .color(palette.muted_text),
                                            );
                                        }
                                        if initially_active {
                                            ui.label(
                                                RichText::new("●")
                                                    .small()
                                                    .color(palette.status_ok_text),
                                            )
                                            .on_hover_text("Initially Active");
                                        }
                                        if once {
                                            ui.label(
                                                RichText::new("1x")
                                                    .small()
                                                    .color(palette.secondary_text),
                                            )
                                            .on_hover_text("Activates Only Once");
                                        }
                                        if is_dup {
                                            ui.label(
                                                RichText::new("!")
                                                    .small()
                                                    .strong()
                                                    .color(palette.status_warn_text),
                                            )
                                            .on_hover_text("Duplicate Action ID");
                                        }
                                        egui::Frame::new()
                                            .fill(palette.meta_badge_bg)
                                            .corner_radius(CornerRadius::same(3))
                                            .inner_margin(Margin::symmetric(4, 0))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(&entry.code)
                                                        .small()
                                                        .monospace()
                                                        .color(palette.meta_badge_text),
                                                );
                                            });
                                        let trimmed_name = entry.name.trim();
                                        let label_name = if trimmed_name.is_empty() {
                                            format!("[{}] (unnamed)", entry.id)
                                        } else {
                                            format!("[{}] {trimmed_name}", entry.id)
                                        };
                                        if ui
                                            .selectable_label(
                                                selected,
                                                RichText::new(label_name).small(),
                                            )
                                            .clicked()
                                        {
                                            self.map_actions_ui.selected_action = Some(idx);
                                        }
                                    });
                                }
                            });
                    });
            },
        );

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
            |ui| {
                ui.set_clip_rect(right_rect.intersect(base_clip));
                egui::Frame::new()
                    .fill(palette.panel_bg)
                    .stroke(Stroke::new(1.0, palette.panel_border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        let inner_w = (right_w - 18.0).max(140.0);
                        let inner_h = (total_h - 18.0).max(80.0);
                        ui.set_width(inner_w);
                        ui.set_min_size(Vec2::new(inner_w, inner_h));
                        ui.set_max_size(Vec2::new(inner_w, inner_h));

                        let Some(sel_idx) = self.map_actions_ui.selected_action else {
                            self.flush_pending_map_actions_edit(actions);
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new(
                                        "Select an action on the left, or click '+ New' to create one.",
                                    )
                                    .color(palette.muted_text),
                                );
                            });
                            return;
                        };
                        if sel_idx >= self.editable.map_actions.actions.len() {
                            self.flush_pending_map_actions_edit(actions);
                            return;
                        }

                        self.render_selected_action_inspector(
                            ui,
                            mesh_key,
                            sel_idx,
                            &cache,
                            project,
                            catalog,
                            is_read_only,
                            actions,
                        );
                    });
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use mandrake_common::FourCC;
    use mandrake_tag::m3::M3EditableMesh;
    use mandrake_tag::mesh::MarkerPaletteEntry;

    use super::param_widgets::{FourccEditCommit, render_fourcc_text_edit};
    use super::presets::fcc_u32;
    use super::*;
    use crate::mesh_edit::{cmd_add_palette, cmd_place_marker, make_palette_entry};

    fn make_session_with_markers() -> MeshEditorSession {
        let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
        let unit_pal = make_palette_entry(MarkerPaletteEntry::TYPE_UNIT, FourCC(*b"myrm"), 0, 0, 0);
        let (pal_idx, _) = cmd_add_palette(&mut editable, unit_pal);
        let _ = cmd_place_marker(&mut editable, pal_idx, 10.5, 14.25);
        let _ = cmd_place_marker(&mut editable, pal_idx, 20.0, 22.5);
        let scen_pal =
            make_palette_entry(MarkerPaletteEntry::TYPE_SCENERY, FourCC(*b"tree"), -1, 0, 0);
        let (scen_pal_idx, _) = cmd_add_palette(&mut editable, scen_pal);
        let _ = cmd_place_marker(&mut editable, scen_pal_idx, 5.0, 6.0);
        let bytes = editable.to_bytes().expect("serialize base mesh");
        MeshEditorSession::from_bytes(&bytes).expect("create session")
    }

    #[test]
    fn crud_add_duplicate_reorder_indent_delete_and_undo_redo() {
        let mut session = make_session_with_markers();
        let mut ui_actions = Vec::new();

        let idx0 = session.map_actions_add_new(&mut ui_actions);
        assert_eq!(idx0, 0);
        assert_eq!(session.editable.map_actions.actions.len(), 1);
        assert_eq!(session.editable.map_actions.actions[0].identifier, 1);
        assert_eq!(
            action_display_name(&session.editable.map_actions.actions[0]),
            "New Action"
        );
        assert!(session.script_text.contains("action 1 none"));

        let idx1 = session
            .map_actions_duplicate_selected(&mut ui_actions)
            .expect("duplicate action");
        assert_eq!(idx1, 1);
        assert_eq!(session.editable.map_actions.actions.len(), 2);
        assert_eq!(session.editable.map_actions.actions[1].identifier, 2);
        assert_eq!(
            action_display_name(&session.editable.map_actions.actions[1]),
            "New Action (Copy)"
        );

        assert!(session.map_actions_adjust_indent(1, &mut ui_actions));
        assert_eq!(session.editable.map_actions.actions[1].field_1c, 1);
        assert!(session.map_actions_adjust_indent(1, &mut ui_actions));
        assert_eq!(session.editable.map_actions.actions[1].field_1c, 2);
        assert!(session.map_actions_adjust_indent(-1, &mut ui_actions));
        assert_eq!(session.editable.map_actions.actions[1].field_1c, 1);

        assert!(session.map_actions_move_selected(-1, &mut ui_actions));
        assert_eq!(session.map_actions_ui.selected_action, Some(0));
        assert_eq!(session.editable.map_actions.actions[0].identifier, 2);
        assert_eq!(session.editable.map_actions.actions[1].identifier, 1);

        assert!(session.map_actions_delete_selected(&mut ui_actions));
        assert_eq!(session.editable.map_actions.actions.len(), 1);
        assert_eq!(session.editable.map_actions.actions[0].identifier, 1);

        session.run_undo(&mut ui_actions);
        assert_eq!(session.editable.map_actions.actions.len(), 2);
        assert_eq!(session.editable.map_actions.actions[0].identifier, 2);

        session.run_redo(&mut ui_actions);
        assert_eq!(session.editable.map_actions.actions.len(), 1);
        assert_eq!(session.editable.map_actions.actions[0].identifier, 1);
    }

    #[test]
    fn unique_id_allocation_and_duplicate_detection() {
        let mut ma = MeshMapActions::default();
        assert_eq!(next_unique_action_id(&ma), 1);

        let mut a1 = make_new_action(&ma);
        a1.identifier = u16::MAX;
        ma.actions.push(a1.clone());
        assert_eq!(next_unique_action_id(&ma), 1);

        let mut a2 = make_new_action(&ma);
        a2.identifier = 1;
        ma.actions.push(a2.clone());
        assert_eq!(next_unique_action_id(&ma), 2);

        ma.actions.push(a2);
        let dups = duplicate_action_ids(&ma);
        assert!(dups.contains(&1));
        assert!(!dups.contains(&u16::MAX));
    }

    #[test]
    fn action_name_mac_roman_sync_and_removal() {
        let mut rec = make_new_action(&MeshMapActions::default());
        set_action_name(&mut rec, "Ghøls Patrol");
        assert_eq!(action_display_name(&rec), "Ghøls Patrol");
        let name_param = rec
            .parameters
            .iter()
            .find(|p| p.kind == 1 && p.name == FourCC(*b"name"))
            .expect("name param present");
        assert_eq!(*name_param.values.last().unwrap(), 0);
        assert_eq!(name_param.count as usize, name_param.values.len());

        set_action_name(&mut rec, "");
        assert_eq!(action_display_name(&rec), "");
        assert!(
            !rec.parameters
                .iter()
                .any(|p| p.kind == 1 && p.name == FourCC(*b"name"))
        );
    }

    #[test]
    fn all_23_parameter_kinds_edit_and_mesh_bytes_roundtrip() {
        let mut session = make_session_with_markers();
        let mut ui_actions = Vec::new();
        session.map_actions_add_new(&mut ui_actions);

        let before = session.editable.map_actions.clone();
        let act = &mut session.editable.map_actions.actions[0];
        act.tag = u32::from_be_bytes(*b"ctrl");
        act.kind = 2;
        act.flags = MAP_ACTION_FLAG_INITIALLY_ACTIVE | MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE | 0x0040;
        act.delay = 90;
        act.delay_range = 15;
        act.field_1c = 3;
        act.time = 120;
        act.parameters.clear();
        set_action_name(act, "All 23 Params");

        for kind in 0..=22i16 {
            let field_bytes = [
                b'p',
                b'0',
                b'0' + ((kind / 10) as u8),
                b'0' + ((kind % 10) as u8),
            ];
            let mut param = default_parameter(kind, FourCC(field_bytes));
            match kind {
                0 => {
                    add_default_element(&mut param);
                    param.values[1] = 0;
                }
                1 => encode_string_param(&mut param, "Hello Myth III"),
                2 | 15..=17 | 19..=21 => {
                    add_default_element(&mut param);
                    param.values[0] = 10001;
                }
                3 => {
                    add_default_element(&mut param);
                    param.values[0] = action_id_to_param_value(40000);
                    assert_eq!(param_value_to_action_id(param.values[0]), 40000);
                }
                4 => {
                    param.values[0] = angle_deg_to_raw(90.0);
                    assert!((angle_raw_to_deg(param.values[0]) - 90.0).abs() < 0.02);
                }
                5 => param.values[0] = -42,
                6 => param.values[0] = (3.5 * WORLD_UNITS_SCALE).round() as i32,
                7 => param.values[0] = u32::from_be_bytes(*b"wayp") as i32,
                8 => param.values[0] = (1.25 * FIXED_SCALE).round() as i32,
                9..=12 | 22 => param.values[0] = u32::from_be_bytes(*b"test") as i32,
                13 => param.values = vec![1024, 2048],
                14 => param.values = vec![512, 1024, 2048, 4096],
                18 => param.values = vec![512, 1024, 256],
                _ => {}
            }
            act.parameters.push(param);
        }

        assert!(session.commit_map_actions_edit("Set all 23 params", before, &mut ui_actions));

        let mesh_bytes = session
            .editable
            .to_bytes()
            .expect("serialize mesh with all 23 parameter kinds");
        let reparsed =
            MeshMapActions::from_mesh_bytes(&mesh_bytes).expect("reparse map actions from mesh");
        assert_eq!(reparsed.actions.len(), 1);
        let rt = &reparsed.actions[0];
        assert_eq!(rt.identifier, 1);
        assert_eq!(rt.tag, u32::from_be_bytes(*b"ctrl"));
        assert_eq!(rt.kind, 2);
        assert_eq!(
            rt.flags,
            MAP_ACTION_FLAG_INITIALLY_ACTIVE | MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE | 0x0040
        );
        assert_eq!(
            (rt.delay, rt.delay_range, rt.field_1c, rt.time),
            (90, 15, 3, 120)
        );
        assert_eq!(rt.parameters.len(), 24);
        assert_eq!(action_display_name(rt), "All 23 Params");
        for kind in 0..=22i16 {
            assert_eq!(rt.parameters[1 + kind as usize].kind, kind);
        }
    }

    #[test]
    fn marker_linking_and_viewport_point_picking_point2d_point3d_rect2d() {
        let mut session = make_session_with_markers();
        let mut ui_actions = Vec::new();
        session.map_actions_add_new(&mut ui_actions);

        let m0_id = session.editable.mesh.markers[0].marker_id;
        let m1_id = session.editable.mesh.markers[1].marker_id;
        assert!(m0_id != 0 && m1_id != 0);

        let project = PluginProject::new_empty();
        let direct_label = format_marker_entry_label(
            &session.editable,
            &session.editable.mesh.markers[0],
            &project,
            None,
        );
        let label = resolve_marker_label(&session.editable, 2, m0_id, &project, None)
            .expect("resolve unit marker label");
        assert_eq!(direct_label, label);
        assert!(label.contains("Units"));
        assert!(label.contains("myrm"));

        let mut monster_param = default_parameter(2, FourCC(*b"subj"));
        session.selected_markers.insert(0);
        session.selected_markers.insert(1);
        let (added, skipped) = append_selected_markers_to_param(
            &session.editable,
            &session.selected_markers,
            &mut monster_param,
        );
        assert_eq!((added, skipped), (2, 0));
        assert_eq!(
            monster_param.values,
            vec![i32::from(m0_id), i32::from(m1_id)]
        );

        let found = find_mesh_marker_indices_for_param(&session.editable, 2, &monster_param.values);
        assert_eq!(found, HashSet::from([0usize, 1usize]));

        let mut p2_param = default_parameter(13, FourCC(*b"wayp"));
        p2_param.count = 0;
        p2_param.values.clear();
        let mut p3_param = default_parameter(18, FourCC(*b"dest"));
        p3_param.count = 0;
        p3_param.values.clear();
        let mut rect_param = default_parameter(14, FourCC(*b"rect"));
        rect_param.count = 0;
        rect_param.values.clear();

        assert_eq!(
            append_selected_marker_pos_to_param(
                &session.editable,
                &session.selected_markers,
                &mut p2_param
            ),
            2
        );
        assert_eq!(p2_param.count, 2);
        assert_eq!(p2_param.values[0], session.editable.mesh.markers[0].x);
        assert_eq!(p2_param.values[1], session.editable.mesh.markers[0].y);

        assert_eq!(
            append_selected_marker_pos_to_param(
                &session.editable,
                &session.selected_markers,
                &mut rect_param
            ),
            1
        );
        assert_eq!(rect_param.count, 1);

        session.editable.map_actions.actions[0]
            .parameters
            .push(p2_param);
        session.editable.map_actions.actions[0]
            .parameters
            .push(p3_param);
        session.editable.map_actions.actions[0]
            .parameters
            .push(rect_param);

        let p2_idx = session.editable.map_actions.actions[0].parameters.len() - 3;
        let p3_idx = p2_idx + 1;
        let rect_idx = p2_idx + 2;

        session.map_actions_ui.pending_point_pick = Some(MapActionsPointPick {
            action_idx: 0,
            param_idx: p2_idx,
            elem_idx: None,
            rect_corner: 0,
            kind: 13,
        });
        assert!(session.apply_picked_map_point(12.5, 16.25, 1.5, true, &mut ui_actions));
        assert!(session.map_actions_ui.pending_point_pick.is_some());
        let p2_vals = &session.editable.map_actions.actions[0].parameters[p2_idx].values;
        assert_eq!(p2_vals[p2_vals.len() - 2..], [6400, 8320]);

        session.map_actions_ui.pending_point_pick = Some(MapActionsPointPick {
            action_idx: 0,
            param_idx: p3_idx,
            elem_idx: None,
            rect_corner: 0,
            kind: 18,
        });
        assert!(session.apply_picked_map_point(4.0, 8.0, 2.5, false, &mut ui_actions));
        assert!(session.map_actions_ui.pending_point_pick.is_none());
        assert_eq!(
            session.editable.map_actions.actions[0].parameters[p3_idx].values,
            vec![2048, 4096, 1280]
        );

        session.map_actions_ui.pending_point_pick = Some(MapActionsPointPick {
            action_idx: 0,
            param_idx: rect_idx,
            elem_idx: None,
            rect_corner: 0,
            kind: 14,
        });
        assert!(session.apply_picked_map_point(20.0, 18.0, 0.0, false, &mut ui_actions));
        assert_eq!(
            session
                .map_actions_ui
                .pending_point_pick
                .unwrap()
                .rect_corner,
            1
        );
        assert!(session.apply_picked_map_point(10.0, 24.0, 0.0, false, &mut ui_actions));
        assert!(session.map_actions_ui.pending_point_pick.is_none());
        let rvals = &session.editable.map_actions.actions[0].parameters[rect_idx].values;
        assert_eq!(&rvals[rvals.len() - 4..], &[5120, 9216, 10240, 12288]);
    }

    #[test]
    fn map_actions_cache_reuses_arc_and_invalidates_on_revision_bump() {
        let mut session = make_session_with_markers();
        let mut ui_actions = Vec::new();
        session.map_actions_add_new(&mut ui_actions);
        session.map_actions_add_new(&mut ui_actions);

        let c1 = session
            .map_actions_ui
            .ensure_cache(&session.editable.map_actions);
        let c2 = session
            .map_actions_ui
            .ensure_cache(&session.editable.map_actions);
        assert!(Arc::ptr_eq(&c1, &c2));
        assert_eq!(c1.summaries.len(), 2);
        assert!(c1.dup_ids.is_empty());

        session.editable.map_actions.actions[1].identifier =
            session.editable.map_actions.actions[0].identifier;
        session.map_actions_ui.bump_revision();
        let c3 = session
            .map_actions_ui
            .ensure_cache(&session.editable.map_actions);
        assert!(!Arc::ptr_eq(&c1, &c3));
        assert!(
            c3.dup_ids
                .contains(&session.editable.map_actions.actions[0].identifier)
        );
    }

    #[test]
    fn fourcc_text_edit_preserves_in_progress_draft_and_commits_on_four_chars() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(300.0, 120.0));
        let mut tag = fcc_u32(b"geom");

        let step = |tag: &mut u32,
                    time: f64,
                    events: Vec<egui::Event>|
         -> (egui::Rect, Option<FourccEditCommit>) {
            let mut rect = egui::Rect::NOTHING;
            let mut commit_out = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let model = format_action_tag_code(*tag);
                    let (resp, commit) = render_fourcc_text_edit(
                        ui,
                        "test_4cc_input",
                        &model,
                        60.0,
                        Some("4CC"),
                        true,
                        false,
                    );
                    rect = resp.rect;
                    if let Some(c) = commit {
                        match c {
                            FourccEditCommit::NoneValue => *tag = u32::MAX,
                            FourccEditCommit::Code(fcc) => *tag = u32::from_be_bytes(fcc.0),
                        }
                        commit_out = Some(c);
                    }
                },
            );
            out.textures_delta.clear();
            (rect, commit_out)
        };

        let (widget_rect, _) = step(&mut tag, 0.0, Vec::new());
        let right_edge = egui::Pos2::new(widget_rect.max.x - 2.0, widget_rect.center().y);
        let _ = step(
            &mut tag,
            0.05,
            vec![
                egui::Event::PointerMoved(right_edge),
                egui::Event::PointerButton {
                    pos: right_edge,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: right_edge,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::End,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );

        let backspace = || egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, commit1) = step(&mut tag, 0.10, vec![backspace()]);
        assert_eq!(tag, fcc_u32(b"geom"));
        assert!(commit1.is_none());

        let _ = step(&mut tag, 0.15, Vec::new());
        let _ = step(
            &mut tag,
            0.20,
            vec![
                backspace(),
                backspace(),
                backspace(),
                egui::Event::Text("atta".to_owned()),
            ],
        );
        assert_eq!(
            tag,
            fcc_u32(b"atta"),
            "4CC TextEdit must retain draft across frames instead of snapping back"
        );
    }

    #[test]
    fn continuous_map_actions_text_edit_coalesces_into_single_undo_and_sync() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(900.0, 500.0));
        let mut session = make_session_with_markers();
        let mut init_actions = Vec::new();
        session.map_actions_add_new(&mut init_actions);
        let project = PluginProject::new_empty();
        let mesh_key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));

        let mut all_actions: Vec<MeshUiAction> = Vec::new();
        let run_inspector = |session: &mut MeshEditorSession,
                             all_actions: &mut Vec<MeshUiAction>,
                             time: f64,
                             events: Vec<egui::Event>| {
            let cache = session
                .map_actions_ui
                .ensure_cache(&session.editable.map_actions);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    session.render_selected_action_inspector(
                        ui,
                        mesh_key,
                        0,
                        &cache,
                        &project,
                        None,
                        false,
                        all_actions,
                    );
                },
            );
            out.textures_delta.clear();
        };

        run_inspector(&mut session, &mut all_actions, 0.0, Vec::new());
        let name_pos = egui::Pos2::new(90.0, 20.0);
        run_inspector(
            &mut session,
            &mut all_actions,
            0.05,
            vec![
                egui::Event::PointerMoved(name_pos),
                egui::Event::PointerButton {
                    pos: name_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: name_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );

        assert!(session.undo.can_undo());
        let persist_before = all_actions.len();
        for (i, ch) in ["P", "a", "t", "r", "o", "l"].iter().enumerate() {
            run_inspector(
                &mut session,
                &mut all_actions,
                0.10 + i as f64 * 0.02,
                vec![egui::Event::Text((*ch).to_owned())],
            );
        }
        assert_eq!(
            all_actions.len(),
            persist_before,
            "typing in action name must not emit PersistAndSync per keystroke"
        );
        assert!(session.map_actions_ui.pending_edit.is_some());

        let outside = egui::Pos2::new(850.0, 480.0);
        run_inspector(
            &mut session,
            &mut all_actions,
            0.40,
            vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(session.map_actions_ui.pending_edit.is_none());
        let persist_count = all_actions
            .iter()
            .filter(|a| matches!(a, MeshUiAction::PersistAndSync { .. }))
            .count();
        assert_eq!(
            persist_count, 1,
            "unfocusing after multi-keystroke edit must commit exactly 1 undo/PersistAndSync"
        );
    }

    fn find_ak_node_rect(
        out: &egui::FullOutput,
        predicate: impl Fn(&egui::accesskit::Node) -> bool,
    ) -> Option<egui::Rect> {
        let update = out.platform_output.accesskit_update.as_ref()?;
        update.nodes.iter().find_map(|(_, node)| {
            if !predicate(node) {
                return None;
            }
            let b = node.bounds()?;
            Some(egui::Rect::from_min_max(
                egui::Pos2::new(b.x0 as f32, b.y0 as f32),
                egui::Pos2::new(b.x1 as f32, b.y1 as f32),
            ))
        })
    }

    fn pointer_click_sequence<S>(
        run: &impl Fn(&mut S, f64, Vec<egui::Event>) -> egui::FullOutput,
        state: &mut S,
        t: &mut f64,
        pos: egui::Pos2,
    ) -> egui::FullOutput {
        *t += 0.03;
        let _ = run(
            state,
            *t,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        *t += 0.03;
        let _ = run(
            state,
            *t,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        *t += 0.03;
        run(state, *t, Vec::new())
    }

    #[test]
    fn action_type_filter_combobox_stays_open_does_not_click_through_and_selects() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 700.0));
        let mut session = make_session_with_markers();
        let mut init_actions = Vec::new();
        session.map_actions_add_new(&mut init_actions);
        let initial_flags = session.editable.map_actions.actions[0].flags;
        let project = PluginProject::new_empty();
        let mesh_key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));
        let mut state = (session, Vec::<MeshUiAction>::new());
        let mut t = 0.0;

        let run = |st: &mut (MeshEditorSession, Vec<MeshUiAction>),
                   time: f64,
                   events: Vec<egui::Event>|
         -> egui::FullOutput {
            let cache = st.0.map_actions_ui.ensure_cache(&st.0.editable.map_actions);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Window::new("Map Actions")
                        .fixed_pos([40.0, 40.0])
                        .fixed_size([720.0, 480.0])
                        .show(ui.ctx(), |ui| {
                            st.0.render_selected_action_inspector(
                                ui, mesh_key, 0, &cache, &project, None, false, &mut st.1,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            out
        };

        let _ = run(&mut state, t, Vec::new());
        t += 0.03;
        let out = run(&mut state, t, Vec::new());

        let combo_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("none — Container")
        })
        .expect("Type ComboBox rect");
        let cb_active_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::CheckBox && n.label() == Some("Initially Active")
        })
        .expect("Initially Active checkbox rect");
        let cb_once_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::CheckBox && n.label() == Some("Activates Only Once")
        })
        .expect("Activates Only Once checkbox rect");

        let out = pointer_click_sequence(&run, &mut state, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));

        let filter_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::TextInput && n.placeholder() == Some("Filter type or 4CC...")
        })
        .expect("filter TextEdit rect inside open Type popup");

        let overlap = filter_rect.intersect(cb_once_rect);
        let overlap_active = filter_rect.intersect(cb_active_rect);
        let click_pos = if overlap.is_positive() {
            overlap.center()
        } else if overlap_active.is_positive() {
            overlap_active.center()
        } else {
            filter_rect.center()
        };

        let _ = pointer_click_sequence(&run, &mut state, &mut t, click_pos);
        assert!(
            egui::Popup::is_any_open(&ctx),
            "clicking filter TextEdit must keep Type popup open"
        );
        assert!(
            ctx.memory(|m| m.focused().is_some()),
            "filter TextEdit must have keyboard focus after click"
        );
        assert_eq!(
            state.0.editable.map_actions.actions[0].flags, initial_flags,
            "clicking filter TextEdit must not toggle underlying checkboxes"
        );

        t += 0.03;
        let _ = run(&mut state, t, vec![egui::Event::Text("mov".to_owned())]);
        assert_eq!(state.0.map_actions_ui.action_type_filter, "mov");
        assert!(egui::Popup::is_any_open(&ctx));

        t += 0.03;
        let _ = run(
            &mut state,
            t,
            vec![
                egui::Event::Key {
                    key: egui::Key::ArrowLeft,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::ArrowRight,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Text("e".to_owned()),
            ],
        );
        assert_eq!(state.0.map_actions_ui.action_type_filter, "move");
        assert!(egui::Popup::is_any_open(&ctx));

        t += 0.03;
        let out = run(&mut state, t, Vec::new());
        let move_item_rect = find_ak_node_rect(&out, |n| n.label() == Some("move — Move"))
            .expect("filtered 'move — Move' item");
        assert!(
            find_ak_node_rect(&out, |n| n.label() == Some("atta — Attack")).is_none(),
            "non-matching items must be filtered out"
        );

        let _ = pointer_click_sequence(&run, &mut state, &mut t, move_item_rect.center());
        assert_eq!(
            state.0.editable.map_actions.actions[0].tag,
            fcc_u32(b"move")
        );
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "selecting an action type must close the popup"
        );
        assert_eq!(state.0.editable.map_actions.actions[0].flags, initial_flags);

        let _ = pointer_click_sequence(&run, &mut state, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let _ = pointer_click_sequence(&run, &mut state, &mut t, egui::Pos2::new(900.0, 650.0));
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "clicking outside the popup must close it"
        );
    }

    #[test]
    fn action_ref_filter_combobox_stays_open_filters_and_closes_on_select_or_outside() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 700.0));
        let mut session = make_session_with_markers();
        let mut init_actions = Vec::new();
        session.map_actions_add_new(&mut init_actions);
        session.map_actions_add_new(&mut init_actions);
        set_action_name(&mut session.editable.map_actions.actions[0], "Trigger List");
        set_action_name(&mut session.editable.map_actions.actions[1], "Ambush Squad");
        session.editable.map_actions.actions[1].tag = fcc_u32(b"atta");
        session.editable.map_actions.actions[0]
            .parameters
            .push(default_parameter(3, FourCC(*b"acos")));
        session.map_actions_ui.bump_revision();

        let project = PluginProject::new_empty();
        let mesh_key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));
        let mut state = (session, Vec::<MeshUiAction>::new());
        let mut t = 0.0;

        let run = |st: &mut (MeshEditorSession, Vec<MeshUiAction>),
                   time: f64,
                   events: Vec<egui::Event>|
         -> egui::FullOutput {
            let cache = st.0.map_actions_ui.ensure_cache(&st.0.editable.map_actions);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    st.0.render_selected_action_inspector(
                        ui, mesh_key, 0, &cache, &project, None, false, &mut st.1,
                    );
                },
            );
            out.textures_delta.clear();
            out
        };

        let _ = run(&mut state, t, Vec::new());
        t += 0.03;
        let out = run(&mut state, t, Vec::new());

        let combo_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("+ Add Action Ref...")
        })
        .expect("Add Action Ref ComboBox rect");

        let out = pointer_click_sequence(&run, &mut state, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));

        let filter_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::TextInput && n.placeholder() == Some("Filter actions...")
        })
        .expect("action ref filter TextEdit rect");

        let _ = pointer_click_sequence(&run, &mut state, &mut t, filter_rect.center());
        assert!(
            egui::Popup::is_any_open(&ctx),
            "clicking action ref filter must keep popup open"
        );

        t += 0.03;
        let _ = run(&mut state, t, vec![egui::Event::Text("ambush".to_owned())]);
        t += 0.03;
        let out = run(&mut state, t, Vec::new());
        assert!(egui::Popup::is_any_open(&ctx));

        let item_rect = find_ak_node_rect(&out, |n| n.label() == Some("[2] Ambush Squad ('atta')"))
            .expect("filtered Ambush Squad action ref item");
        assert!(
            find_ak_node_rect(&out, |n| { n.label() == Some("[1] Trigger List ('none')") })
                .is_none(),
            "non-matching actions must be filtered out"
        );

        let _ = pointer_click_sequence(&run, &mut state, &mut t, item_rect.center());
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "clicking an action ref item must close the popup"
        );
        let acos = state.0.editable.map_actions.actions[0]
            .parameters
            .iter()
            .find(|p| p.name == FourCC(*b"acos"))
            .expect("acos parameter");
        assert_eq!(acos.values, vec![2]);

        let _ = pointer_click_sequence(&run, &mut state, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let _ = pointer_click_sequence(&run, &mut state, &mut t, egui::Pos2::new(900.0, 650.0));
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn formation_label_maps_all_canonical_ids_and_custom_fallback() {
        let expected = [
            (0, "0 — Short Line"),
            (1, "1 — Long Line"),
            (2, "2 — Loose Line"),
            (3, "3 — Staggered Line"),
            (4, "4 — Tight Box"),
            (5, "5 — Rabble"),
            (6, "6 — Shallow Encirclement"),
            (7, "7 — Deep Encirclement"),
            (8, "8 — Vanguard"),
            (9, "9 — Circle"),
        ];
        assert_eq!(KNOWN_FORMATIONS.len(), expected.len());
        for (id, text) in expected {
            assert_eq!(formation_label(id), text);
        }
        assert_eq!(formation_label(-1), "-1 — Custom");
        assert_eq!(formation_label(10), "10 — Custom");
        assert_eq!(formation_label(99), "99 — Custom");
    }

    #[test]
    fn formation_param_renders_named_selector_for_form_and_grfo() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 700.0));
        let mut session = make_session_with_markers();
        let mut init_actions = Vec::new();
        session.map_actions_add_new(&mut init_actions);
        session.editable.map_actions.actions[0].tag = fcc_u32(b"move");
        session.editable.map_actions.actions[0]
            .parameters
            .push(default_parameter(5, FourCC(*b"form")));
        session.editable.map_actions.actions[0]
            .parameters
            .push(default_parameter(5, FourCC(*b"grfo")));
        session.editable.map_actions.actions[0]
            .parameters
            .push(default_parameter(5, FourCC(*b"coun")));
        session.map_actions_ui.bump_revision();

        let project = PluginProject::new_empty();
        let mesh_key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));
        let mut state = (session, Vec::<MeshUiAction>::new());
        let mut t = 0.0;

        let run = |st: &mut (MeshEditorSession, Vec<MeshUiAction>),
                   time: f64,
                   events: Vec<egui::Event>|
         -> egui::FullOutput {
            let cache = st.0.map_actions_ui.ensure_cache(&st.0.editable.map_actions);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    st.0.render_selected_action_inspector(
                        ui, mesh_key, 0, &cache, &project, None, false, &mut st.1,
                    );
                },
            );
            out.textures_delta.clear();
            out
        };

        let _ = run(&mut state, t, Vec::new());
        t += 0.03;
        let out = run(&mut state, t, Vec::new());

        let mut formation_combos: Vec<egui::Rect> = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit update")
            .nodes
            .iter()
            .filter_map(|(_, n)| {
                if n.role() == egui::Role::ComboBox && n.value() == Some("0 — Short Line") {
                    let b = n.bounds()?;
                    Some(egui::Rect::from_min_max(
                        egui::Pos2::new(b.x0 as f32, b.y0 as f32),
                        egui::Pos2::new(b.x1 as f32, b.y1 as f32),
                    ))
                } else {
                    None
                }
            })
            .collect();
        formation_combos.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        assert_eq!(
            formation_combos.len(),
            2,
            "both 'form' and 'grfo' must render formation ComboBoxes, while 'coun' must not"
        );

        let out = pointer_click_sequence(&run, &mut state, &mut t, formation_combos[0].center());
        assert!(egui::Popup::is_any_open(&ctx));
        let vanguard_rect = find_ak_node_rect(&out, |n| n.label() == Some("8 — Vanguard"))
            .expect("Vanguard option in form dropdown");
        let _ = pointer_click_sequence(&run, &mut state, &mut t, vanguard_rect.center());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(
            state.0.editable.map_actions.actions[0].parameters[1].values,
            vec![8]
        );
        assert!(state.1.iter().any(|a| matches!(
            a,
            MeshUiAction::PersistAndSync { status, .. } if status == "Edit Formation Parameter"
        )));

        let out = pointer_click_sequence(&run, &mut state, &mut t, formation_combos[1].center());
        assert!(egui::Popup::is_any_open(&ctx));
        let shallow_rect =
            find_ak_node_rect(&out, |n| n.label() == Some("6 — Shallow Encirclement"))
                .expect("Shallow Encirclement option in grfo dropdown");
        let _ = pointer_click_sequence(&run, &mut state, &mut t, shallow_rect.center());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(
            state.0.editable.map_actions.actions[0].parameters[2].values,
            vec![6]
        );
    }
}
