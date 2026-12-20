use mandrake_common::FourCC;
use mandrake_tag::object::{
    OBJECT_FLAG_FOLLOWS_GROUND, OBJECT_FLAG_NO_OBJECT_COLLISIONS, OBJECT_FLAG_SELECTION_FRAME,
    OBJECT_FLAG_VITALITY_BAR,
};
use mandrake_tag::projectile::{
    PROJECTILE_FLAG_DETONATES_AT_CREATION, PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
};
use mandrake_tag::scenery::SceneryTag;
use mandrake_tag::unit::{MONSTER_FLAG_FLYING, MONSTER_FLAG_SPEED_DECIDES_IMPASSABLE};

use crate::catalog::TagKey;

use super::{M2TagEditorKind, M2TagEditorSession};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct M2TagEditorUiOutcome {
    pub dirty_now: bool,
    pub open_tag: Option<TagKey>,
}

pub fn render_m2_tag_editor_ui(
    ui: &mut egui::Ui,
    session: &mut M2TagEditorSession,
    read_only: bool,
) -> M2TagEditorUiOutcome {
    let mut outcome = M2TagEditorUiOutcome::default();
    let before = session.state.clone();

    if let M2TagEditorKind::Monster(mons) = &session.state
        && let Some(obj_id) = mons.object_tag
    {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Open Object Tag (obje)")
                .on_hover_text("Vitality, scale, and physics live in the linked Object Tag (obje)")
                .clicked()
            {
                outcome.open_tag = Some(TagKey::new(FourCC(*b"obje"), obj_id));
            }
            ui.label(
                egui::RichText::new(format!("Vitality & scale live in obje:{obj_id}")).small(),
            );
        });
        ui.add_space(4.0);
    }

    ui.add_enabled_ui(!read_only, |ui| match &mut session.state {
        M2TagEditorKind::Mesh(m) => {
            egui::Grid::new("m2_edit_mesh_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    fourcc_row(ui, "Landscape (.256)", &mut m.landscape_tag);
                    fourcc_row(ui, "Media (medi)", &mut m.media_tag);
                    opt_fourcc_row(ui, "String List (stli)", &mut m.string_list_tag);
                    opt_fourcc_row(ui, "Overhead (.256)", &mut m.overhead_tag);
                    opt_fourcc_row(ui, "Ambient Sound (amso)", &mut m.ambient_sound_tag);
                    opt_fourcc_row(ui, "Next Mesh", &mut m.next_mesh_id);

                    ui.label("Mesh Flags");
                    let mut flags_hex = format!("{:#010x}", m.flags);
                    if ui.text_edit_singleline(&mut flags_hex).changed()
                        && let Some(parsed) = flags_hex
                            .strip_prefix("0x")
                            .and_then(|h| u32::from_str_radix(h, 16).ok())
                    {
                        m.flags = parsed;
                    }
                    ui.end_row();

                    ui.label("Reverb Preset");
                    ui.add(egui::DragValue::new(&mut m.reverb).range(0..=25));
                    ui.end_row();

                    ui.label("Engine Fog Density");
                    ui.add(
                        egui::DragValue::new(&mut m.fog_density)
                            .speed(0.00001)
                            .range(0.0..=0.05),
                    );
                    ui.end_row();

                    ui.label("Engine Fog Color");
                    let mut rgb = m.fog_color.map(|c| f32::from(c) / 65535.0);
                    if ui.color_edit_button_rgb(&mut rgb).changed() {
                        m.fog_color = rgb.map(|c| (c.clamp(0.0, 1.0) * 65535.0).round() as u16);
                    }
                    ui.end_row();

                    ui.label("Shading Dark / Light Wt");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut m.dark_weight));
                        ui.add(egui::DragValue::new(&mut m.light_weight));
                    });
                    ui.end_row();
                });
            if !m.markers.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Markers ({})", m.markers.len())).strong(),
                    );
                    let mut idx_val = session.selected_marker.map_or(-1i32, |i| i as i32);
                    let max_idx = (m.markers.len() as i32) - 1;
                    if ui
                        .add(
                            egui::DragValue::new(&mut idx_val)
                                .prefix("Selected #")
                                .range(-1..=max_idx),
                        )
                        .changed()
                    {
                        session.selected_marker = usize::try_from(idx_val).ok();
                    }
                });
                if let Some(sel_idx) = session.selected_marker
                    && let Some(mk) = m.markers.get_mut(sel_idx)
                {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!(
                            "Selected Marker #{sel_idx} (id={}, type={})",
                            mk.marker_id as u16, mk.marker_type
                        ))
                        .strong(),
                    );
                    egui::Grid::new("m2_edit_marker_sel")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label("Marker ID");
                            let mut id_u16 = mk.marker_id as u16;
                            if ui.add(egui::DragValue::new(&mut id_u16)).changed() {
                                mk.marker_id = id_u16 as i16;
                            }
                            ui.end_row();
                            ui.label("World X / Y / Z (wu)");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut mk.x).speed(64.0));
                                ui.add(egui::DragValue::new(&mut mk.y).speed(64.0));
                                ui.add(egui::DragValue::new(&mut mk.z).speed(32.0));
                            });
                            ui.end_row();
                            ui.label("Yaw / Pitch");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut mk.yaw).speed(128.0));
                                ui.add(egui::DragValue::new(&mut mk.pitch).speed(128.0));
                            });
                            ui.end_row();
                            ui.label("Difficulty Flags");
                            ui.add(egui::DragValue::new(&mut mk.difficulty_flags));
                            ui.end_row();
                        });
                }
            }
        }
        M2TagEditorKind::Monster(mons) => {
            egui::Grid::new("m2_edit_mons_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    fourcc_row(
                        ui,
                        "Collection Reference (core)",
                        &mut mons.animation_collection,
                    );
                    ui.label("Movement Speed");
                    ui.add(egui::DragValue::new(&mut mons.speed).speed(1.0));
                    ui.end_row();
                    ui.label("Turn Rate");
                    ui.add(egui::DragValue::new(&mut mons.turn_rate).speed(16.0));
                    ui.end_row();
                    ui.label("Pathfinding Radius");
                    ui.add(egui::DragValue::new(&mut mons.pathfinding_radius).speed(1.0));
                    ui.end_row();
                    ui.label("Alert / Engage / Vision");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut mons.alert_radius)
                                .prefix("alert ")
                                .speed(16.0),
                        );
                        ui.add(
                            egui::DragValue::new(&mut mons.engage_distance)
                                .prefix("engage ")
                                .speed(16.0),
                        );
                        ui.add(
                            egui::DragValue::new(&mut mons.vision)
                                .prefix("vision ")
                                .speed(16.0),
                        );
                    });
                    ui.end_row();
                    ui.label("Standing / Moving Seq");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut mons.standing_sequence));
                        ui.add(egui::DragValue::new(&mut mons.moving_sequence));
                    });
                    ui.end_row();
                    opt_fourcc_row(ui, "Object Tag (obje)", &mut mons.object_tag);
                    ui.label("Primary Attack (proj)");
                    if mons.attack_count > 0 {
                        opt_fourcc_widget(ui, &mut mons.primary_projectile);
                    } else {
                        let mut empty = String::new();
                        ui.add_enabled(
                            false,
                            egui::TextEdit::singleline(&mut empty)
                                .desired_width(64.0)
                                .hint_text("0 attacks"),
                        );
                    }
                    ui.end_row();
                    opt_fourcc_row(ui, "Impact Group (prgr)", &mut mons.impact_group);
                    ui.label("Flags");
                    ui.vertical(|ui| {
                        flag_checkbox_u32(ui, &mut mons.flags, MONSTER_FLAG_FLYING, "Flying");
                        flag_checkbox_u32(
                            ui,
                            &mut mons.flags,
                            MONSTER_FLAG_SPEED_DECIDES_IMPASSABLE,
                            "Speed Decides Impassable",
                        );
                    });
                    ui.end_row();
                });
        }
        M2TagEditorKind::Unit(u) => {
            egui::Grid::new("m2_edit_unit_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    fourcc_row(ui, "Monster Tag (mons)", &mut u.monster_tag_id);
                    fourcc_row(ui, "Collection Reference (core)", &mut u.collection_ref_tag);
                });
        }
        M2TagEditorKind::Projectile(p) => {
            egui::Grid::new("m2_edit_proj_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    opt_fourcc_row(ui, "Collection Reference (core)", &mut p.collection);
                    opt_fourcc_row(ui, "Detonation Group (prgr)", &mut p.detonation_group);
                    opt_fourcc_row(ui, "Object Tag (obje)", &mut p.object);
                    ui.label("Speed / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut p.speed));
                        ui.add(egui::DragValue::new(&mut p.speed_delta));
                    });
                    ui.end_row();
                    ui.label("Velocity Error");
                    ui.add(egui::DragValue::new(&mut p.velocity_error));
                    ui.end_row();
                    ui.label("Lifetime / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut p.lifetime));
                        ui.add(egui::DragValue::new(&mut p.lifetime_delta));
                    });
                    ui.end_row();
                    ui.label("Damage Type / Base / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut p.damage_type));
                        ui.add(egui::DragValue::new(&mut p.damage_lower_bound));
                        ui.add(egui::DragValue::new(&mut p.damage_delta));
                    });
                    ui.end_row();
                    ui.label("Radius Base / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut p.radius_lower_bound));
                        ui.add(egui::DragValue::new(&mut p.radius_delta));
                    });
                    ui.end_row();
                    ui.label("Flags");
                    ui.vertical(|ui| {
                        flag_checkbox_u32(
                            ui,
                            &mut p.flags,
                            PROJECTILE_FLAG_DETONATES_AT_CREATION,
                            "Detonates at Creation",
                        );
                        flag_checkbox_u32(
                            ui,
                            &mut p.flags,
                            PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
                            "Detonates Without Target",
                        );
                    });
                    ui.end_row();
                });
        }
        M2TagEditorKind::Object(o) => {
            egui::Grid::new("m2_edit_obje_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Vitality / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut o.vitality));
                        ui.add(egui::DragValue::new(&mut o.vitality_delta));
                    });
                    ui.end_row();
                    ui.label("Scale / Delta");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut o.scale));
                        ui.add(egui::DragValue::new(&mut o.scale_delta));
                    });
                    ui.end_row();
                    ui.label("Gravity / Elasticity / Term Vel");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut o.gravity));
                        ui.add(egui::DragValue::new(&mut o.elasticity));
                        ui.add(egui::DragValue::new(&mut o.terminal_velocity));
                    });
                    ui.end_row();
                    ui.label("Flags");
                    ui.vertical(|ui| {
                        flag_checkbox_u16(
                            ui,
                            &mut o.flags,
                            OBJECT_FLAG_SELECTION_FRAME,
                            "Selection Frame",
                        );
                        flag_checkbox_u16(
                            ui,
                            &mut o.flags,
                            OBJECT_FLAG_VITALITY_BAR,
                            "Vitality Bar",
                        );
                        flag_checkbox_u16(
                            ui,
                            &mut o.flags,
                            OBJECT_FLAG_FOLLOWS_GROUND,
                            "Follows Ground",
                        );
                        flag_checkbox_u16(
                            ui,
                            &mut o.flags,
                            OBJECT_FLAG_NO_OBJECT_COLLISIONS,
                            "No Object Collisions",
                        );
                    });
                    ui.end_row();
                });
        }
        M2TagEditorKind::Scenery(s) => {
            egui::Grid::new("m2_edit_scen_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    fourcc_row(ui, "Collection Reference (core)", &mut s.collection_tag);
                    opt_fourcc_row(ui, "Object Tag (obje)", &mut s.object_tag);
                    opt_fourcc_row(ui, "Detonation Proj (proj)", &mut s.projectile_tag);
                    ui.label("Sequence / Destroyed Seq");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut s.sequence_index));
                        ui.add(egui::DragValue::new(&mut s.destroyed_sequence_index));
                    });
                    ui.end_row();
                    ui.label("Flags");
                    flag_checkbox_u32(
                        ui,
                        &mut s.flags,
                        SceneryTag::FLAG_DESTRUCTIBLE,
                        "Destructible / Impassable",
                    );
                    ui.end_row();
                });
        }
    });

    if !read_only && before != session.state {
        session.commit(before);
        outcome.dirty_now = true;
    }
    outcome
}

pub fn decode_fourcc_mac_roman(id: FourCC) -> String {
    mandrake_common::mac_roman::decode(&id.0)
}

pub fn encode_fourcc_mac_roman(text: &str) -> Option<FourCC> {
    let encoded = mandrake_common::mac_roman::encode(text);
    if encoded.len() == 4 && encoded.iter().all(|&b| !b.is_ascii_control()) {
        Some(FourCC([encoded[0], encoded[1], encoded[2], encoded[3]]))
    } else {
        None
    }
}

pub fn encode_opt_fourcc_mac_roman(text: &str) -> Option<Option<FourCC>> {
    if text.trim().is_empty() {
        return Some(None);
    }
    if let Some(cc) = encode_fourcc_mac_roman(text) {
        return Some(Some(cc));
    }
    let encoded = mandrake_common::mac_roman::encode(text);
    let trimmed = mandrake_common::mac_roman::trim(&encoded);
    if trimmed.len() == 4 && trimmed.iter().all(|&b| !b.is_ascii_control()) {
        Some(Some(FourCC([
            trimmed[0], trimmed[1], trimmed[2], trimmed[3],
        ])))
    } else {
        None
    }
}

fn fourcc_row(ui: &mut egui::Ui, label: &str, id: &mut FourCC) {
    ui.label(label);
    let mut text = decode_fourcc_mac_roman(*id);
    let resp = ui.add(
        egui::TextEdit::singleline(&mut text)
            .char_limit(4)
            .desired_width(64.0),
    );
    if resp.changed()
        && let Some(parsed) = encode_fourcc_mac_roman(&text)
    {
        *id = parsed;
    }
    ui.end_row();
}

fn opt_fourcc_row(ui: &mut egui::Ui, label: &str, opt: &mut Option<FourCC>) {
    ui.label(label);
    opt_fourcc_widget(ui, opt);
    ui.end_row();
}

fn opt_fourcc_widget(ui: &mut egui::Ui, opt: &mut Option<FourCC>) {
    let mut text = opt.map_or_else(String::new, decode_fourcc_mac_roman);
    let resp = ui.add(
        egui::TextEdit::singleline(&mut text)
            .char_limit(4)
            .desired_width(64.0)
            .hint_text("none"),
    );
    if resp.changed()
        && let Some(parsed) = encode_opt_fourcc_mac_roman(&text)
    {
        *opt = parsed;
    }
}

fn flag_checkbox_u32(ui: &mut egui::Ui, flags: &mut u32, mask: u32, label: &str) {
    let mut checked = (*flags & mask) != 0;
    if ui.checkbox(&mut checked, label).changed() {
        if checked {
            *flags |= mask;
        } else {
            *flags &= !mask;
        }
    }
}

fn flag_checkbox_u16(ui: &mut egui::Ui, flags: &mut u16, mask: u16, label: &str) {
    let mut checked = (*flags & mask) != 0;
    if ui.checkbox(&mut checked, label).changed() {
        if checked {
            *flags |= mask;
        } else {
            *flags &= !mask;
        }
    }
}
