use std::collections::HashSet;

use egui::RichText;
use mandrake_common::FourCC;
use mandrake_tag::map_action::MapActionParameter;

use crate::catalog::{TagCatalog, TagKey};
use crate::defaults::validate_fourcc_input;
use crate::mesh_editor::{MeshEditorSession, MeshUiAction};
use crate::mesh_header_editor::render_tag_picker;
use crate::project::PluginProject;
use crate::theme::BallisticPalette;

use super::model::{
    MapActionsCache, action_id_to_param_value, add_default_element, angle_deg_to_raw,
    angle_raw_to_deg, append_selected_marker_pos_to_param, append_selected_markers_to_param,
    decode_string_param, encode_string_param, format_action_tag_code, format_fourcc_editable,
    format_marker_entry_label, formation_label, param_value_to_action_id, parameter_marker_type,
    parameter_tag_group, remove_element_at, resolve_marker_labels_batch,
};
use super::presets::KNOWN_FORMATIONS;
use super::{FIXED_SCALE, MapActionsPointPick, WORLD_UNITS_SCALE};

const FORMATION_TOOLTIP: &str = "Myth III formations:\n\
0 — Short Line\n\
1 — Long Line\n\
2 — Loose Line\n\
3 — Staggered Line\n\
4 — Tight Box\n\
5 — Rabble\n\
6 — Shallow Encirclement\n\
7 — Deep Encirclement\n\
8 — Vanguard\n\
9 — Circle\n\
Other values fall back to Short Line.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FourccEditBuffer {
    draft: String,
    model_synced: String,
}

pub(super) enum FourccEditCommit {
    NoneValue,
    Code(FourCC),
}

pub(super) fn render_fourcc_text_edit(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    model_text: &str,
    width: f32,
    hint: Option<&str>,
    allow_none: bool,
    read_only: bool,
) -> (egui::Response, Option<FourccEditCommit>) {
    let widget_id = ui.make_persistent_id(id_salt);
    let buf_id = widget_id.with("draft_buf");
    let was_focused = ui.ctx().memory(|m| m.has_focus(widget_id));
    let existing = ui
        .ctx()
        .data_mut(|d| d.get_temp::<FourccEditBuffer>(buf_id));
    let mut text = match existing {
        Some(buf) if was_focused && buf.model_synced == model_text => buf.draft,
        _ => model_text.to_owned(),
    };
    let mut edit = egui::TextEdit::singleline(&mut text)
        .id(widget_id)
        .desired_width(width)
        .char_limit(4);
    if let Some(h) = hint {
        edit = edit.hint_text(h);
    }
    let resp = ui.add_enabled(!read_only, edit);
    let mut commit = None;
    let mut synced = model_text.to_owned();
    if resp.changed() {
        if allow_none && text.eq_ignore_ascii_case("none") {
            commit = Some(FourccEditCommit::NoneValue);
            synced = "none".to_owned();
        } else if let Ok(fcc) = validate_fourcc_input(&text) {
            commit = Some(FourccEditCommit::Code(fcc));
            synced = if allow_none {
                format_action_tag_code(u32::from_be_bytes(fcc.0))
            } else {
                format_fourcc_editable(fcc)
            };
        }
    }
    if resp.has_focus() {
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                buf_id,
                FourccEditBuffer {
                    draft: text,
                    model_synced: synced,
                },
            );
        });
    } else {
        ui.ctx()
            .data_mut(|d| d.remove_temp::<FourccEditBuffer>(buf_id));
    }
    (resp, commit)
}

fn render_scalar_param_list(
    ui: &mut egui::Ui,
    param: &mut MapActionParameter,
    is_read_only: bool,
    allow_remove_last: bool,
    type_name: &str,
    add_hover: Option<&str>,
    mut render_elem: impl FnMut(&mut egui::Ui, usize, &mut i32) -> bool,
) -> Option<String> {
    let mut changed_label = None;
    let num_vals = param.values.len();
    let mut remove_idx = None;
    ui.horizontal_wrapped(|ui| {
        for (ei, val) in param.values.iter_mut().enumerate() {
            if render_elem(ui, ei, val) {
                changed_label = Some(format!("Edit {type_name} Parameter"));
            }
            if !is_read_only
                && (allow_remove_last || num_vals > 1)
                && ui.small_button("x").clicked()
            {
                remove_idx = Some(ei);
            }
        }
        let mut add_resp = ui.add_enabled(!is_read_only, egui::Button::new("+").small());
        if let Some(hover) = add_hover {
            add_resp = add_resp.on_hover_text(hover);
        }
        if add_resp.clicked() {
            add_default_element(param);
            changed_label = Some(format!("Add {type_name} Element"));
        }
    });
    if let Some(ei) = remove_idx {
        remove_element_at(param, ei);
        changed_label = Some(format!("Remove {type_name} Element"));
    }
    changed_label
}

impl MeshEditorSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_parameter_values(
        &mut self,
        ui: &mut egui::Ui,
        mesh_key: TagKey,
        action_idx: usize,
        param_idx: usize,
        cache: &MapActionsCache,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        is_read_only: bool,
        jump_to_action_id: &mut Option<u16>,
        select_markers_in_3d: &mut Option<(i16, Vec<i32>)>,
        actions: &mut Vec<MeshUiAction>,
    ) -> Option<String> {
        let palette = BallisticPalette::for_ui(ui);
        let p_kind = self.editable.map_actions.actions[action_idx].parameters[param_idx].kind;
        let action_id = self.editable.map_actions.actions[action_idx].identifier;
        let mut changed_label: Option<String> = None;

        match p_kind {
            0 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                changed_label = render_scalar_param_list(
                    ui,
                    param,
                    is_read_only,
                    false,
                    "Flag",
                    Some("Add flag element"),
                    |ui, ei, val| {
                        let mut flag_on = *val != 0;
                        if ui
                            .add_enabled(
                                !is_read_only,
                                egui::Checkbox::new(&mut flag_on, format!("#{ei}")),
                            )
                            .changed()
                        {
                            *val = i32::from(flag_on);
                            true
                        } else {
                            false
                        }
                    },
                );
            }
            1 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                let mut text = decode_string_param(param);
                if ui
                    .add_enabled(
                        !is_read_only,
                        egui::TextEdit::singleline(&mut text)
                            .desired_width(f32::INFINITY)
                            .hint_text("MacRoman text..."),
                    )
                    .changed()
                {
                    encode_string_param(param, &text);
                    changed_label = Some("Edit String Parameter".to_owned());
                }
            }
            2 | 15 | 16 | 17 | 19 | 20 | 21 => {
                let preferred_ty = parameter_marker_type(p_kind);
                let has_selected_markers = !self.selected_markers.is_empty();
                let mut use_selected = false;
                let mut add_marker_id: Option<i16> = None;
                let mut add_manual = false;

                let current_values = self.editable.map_actions.actions[action_idx].parameters
                    [param_idx]
                    .values
                    .clone();
                let has_matching_marker =
                    self.editable.mesh.markers.iter().any(|m| {
                        m.marker_id != 0 && preferred_ty.is_none_or(|ty| m.marker_type == ty)
                    });

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !is_read_only && has_selected_markers,
                            egui::Button::new("+ Use Selected Markers").small(),
                        )
                        .clicked()
                    {
                        use_selected = true;
                    }
                    if ui
                        .add_enabled(
                            !current_values.is_empty(),
                            egui::Button::new("Select in 3D").small(),
                        )
                        .clicked()
                    {
                        *select_markers_in_3d = Some((p_kind, current_values.clone()));
                    }
                    if !is_read_only && has_matching_marker {
                        egui::ComboBox::from_id_salt((
                            "ma_add_marker",
                            mesh_key.id.0,
                            action_idx,
                            param_idx,
                        ))
                        .selected_text("+ From Mesh...")
                        .width(145.0)
                        .show_ui(ui, |ui| {
                            let mut available_markers: Vec<(i16, String)> = Vec::new();
                            let mut seen_ids = HashSet::new();
                            for m in &self.editable.mesh.markers {
                                if m.marker_id == 0 || !seen_ids.insert(m.marker_id) {
                                    continue;
                                }
                                if preferred_ty.is_some_and(|ty| m.marker_type != ty) {
                                    continue;
                                }
                                let desc =
                                    format_marker_entry_label(&self.editable, m, project, catalog);
                                available_markers.push((m.marker_id, desc));
                            }
                            available_markers.sort_by_key(|(id, _)| *id);
                            egui::ScrollArea::vertical()
                                .max_height(200.0)
                                .show(ui, |ui| {
                                    for (mid, desc) in &available_markers {
                                        if ui
                                            .selectable_label(false, format!("[{mid}] {desc}"))
                                            .clicked()
                                        {
                                            add_marker_id = Some(*mid);
                                        }
                                    }
                                });
                        });
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("+ ID").small())
                        .clicked()
                    {
                        add_manual = true;
                    }
                });

                let resolved_labels = resolve_marker_labels_batch(
                    &self.editable,
                    p_kind,
                    &current_values,
                    project,
                    catalog,
                );
                let mut remove_idx = None;
                let mut edited_vals = current_values;
                let mut val_edited = false;
                for (ei, val) in edited_vals.iter_mut().enumerate() {
                    let mut mid = *val as i16;
                    let resolved = resolved_labels.get(&mid);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!is_read_only, egui::DragValue::new(&mut mid))
                            .changed()
                        {
                            *val = i32::from(mid);
                            val_edited = true;
                        }
                        match resolved {
                            Some(info) => {
                                ui.label(RichText::new(info).small().color(palette.secondary_text));
                            }
                            None => {
                                ui.label(
                                    RichText::new("(not placed on mesh)")
                                        .small()
                                        .color(palette.muted_text),
                                );
                            }
                        }
                        if !is_read_only && ui.small_button("x").clicked() {
                            remove_idx = Some(ei);
                        }
                    });
                }

                if val_edited {
                    self.editable.map_actions.actions[action_idx].parameters[param_idx].values =
                        edited_vals;
                    changed_label = Some("Edit Marker Reference".to_owned());
                }
                if let Some(ei) = remove_idx {
                    remove_element_at(
                        &mut self.editable.map_actions.actions[action_idx].parameters[param_idx],
                        ei,
                    );
                    changed_label = Some("Remove Marker Reference".to_owned());
                }
                if let Some(mid) = add_marker_id {
                    let p =
                        &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                    if p.count < 0 {
                        p.count = 0;
                        p.values.clear();
                    }
                    let v = i32::from(mid);
                    if !p.values.contains(&v) {
                        p.values.push(v);
                        p.count = p.values.len().min(i16::MAX as usize) as i16;
                        changed_label = Some(format!("Add Marker #{mid}"));
                    }
                }
                if add_manual {
                    add_default_element(
                        &mut self.editable.map_actions.actions[action_idx].parameters[param_idx],
                    );
                    changed_label = Some("Add Marker ID".to_owned());
                }
                if use_selected {
                    let selected_copy = self.selected_markers.clone();
                    let mut param_copy =
                        self.editable.map_actions.actions[action_idx].parameters[param_idx].clone();
                    let (added, skipped_zero) = append_selected_markers_to_param(
                        &self.editable,
                        &selected_copy,
                        &mut param_copy,
                    );
                    if added > 0 {
                        self.editable.map_actions.actions[action_idx].parameters[param_idx] =
                            param_copy;
                        changed_label = Some(format!("Added {added} selected marker(s)"));
                    } else if skipped_zero > 0 {
                        actions.push(MeshUiAction::StatusMessage(format!(
                            "Skipped {skipped_zero} selected marker(s) with marker_id 0"
                        )));
                    } else {
                        actions.push(MeshUiAction::StatusMessage(
                            "Selected marker(s) are already in this parameter".to_owned(),
                        ));
                    }
                }
            }
            3 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                let mut remove_idx = None;
                let mut add_ref: Option<u16> = None;

                if !is_read_only {
                    ui.horizontal_wrapped(|ui| {
                        let filter_id = ui.make_persistent_id((
                            "ma_action_ref_filter",
                            mesh_key.id.0,
                            action_id,
                            param_idx,
                        ));
                        let mut ref_filter = ui
                            .ctx()
                            .data_mut(|d| d.get_temp::<String>(filter_id).unwrap_or_default());
                        egui::ComboBox::from_id_salt((
                            "ma_add_action_ref",
                            mesh_key.id.0,
                            action_id,
                            param_idx,
                        ))
                        .selected_text("+ Add Action Ref...")
                        .width(190.0)
                        .height(260.0)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show_ui(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut ref_filter)
                                    .hint_text("Filter actions...")
                                    .desired_width(175.0),
                            );
                            let q = ref_filter.trim().to_ascii_lowercase();
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .max_height(200.0)
                                .show(ui, |ui| {
                                    for entry in &cache.summaries {
                                        if !q.is_empty()
                                            && !entry.name_lower.contains(&q)
                                            && !entry.code_lower.contains(&q)
                                            && !entry.id_str.contains(&q)
                                        {
                                            continue;
                                        }
                                        let display = if entry.name.is_empty() {
                                            format!("[{}] (unnamed) ('{}')", entry.id, entry.code)
                                        } else {
                                            format!(
                                                "[{}] {} ('{}')",
                                                entry.id, entry.name, entry.code
                                            )
                                        };
                                        if ui.selectable_label(false, display).clicked() {
                                            add_ref = Some(entry.id);
                                            ui.close();
                                        }
                                    }
                                });
                        });
                        ui.ctx().data_mut(|d| d.insert_temp(filter_id, ref_filter));

                        if ui.small_button("+ Manual").clicked() {
                            add_default_element(param);
                            changed_label = Some("Add Action Reference".to_owned());
                        }
                    });
                }

                for (ei, val) in param.values.iter_mut().enumerate() {
                    let mut ref_id = param_value_to_action_id(*val);
                    let resolved = cache
                        .id_to_summary_idx
                        .get(&ref_id)
                        .and_then(|&s_idx| cache.summaries.get(s_idx))
                        .map(|entry| {
                            if entry.name.is_empty() {
                                format!("(unnamed) ('{}')", entry.code)
                            } else {
                                format!("{} ('{}')", entry.name, entry.code)
                            }
                        });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!is_read_only, egui::DragValue::new(&mut ref_id))
                            .changed()
                        {
                            *val = action_id_to_param_value(ref_id);
                            changed_label = Some("Edit Action Reference".to_owned());
                        }
                        match resolved {
                            Some(desc) => {
                                ui.label(RichText::new(desc).small().color(palette.secondary_text));
                                if ui.small_button("Jump").clicked() {
                                    *jump_to_action_id = Some(ref_id);
                                }
                            }
                            None => {
                                ui.label(
                                    RichText::new("(missing action)")
                                        .small()
                                        .color(palette.status_warn_text),
                                );
                            }
                        }
                        if !is_read_only && ui.small_button("x").clicked() {
                            remove_idx = Some(ei);
                        }
                    });
                }

                if let Some(id) = add_ref {
                    if param.count < 0 {
                        param.count = 0;
                        param.values.clear();
                    }
                    param.values.push(action_id_to_param_value(id));
                    param.count = param.values.len().min(i16::MAX as usize) as i16;
                    changed_label = Some(format!("Add Action Ref #{id}"));
                }
                if let Some(ei) = remove_idx {
                    remove_element_at(param, ei);
                    changed_label = Some("Remove Action Reference".to_owned());
                }
            }
            4 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                changed_label = render_scalar_param_list(
                    ui,
                    param,
                    is_read_only,
                    true,
                    "Angle",
                    None,
                    |ui, _, val| {
                        let mut deg = angle_raw_to_deg(*val);
                        if ui
                            .add_enabled(
                                !is_read_only,
                                egui::DragValue::new(&mut deg)
                                    .speed(1.0)
                                    .range(-360.0..=720.0)
                                    .suffix("°"),
                            )
                            .changed()
                        {
                            *val = angle_deg_to_raw(deg);
                            true
                        } else {
                            false
                        }
                    },
                );
            }
            5 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                if matches!(&param.name.0, b"form" | b"grfo") {
                    changed_label = render_scalar_param_list(
                        ui,
                        param,
                        is_read_only,
                        true,
                        "Formation",
                        None,
                        |ui, ei, val| {
                            let mut elem_changed = false;
                            let selected = formation_label(*val);
                            ui.add_enabled_ui(!is_read_only, |ui| {
                                let combo = egui::ComboBox::from_id_salt((
                                    "ma_formation_combo",
                                    mesh_key.id.0,
                                    action_id,
                                    param_idx,
                                    ei,
                                ))
                                .selected_text(&selected)
                                .width(198.0)
                                .height(310.0)
                                .show_ui(ui, |ui| {
                                    for &(id, name) in KNOWN_FORMATIONS {
                                        let label = format!("{id} — {name}");
                                        if ui.selectable_label(*val == id, label).clicked()
                                            && *val != id
                                        {
                                            *val = id;
                                            elem_changed = true;
                                        }
                                    }
                                });
                                combo
                                    .response
                                    .on_hover_text(FORMATION_TOOLTIP)
                                    .on_disabled_hover_text(FORMATION_TOOLTIP);
                            });
                            let drag = ui
                                .add_enabled(!is_read_only, egui::DragValue::new(val).speed(1.0))
                                .on_hover_text(FORMATION_TOOLTIP)
                                .on_disabled_hover_text(FORMATION_TOOLTIP);
                            if drag.changed() {
                                elem_changed = true;
                            }
                            elem_changed
                        },
                    );
                } else {
                    changed_label = render_scalar_param_list(
                        ui,
                        param,
                        is_read_only,
                        true,
                        "Integer",
                        None,
                        |ui, _, val| {
                            ui.add_enabled(!is_read_only, egui::DragValue::new(val).speed(1.0))
                                .changed()
                        },
                    );
                }
            }
            6 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                changed_label = render_scalar_param_list(
                    ui,
                    param,
                    is_read_only,
                    true,
                    "Distance",
                    None,
                    |ui, _, val| {
                        let mut wu = *val as f32 / WORLD_UNITS_SCALE;
                        if ui
                            .add_enabled(
                                !is_read_only,
                                egui::DragValue::new(&mut wu).speed(0.1).suffix(" wu"),
                            )
                            .changed()
                        {
                            *val = (wu * WORLD_UNITS_SCALE).round() as i32;
                            true
                        } else {
                            false
                        }
                    },
                );
            }
            7 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                changed_label = render_scalar_param_list(
                    ui,
                    param,
                    is_read_only,
                    true,
                    "Field",
                    None,
                    |ui, ei, val| {
                        let code_model = format_action_tag_code(*val as u32);
                        let (_, code_commit) = render_fourcc_text_edit(
                            ui,
                            (
                                "ma_kind7_field_4cc",
                                mesh_key.id.0,
                                action_id,
                                param_idx,
                                ei,
                            ),
                            &code_model,
                            50.0,
                            None,
                            true,
                            is_read_only,
                        );
                        match code_commit {
                            Some(FourccEditCommit::NoneValue) => {
                                let next = u32::MAX as i32;
                                if *val != next {
                                    *val = next;
                                    return true;
                                }
                            }
                            Some(FourccEditCommit::Code(fcc)) => {
                                let next = u32::from_be_bytes(fcc.0) as i32;
                                if *val != next {
                                    *val = next;
                                    return true;
                                }
                            }
                            None => {}
                        }
                        false
                    },
                );
            }
            8 => {
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                changed_label = render_scalar_param_list(
                    ui,
                    param,
                    is_read_only,
                    true,
                    "Fixed",
                    None,
                    |ui, _, val| {
                        let mut f = *val as f32 / FIXED_SCALE;
                        if ui
                            .add_enabled(!is_read_only, egui::DragValue::new(&mut f).speed(0.05))
                            .changed()
                        {
                            *val = (f * FIXED_SCALE).round() as i32;
                            true
                        } else {
                            false
                        }
                    },
                );
            }
            9..=12 | 22 => {
                let group = parameter_tag_group(p_kind).unwrap_or(FourCC(*b"proj"));
                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                let mut remove_idx = None;
                for (ei, val) in param.values.iter_mut().enumerate() {
                    let raw_u32 = *val as u32;
                    let mut opt_fcc = if raw_u32 == u32::MAX || raw_u32 == 0 {
                        None
                    } else {
                        Some(FourCC(raw_u32.to_be_bytes()))
                    };
                    let salt = format!("ma_tag_{}_{}_{}_{}", mesh_key.id, action_id, param_idx, ei);
                    ui.horizontal_wrapped(|ui| {
                        if render_tag_picker(
                            ui,
                            &salt,
                            &format!("#{ei}"),
                            &mut opt_fcc,
                            &[group],
                            project,
                            catalog,
                            is_read_only,
                        ) {
                            *val =
                                opt_fcc.map_or(u32::MAX as i32, |f| u32::from_be_bytes(f.0) as i32);
                            changed_label = Some("Edit Tag Parameter".to_owned());
                        }
                        if !is_read_only && ui.small_button("x").clicked() {
                            remove_idx = Some(ei);
                        }
                    });
                }
                if ui
                    .add_enabled(!is_read_only, egui::Button::new("+ Add Tag").small())
                    .clicked()
                {
                    add_default_element(param);
                    changed_label = Some("Add Tag Element".to_owned());
                }
                if let Some(ei) = remove_idx {
                    remove_element_at(param, ei);
                    changed_label = Some("Remove Tag Element".to_owned());
                }
            }
            13 | 14 | 18 => {
                let has_selected_markers = !self.selected_markers.is_empty();
                let picking_this = self
                    .map_actions_ui
                    .pending_point_pick
                    .is_some_and(|pk| pk.action_idx == action_idx && pk.param_idx == param_idx);
                let mut use_marker_pos = false;
                let mut add_elem = false;
                let mut remove_idx = None;

                ui.horizontal_wrapped(|ui| {
                    let pick_label = if picking_this {
                        "Cancel Pick"
                    } else if p_kind == 14 {
                        "Pick Rect on Map"
                    } else {
                        "Pick on Map"
                    };
                    if ui
                        .add_enabled(
                            !is_read_only,
                            egui::Button::selectable(picking_this, pick_label).small(),
                        )
                        .clicked()
                    {
                        if picking_this {
                            self.map_actions_ui.pending_point_pick = None;
                        } else {
                            self.map_actions_ui.pending_point_pick = Some(MapActionsPointPick {
                                action_idx,
                                param_idx,
                                elem_idx: None,
                                rect_corner: 0,
                                kind: p_kind,
                            });
                        }
                    }
                    if ui
                        .add_enabled(
                            !is_read_only && has_selected_markers,
                            egui::Button::new("+ Selected Marker Pos").small(),
                        )
                        .clicked()
                    {
                        use_marker_pos = true;
                    }
                    if ui
                        .add_enabled(!is_read_only, egui::Button::new("+ Add").small())
                        .clicked()
                    {
                        add_elem = true;
                    }
                });

                let param =
                    &mut self.editable.map_actions.actions[action_idx].parameters[param_idx];
                let scalars = MapActionParameter::scalars_per_element(p_kind);
                let n_elems = param.values.len() / scalars.max(1);
                for ei in 0..n_elems {
                    let base = ei * scalars;
                    let is_picking_elem =
                        self.map_actions_ui.pending_point_pick.is_some_and(|pk| {
                            pk.action_idx == action_idx
                                && pk.param_idx == param_idx
                                && pk.elem_idx == Some(ei)
                        });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("#{ei}"))
                                .small()
                                .color(palette.muted_text),
                        );
                        let labels: &[&str] = match p_kind {
                            13 => &["X", "Y"],
                            18 => &["X", "Y", "Z"],
                            14 => &["X0", "Y0", "X1", "Y1"],
                            _ => &[],
                        };
                        for (c_idx, &axis_lbl) in labels.iter().enumerate() {
                            ui.label(RichText::new(axis_lbl).small());
                            let mut wu = param.values[base + c_idx] as f32 / WORLD_UNITS_SCALE;
                            if ui
                                .add_enabled(
                                    !is_read_only,
                                    egui::DragValue::new(&mut wu).speed(0.1),
                                )
                                .changed()
                            {
                                param.values[base + c_idx] =
                                    (wu * WORLD_UNITS_SCALE).round() as i32;
                                changed_label = Some("Edit World Coordinate".to_owned());
                            }
                        }
                        if !is_read_only {
                            if ui
                                .add(egui::Button::selectable(is_picking_elem, "Pick").small())
                                .on_hover_text("Click 3D terrain to set this coordinate")
                                .clicked()
                            {
                                self.map_actions_ui.pending_point_pick = if is_picking_elem {
                                    None
                                } else {
                                    Some(MapActionsPointPick {
                                        action_idx,
                                        param_idx,
                                        elem_idx: Some(ei),
                                        rect_corner: 0,
                                        kind: p_kind,
                                    })
                                };
                            }
                            if ui.small_button("x").clicked() {
                                remove_idx = Some(ei);
                            }
                        }
                    });
                }

                if let Some(ei) = remove_idx {
                    remove_element_at(param, ei);
                    self.map_actions_ui.pending_point_pick = None;
                    changed_label = Some("Remove Coordinate".to_owned());
                }
                if add_elem {
                    add_default_element(param);
                    changed_label = Some("Add Coordinate".to_owned());
                }
                if use_marker_pos {
                    let selected_copy = self.selected_markers.clone();
                    let mut param_copy =
                        self.editable.map_actions.actions[action_idx].parameters[param_idx].clone();
                    let added = append_selected_marker_pos_to_param(
                        &self.editable,
                        &selected_copy,
                        &mut param_copy,
                    );
                    if added > 0 {
                        self.editable.map_actions.actions[action_idx].parameters[param_idx] =
                            param_copy;
                        changed_label = Some(format!("Added {added} coordinate(s) from marker(s)"));
                    }
                }
            }
            _ => {
                ui.label(
                    RichText::new(format!("Unsupported parameter kind {p_kind}"))
                        .small()
                        .color(palette.status_warn_text),
                );
            }
        }

        changed_label
    }
}
