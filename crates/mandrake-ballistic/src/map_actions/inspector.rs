use std::time::Instant;

use egui::{CornerRadius, Margin, RichText, Stroke};
use mandrake_common::FourCC;

use crate::catalog::{TagCatalog, TagKey};
use crate::defaults::validate_fourcc_input;
use crate::map_script::{
    MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE, MAP_ACTION_FLAG_INITIALLY_ACTIVE,
    MAP_ACTION_FLAG_NO_INITIAL_DELAY, MAP_ACTION_FLAG_ONLY_INITIAL_DELAY, parameter_kind_keyword,
};
use crate::mesh_edit::MeshEditTool;
use crate::mesh_editor::{MeshEditorSession, MeshUiAction};
use crate::project::PluginProject;
use crate::theme::BallisticPalette;

use super::model::{
    MapActionsCache, action_display_name, action_type_display, deactivates_label,
    default_parameter, find_mesh_marker_indices_for_param, format_action_tag_code,
    format_fourcc_editable, parameter_kind_label, set_action_name,
};
use super::param_widgets::{FourccEditCommit, render_fourcc_text_edit};
use super::presets::{
    CHAINING_PARAM_PRESETS, DEACTIVATES_OPTIONS, KNOWN_ACTION_TYPES, action_type_presets,
};
use super::{
    ACTION_KNOWN_FLAG_MASK, PendingMapActionsEdit, SCRIPT_DEBOUNCE_DELAY,
    SCRIPT_DEBOUNCE_THRESHOLD, TICKS_PER_SECOND,
};

impl MeshEditorSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_selected_action_inspector(
        &mut self,
        ui: &mut egui::Ui,
        mesh_key: TagKey,
        sel_idx: usize,
        cache: &MapActionsCache,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        is_read_only: bool,
        actions: &mut Vec<MeshUiAction>,
    ) {
        let palette = BallisticPalette::for_ui(ui);
        let before_action =
            (!is_read_only).then(|| self.editable.map_actions.actions[sel_idx].clone());
        let mut edit_label: Option<String> = None;
        let mut jump_to_action_id: Option<u16> = None;
        let mut select_markers_in_3d: Option<(i16, Vec<i32>)> = None;

        let scroll_h = ui.available_height().max(60.0);
        let content_w = (ui.available_width() - 14.0).max(160.0);
        egui::ScrollArea::vertical()
            .id_salt(("map_action_inspector_scroll", mesh_key.id.0))
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(content_w);
                ui.set_max_width(content_w);
                egui::Frame::new()
                    .fill(palette.card_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        let card_w = (content_w - 18.0).max(140.0);
                        ui.set_width(card_w);
                        ui.set_max_width(card_w);
                        let act = &mut self.editable.map_actions.actions[sel_idx];

                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Name:").small().strong());
                            let mut name_text = action_display_name(act);
                            let name_resp = ui.add_enabled(
                                !is_read_only,
                                egui::TextEdit::singleline(&mut name_text)
                                    .hint_text("(unnamed action)")
                                    .desired_width(180.0f32.min((card_w - 140.0).max(100.0))),
                            );
                            if name_resp.changed() {
                                set_action_name(act, &name_text);
                                edit_label = Some("Rename Map Action".to_owned());
                            }

                            ui.separator();
                            ui.label(RichText::new("ID:").small().strong());
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut act.identifier).range(0..=u16::MAX),
                                )
                                .changed()
                            {
                                edit_label = Some("Edit Action ID".to_owned());
                            }
                            if act.identifier == 0 {
                                ui.label(
                                    RichText::new("ID 0 (free slot)")
                                        .small()
                                        .color(palette.status_warn_text),
                                );
                            } else if cache.dup_ids.contains(&act.identifier) {
                                ui.label(
                                    RichText::new("Duplicate ID!")
                                        .small()
                                        .strong()
                                        .color(palette.status_warn_text),
                                );
                            }
                        });

                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Type:").small().strong());
                            let current_type_str = action_type_display(act.tag);
                            ui.add_enabled_ui(!is_read_only, |ui| {
                                egui::ComboBox::from_id_salt((
                                    "ma_action_type_combo",
                                    mesh_key.id.0,
                                    sel_idx,
                                ))
                                .selected_text(&current_type_str)
                                .width(156.0)
                                .height(280.0)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show_ui(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.map_actions_ui.action_type_filter,
                                        )
                                        .hint_text("Filter type or 4CC...")
                                        .desired_width(175.0),
                                    );
                                    let q = self
                                        .map_actions_ui
                                        .action_type_filter
                                        .trim()
                                        .to_ascii_lowercase();
                                    ui.separator();
                                    egui::ScrollArea::vertical()
                                        .max_height(220.0)
                                        .show(ui, |ui| {
                                            for item in KNOWN_ACTION_TYPES {
                                                if !q.is_empty()
                                                    && !item.code.contains(&q)
                                                    && !item.label.to_ascii_lowercase().contains(&q)
                                                {
                                                    continue;
                                                }
                                                let row = format!("{} — {}", item.code, item.label);
                                                if ui
                                                    .selectable_label(act.tag == item.tag, row)
                                                    .clicked()
                                                {
                                                    if act.tag != item.tag {
                                                        act.tag = item.tag;
                                                        edit_label =
                                                            Some("Change Action Type".to_owned());
                                                    }
                                                    ui.close();
                                                }
                                            }
                                        });
                                });

                                let custom_model = format_action_tag_code(act.tag);
                                let (code_resp, code_commit) = render_fourcc_text_edit(
                                    ui,
                                    ("ma_action_tag_4cc", mesh_key.id.0, sel_idx, act.identifier),
                                    &custom_model,
                                    48.0,
                                    Some("4CC"),
                                    true,
                                    is_read_only,
                                );
                                code_resp.on_hover_text("Custom 4CC action type (or 'none')");
                                match code_commit {
                                    Some(FourccEditCommit::NoneValue) => {
                                        if act.tag != u32::MAX {
                                            act.tag = u32::MAX;
                                            edit_label = Some("Change Action Type".to_owned());
                                        }
                                    }
                                    Some(FourccEditCommit::Code(fcc)) => {
                                        let next = u32::from_be_bytes(fcc.0);
                                        if act.tag != next {
                                            act.tag = next;
                                            edit_label = Some("Change Action Type".to_owned());
                                        }
                                    }
                                    None => {}
                                }
                            });

                            ui.separator();
                            ui.label(RichText::new("Deactivates:").small().strong());
                            ui.add_enabled_ui(!is_read_only, |ui| {
                                egui::ComboBox::from_id_salt((
                                    "ma_deactivates_combo",
                                    mesh_key.id.0,
                                    sel_idx,
                                ))
                                .selected_text(deactivates_label(act.kind))
                                .width(126.0)
                                .show_ui(ui, |ui| {
                                    for &(val, label) in DEACTIVATES_OPTIONS {
                                        if ui.selectable_label(act.kind == val, label).clicked()
                                            && act.kind != val
                                        {
                                            act.kind = val;
                                            edit_label =
                                                Some("Change Deactivation Mode".to_owned());
                                        }
                                    }
                                });
                            });
                        });

                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.add_enabled_ui(!is_read_only, |ui| {
                                for &(bit, label) in &[
                                    (MAP_ACTION_FLAG_INITIALLY_ACTIVE, "Initially Active"),
                                    (MAP_ACTION_FLAG_ACTIVATES_ONLY_ONCE, "Activates Only Once"),
                                    (MAP_ACTION_FLAG_NO_INITIAL_DELAY, "No Initial Delay"),
                                    (MAP_ACTION_FLAG_ONLY_INITIAL_DELAY, "Only Initial Delay"),
                                ] {
                                    let mut on = (act.flags & bit) != 0;
                                    if ui.checkbox(&mut on, label).changed() {
                                        if on {
                                            act.flags |= bit;
                                        } else {
                                            act.flags &= !bit;
                                        }
                                        edit_label = Some("Toggle Action Flag".to_owned());
                                    }
                                }
                            });
                            let extra_bits = act.flags & !ACTION_KNOWN_FLAG_MASK;
                            if extra_bits != 0 {
                                ui.label(
                                    RichText::new(format!("Extra flags: {extra_bits:#x}"))
                                        .small()
                                        .monospace()
                                        .color(palette.muted_text),
                                );
                            }
                        });

                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Delay:").small().strong());
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut act.delay).speed(1.0),
                                )
                                .changed()
                            {
                                edit_label = Some("Edit Action Delay".to_owned());
                            }
                            ui.label(
                                RichText::new(format!(
                                    "({:.2}s)",
                                    act.delay as f32 / TICKS_PER_SECOND
                                ))
                                .small()
                                .color(palette.muted_text),
                            );

                            ui.separator();
                            ui.label(RichText::new("Range:").small().strong());
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut act.delay_range).speed(1.0),
                                )
                                .changed()
                            {
                                edit_label = Some("Edit Action Delay Range".to_owned());
                            }
                            ui.label(
                                RichText::new(format!(
                                    "({:.2}s)",
                                    act.delay_range as f32 / TICKS_PER_SECOND
                                ))
                                .small()
                                .color(palette.muted_text),
                            );

                            ui.separator();
                            ui.label(RichText::new("Trigger Time:").small().strong());
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut act.time).speed(1.0),
                                )
                                .changed()
                            {
                                edit_label = Some("Edit Action Trigger Time".to_owned());
                            }

                            ui.separator();
                            ui.label(RichText::new("Indent:").small().strong());
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut act.field_1c).range(0..=16),
                                )
                                .changed()
                            {
                                edit_label = Some("Edit Action Indent".to_owned());
                            }
                        });
                    });

                ui.add_space(6.0);

                let act_tag = self.editable.map_actions.actions[sel_idx].tag;
                let param_count = self.editable.map_actions.actions[sel_idx].parameters.len();
                let mut add_param_req: Option<(i16, FourCC)> = None;

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("Parameters ({param_count})")).strong());
                    ui.add_enabled_ui(!is_read_only, |ui| {
                        ui.menu_button("+ Add Parameter", |ui| {
                            let presets = action_type_presets(act_tag);
                            ui.label(
                                RichText::new(format!(
                                    "Presets for '{}'",
                                    format_action_tag_code(act_tag)
                                ))
                                .small()
                                .strong()
                                .color(palette.secondary_text),
                            );
                            for preset in presets {
                                let kw = parameter_kind_keyword(preset.kind).unwrap_or("?");
                                let fcc = FourCC(preset.field);
                                let text = format!("'{fcc}'  ({kw}) — {}", preset.label);
                                if ui.button(text).clicked() {
                                    add_param_req = Some((preset.kind, fcc));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            ui.menu_button("Chaining & Lifecycle", |ui| {
                                for preset in CHAINING_PARAM_PRESETS {
                                    let fcc = FourCC(preset.field);
                                    let text = format!("'{fcc}' — {}", preset.label);
                                    if ui.button(text).clicked() {
                                        add_param_req = Some((preset.kind, fcc));
                                        ui.close();
                                    }
                                }
                            });
                            ui.menu_button("By Type (0..=22)", |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(260.0)
                                    .show(ui, |ui| {
                                        for k in 0..=22i16 {
                                            let kw = parameter_kind_keyword(k).unwrap_or("?");
                                            let text = format!(
                                                "{k:2}: {kw} — {}",
                                                parameter_kind_label(k)
                                            );
                                            if ui.button(text).clicked() {
                                                add_param_req = Some((k, FourCC(*b"para")));
                                                ui.close();
                                            }
                                        }
                                    });
                            });
                        });

                        if ui
                            .selectable_label(self.map_actions_ui.custom_param_open, "+ Custom...")
                            .clicked()
                        {
                            self.map_actions_ui.custom_param_open =
                                !self.map_actions_ui.custom_param_open;
                        }
                    });
                });

                if !is_read_only && self.map_actions_ui.custom_param_open {
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(palette.card_bg)
                        .stroke(Stroke::new(1.0, palette.card_border))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Kind:").small());
                                egui::ComboBox::from_id_salt(("ma_custom_kind", mesh_key.id.0))
                                    .selected_text(format!(
                                        "{}: {}",
                                        self.map_actions_ui.custom_param_kind,
                                        parameter_kind_label(self.map_actions_ui.custom_param_kind)
                                    ))
                                    .width(185.0)
                                    .show_ui(ui, |ui| {
                                        for k in 0..=22i16 {
                                            let label = format!(
                                                "{k}: {} ({})",
                                                parameter_kind_keyword(k).unwrap_or("?"),
                                                parameter_kind_label(k)
                                            );
                                            ui.selectable_value(
                                                &mut self.map_actions_ui.custom_param_kind,
                                                k,
                                                label,
                                            );
                                        }
                                    });
                                ui.label(RichText::new("Field 4CC:").small());
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.map_actions_ui.custom_param_field,
                                    )
                                    .desired_width(52.0)
                                    .char_limit(4)
                                    .hint_text("para"),
                                );
                                let valid_fcc =
                                    validate_fourcc_input(&self.map_actions_ui.custom_param_field);
                                if ui
                                    .add_enabled(
                                        valid_fcc.is_ok(),
                                        egui::Button::new("Add").small(),
                                    )
                                    .clicked()
                                    && let Ok(fcc) = valid_fcc
                                {
                                    add_param_req =
                                        Some((self.map_actions_ui.custom_param_kind, fcc));
                                    self.map_actions_ui.custom_param_open = false;
                                }
                            });
                        });
                }

                if let Some((kind, field)) = add_param_req {
                    self.editable.map_actions.actions[sel_idx]
                        .parameters
                        .push(default_parameter(kind, field));
                    edit_label = Some(format!("Add Parameter '{field}'"));
                }

                ui.add_space(4.0);

                let mut move_param: Option<(usize, isize)> = None;
                let mut delete_param: Option<usize> = None;
                let total_params = self.editable.map_actions.actions[sel_idx].parameters.len();

                if total_params == 0 {
                    ui.label(
                        RichText::new("No parameters on this action. Use '+ Add Parameter' above.")
                            .small()
                            .color(palette.muted_text),
                    );
                }

                for p_idx in 0..total_params {
                    ui.push_id(("ma_param_row", sel_idx, p_idx), |ui| {
                        egui::Frame::new()
                            .fill(palette.card_bg)
                            .stroke(Stroke::new(1.0, palette.card_border))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::same(6))
                            .show(ui, |ui| {
                                let pcard_w = (content_w - 14.0).max(140.0);
                                ui.set_width(pcard_w);
                                ui.set_max_width(pcard_w);
                                let (p_kind, p_name, p_count) = {
                                    let p = &self.editable.map_actions.actions[sel_idx].parameters
                                        [p_idx];
                                    (p.kind, p.name, p.count)
                                };
                                let kw = parameter_kind_keyword(p_kind).unwrap_or("unknown");

                                ui.horizontal_wrapped(|ui| {
                                    egui::Frame::new()
                                        .fill(palette.meta_badge_bg)
                                        .corner_radius(CornerRadius::same(3))
                                        .inner_margin(Margin::symmetric(5, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(kw)
                                                    .small()
                                                    .monospace()
                                                    .color(palette.meta_badge_text),
                                            )
                                            .on_hover_text(format!(
                                                "Kind {p_kind}: {}",
                                                parameter_kind_label(p_kind)
                                            ));
                                        });

                                    let field_model = format_fourcc_editable(p_name);
                                    let action_id =
                                        self.editable.map_actions.actions[sel_idx].identifier;
                                    let (_, field_commit) = render_fourcc_text_edit(
                                        ui,
                                        ("ma_param_field_4cc", mesh_key.id.0, action_id, p_idx),
                                        &field_model,
                                        48.0,
                                        None,
                                        false,
                                        is_read_only,
                                    );
                                    if let Some(FourccEditCommit::Code(fcc)) = field_commit
                                        && self.editable.map_actions.actions[sel_idx].parameters
                                            [p_idx]
                                            .name
                                            != fcc
                                    {
                                        self.editable.map_actions.actions[sel_idx].parameters
                                            [p_idx]
                                            .name = fcc;
                                        edit_label = Some("Rename Parameter Field".to_owned());
                                    }

                                    if p_count < 0 {
                                        ui.label(
                                            RichText::new(format!("empty({p_count})"))
                                                .small()
                                                .color(palette.muted_text),
                                        );
                                        if ui
                                            .add_enabled(
                                                !is_read_only,
                                                egui::Button::new("Init List").small(),
                                            )
                                            .clicked()
                                        {
                                            let p = &mut self.editable.map_actions.actions[sel_idx]
                                                .parameters[p_idx];
                                            p.count = 0;
                                            p.values.clear();
                                            edit_label = Some("Initialize Parameter".to_owned());
                                        }
                                    } else {
                                        ui.label(
                                            RichText::new(format!("[{p_count}]"))
                                                .small()
                                                .color(palette.muted_text),
                                        );
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 3.0;
                                            if ui
                                                .add_enabled(
                                                    !is_read_only,
                                                    egui::Button::new("Del").small(),
                                                )
                                                .clicked()
                                            {
                                                delete_param = Some(p_idx);
                                            }
                                            if ui
                                                .add_enabled(
                                                    !is_read_only && p_idx + 1 < total_params,
                                                    egui::Button::new("Down").small(),
                                                )
                                                .clicked()
                                            {
                                                move_param = Some((p_idx, 1));
                                            }
                                            if ui
                                                .add_enabled(
                                                    !is_read_only && p_idx > 0,
                                                    egui::Button::new("Up").small(),
                                                )
                                                .clicked()
                                            {
                                                move_param = Some((p_idx, -1));
                                            }
                                        },
                                    );
                                });

                                ui.add_space(3.0);

                                let param_changed = self.render_parameter_values(
                                    ui,
                                    mesh_key,
                                    sel_idx,
                                    p_idx,
                                    cache,
                                    project,
                                    catalog,
                                    is_read_only,
                                    &mut jump_to_action_id,
                                    &mut select_markers_in_3d,
                                    actions,
                                );
                                if let Some(lbl) = param_changed {
                                    edit_label = Some(lbl);
                                }
                            });
                    });
                    ui.add_space(4.0);
                }

                if let Some((idx, delta)) = move_param {
                    let target = (idx as isize + delta) as usize;
                    if target < self.editable.map_actions.actions[sel_idx].parameters.len() {
                        self.editable.map_actions.actions[sel_idx]
                            .parameters
                            .swap(idx, target);
                        edit_label = Some("Reorder Parameter".to_owned());
                    }
                }
                if let Some(idx) = delete_param
                    && idx < self.editable.map_actions.actions[sel_idx].parameters.len()
                {
                    let removed = self.editable.map_actions.actions[sel_idx]
                        .parameters
                        .remove(idx);
                    self.map_actions_ui.pending_point_pick = None;
                    edit_label = Some(format!("Delete Parameter '{}'", removed.name));
                }
            });

        let continuous_id =
            crate::tag_editors::gameplay_editors::active_continuous_widget_id(ui.ctx());
        let drag_stopped_id = ui.ctx().drag_stopped_id();
        if let Some(label) = edit_label {
            self.map_actions_ui.bump_revision();
            let make_before_snapshot = |current: &mandrake_tag::map_action::MeshMapActions| {
                let mut snap = current.clone();
                if let Some(prev_act) = before_action.as_ref() {
                    snap.actions[sel_idx] = prev_act.clone();
                }
                snap
            };
            if let Some(wid) = continuous_id {
                let same_widget = self
                    .map_actions_ui
                    .pending_edit
                    .as_ref()
                    .is_some_and(|p| p.widget_id == wid);
                if !same_widget {
                    let before_snapshot = make_before_snapshot(&self.editable.map_actions);
                    if let Some(prev) = self.map_actions_ui.pending_edit.take() {
                        self.commit_map_actions_edit_range(
                            prev.label,
                            prev.before,
                            before_snapshot.clone(),
                            actions,
                        );
                    }
                    self.map_actions_ui.pending_edit = Some(PendingMapActionsEdit {
                        widget_id: wid,
                        label,
                        before: before_snapshot,
                    });
                }
            } else if let Some(prev) = self.map_actions_ui.pending_edit.take() {
                if drag_stopped_id == Some(prev.widget_id) {
                    self.commit_map_actions_edit(prev.label, prev.before, actions);
                } else {
                    let before_snapshot = make_before_snapshot(&self.editable.map_actions);
                    self.commit_map_actions_edit_range(
                        prev.label,
                        prev.before,
                        before_snapshot.clone(),
                        actions,
                    );
                    self.commit_map_actions_edit(label, before_snapshot, actions);
                }
            } else {
                let before_snapshot = make_before_snapshot(&self.editable.map_actions);
                self.commit_map_actions_edit(label, before_snapshot, actions);
            }
        } else if self
            .map_actions_ui
            .pending_edit
            .as_ref()
            .is_some_and(|p| continuous_id != Some(p.widget_id))
        {
            self.flush_pending_map_actions_edit(actions);
        }

        if let Some(target_id) = jump_to_action_id {
            if let Some(&target_idx) = cache.id_to_summary_idx.get(&target_id)
                && target_idx < self.editable.map_actions.actions.len()
            {
                self.map_actions_ui.selected_action = Some(target_idx);
                actions.push(MeshUiAction::StatusMessage(format!(
                    "Jumped to Action #{target_id}"
                )));
            } else {
                actions.push(MeshUiAction::StatusMessage(format!(
                    "Action #{target_id} not found on mesh"
                )));
            }
        }

        if let Some((kind, vals)) = select_markers_in_3d {
            let found = find_mesh_marker_indices_for_param(&self.editable, kind, &vals);
            let n = found.len();
            self.selected_markers = found;
            self.tool = MeshEditTool::BandMarkers;
            actions.push(MeshUiAction::StatusMessage(format!(
                "Selected {n} referenced marker(s) in 3D viewport"
            )));
        }
    }

    pub(super) fn render_script_tab(
        &mut self,
        ui: &mut egui::Ui,
        is_read_only: bool,
        actions: &mut Vec<MeshUiAction>,
    ) {
        let palette = BallisticPalette::for_ui(ui);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !is_read_only && self.script_error.is_none(),
                    egui::Button::new("Apply to Mesh").small(),
                )
                .clicked()
            {
                self.map_actions_ui.script_validate_at = None;
                match self.apply_script_to_mesh() {
                    Ok(scope) => {
                        self.map_actions_ui.bump_revision();
                        self.ensure_selected_action_valid();
                        actions.push(MeshUiAction::PersistAndSync {
                            scope,
                            status: format!(
                                "Applied {} map action(s) to mesh",
                                self.script_action_count
                            ),
                        });
                    }
                    Err(err) => {
                        actions.push(MeshUiAction::StatusMessage(format!(
                            "Script compile error: {err}"
                        )));
                    }
                }
            }
            if ui.small_button("Reload from Mesh").clicked() {
                self.map_actions_ui.script_validate_at = None;
                self.reload_script_from_mesh();
            }
            if ui.small_button("Validate").clicked() {
                self.map_actions_ui.script_validate_at = None;
                self.validate_script();
            }
            ui.separator();
            if let Some(err) = &self.script_error {
                ui.label(
                    RichText::new(format!("Error: {err}"))
                        .small()
                        .color(palette.status_error_text),
                );
            } else {
                let dirty_tag = if self.script_dirty {
                    " (unapplied edits)"
                } else {
                    ""
                };
                let color = if self.script_dirty {
                    palette.status_warn_text
                } else {
                    palette.status_ok_text
                };
                ui.label(
                    RichText::new(format!(
                        "Valid: {} action(s){dirty_tag}",
                        self.script_action_count
                    ))
                    .small()
                    .color(color),
                );
            }
        });
        ui.add_space(4.0);
        let max_h = ui.available_height().max(80.0);
        egui::ScrollArea::vertical()
            .id_salt("map_actions_script_scroll")
            .max_height(max_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let edit = egui::TextEdit::multiline(&mut self.script_text)
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .desired_rows(12);
                let resp = ui.add_enabled(!is_read_only, edit);
                if resp.changed() {
                    self.script_dirty = true;
                    if self.script_text.len() <= SCRIPT_DEBOUNCE_THRESHOLD {
                        self.map_actions_ui.script_validate_at = None;
                        self.validate_script();
                    } else {
                        self.map_actions_ui.script_validate_at =
                            Some(Instant::now() + SCRIPT_DEBOUNCE_DELAY);
                        ui.ctx().request_repaint_after(SCRIPT_DEBOUNCE_DELAY);
                    }
                } else if resp.lost_focus() && self.map_actions_ui.script_validate_at.is_some() {
                    self.map_actions_ui.script_validate_at = None;
                    self.validate_script();
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use mandrake_common::FourCC;
    use mandrake_tag::m3::M3EditableMesh;

    use crate::catalog::TagKey;
    use crate::mesh_editor::{MeshEditorSession, MeshUiAction};
    use crate::project::PluginProject;

    use super::super::presets::fcc_u32;

    fn make_session_with_action(tag: u32, kind: i16) -> MeshEditorSession {
        let editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
        let bytes = editable.to_bytes().expect("serialize base mesh");
        let mut session = MeshEditorSession::from_bytes(&bytes).expect("create session");
        let mut init_actions = Vec::new();
        session.map_actions_add_new(&mut init_actions);
        session.editable.map_actions.actions[0].tag = tag;
        session.editable.map_actions.actions[0].kind = kind;
        session.map_actions_ui.bump_revision();
        session
    }

    fn find_ak_node_rect(
        out: &egui::FullOutput,
        pred: impl Fn(&egui::accesskit::Node) -> bool,
    ) -> Option<egui::Rect> {
        let update = out.platform_output.accesskit_update.as_ref()?;
        update.nodes.iter().find_map(|(_, node)| {
            if !pred(node) {
                return None;
            }
            let b = node.bounds()?;
            Some(egui::Rect::from_min_max(
                egui::Pos2::new(b.x0 as f32, b.y0 as f32),
                egui::Pos2::new(b.x1 as f32, b.y1 as f32),
            ))
        })
    }

    #[test]
    fn action_type_and_deactivates_noop_reselection_skips_undo_commit() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 700.0));
        let session = make_session_with_action(fcc_u32(b"atta"), 2);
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

        let click = |st: &mut (MeshEditorSession, Vec<MeshUiAction>),
                     t: &mut f64,
                     pos: egui::Pos2|
         -> egui::FullOutput {
            *t += 0.03;
            let _ = run(
                st,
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
                st,
                *t,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            *t += 0.03;
            run(st, *t, Vec::new())
        };

        let _ = run(&mut state, t, Vec::new());
        t += 0.03;
        let out = run(&mut state, t, Vec::new());

        let type_combo_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("atta — Attack")
        })
        .expect("Action Type ComboBox rect");
        let deact_combo_rect = find_ak_node_rect(&out, |n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("On Success (2)")
        })
        .expect("Deactivates ComboBox rect");

        state.1.clear();
        let out = click(&mut state, &mut t, type_combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let attack_item_rect = find_ak_node_rect(&out, |n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("atta — Attack")
        })
        .expect("Attack option in action type dropdown");
        let _ = click(&mut state, &mut t, attack_item_rect.center());
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "re-selecting current action type must still close popup"
        );
        assert!(
            state.1.is_empty(),
            "re-selecting current action type must not commit an undo entry"
        );
        assert_eq!(
            state.0.editable.map_actions.actions[0].tag,
            fcc_u32(b"atta")
        );

        let out = click(&mut state, &mut t, type_combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let assa_item_rect = find_ak_node_rect(&out, |n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("assa — Assassinate")
        })
        .expect("Assassinate option in action type dropdown");
        let _ = click(&mut state, &mut t, assa_item_rect.center());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(
            state.0.editable.map_actions.actions[0].tag,
            fcc_u32(b"assa")
        );
        assert!(state.1.iter().any(|a| matches!(
            a,
            MeshUiAction::PersistAndSync { status, .. } if status == "Change Action Type"
        )));

        state.1.clear();
        let out = click(&mut state, &mut t, deact_combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let on_success_rect = find_ak_node_rect(&out, |n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("On Success (2)")
        })
        .expect("On Success option in deactivates dropdown");
        let _ = click(&mut state, &mut t, on_success_rect.center());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(
            state.1.is_empty(),
            "re-selecting current deactivation mode must not commit an undo entry"
        );

        let out = click(&mut state, &mut t, deact_combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let never_rect = find_ak_node_rect(&out, |n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("Never (3)")
        })
        .expect("Never option in deactivates dropdown");
        let _ = click(&mut state, &mut t, never_rect.center());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(state.0.editable.map_actions.actions[0].kind, 3);
        assert!(state.1.iter().any(|a| matches!(
            a,
            MeshUiAction::PersistAndSync { status, .. } if status == "Change Deactivation Mode"
        )));
    }
}
