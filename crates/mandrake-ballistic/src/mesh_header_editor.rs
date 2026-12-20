use std::collections::BTreeMap;

use egui::RichText;
use mandrake_common::FourCC;
use mandrake_tag::m3::{M3EditableMesh, M3MeshHeader};
use mandrake_tag::mesh::MeshFog;

use crate::catalog::{TagCatalog, TagKey};
use crate::defaults::validate_fourcc_input;
use crate::project::PluginProject;
use crate::theme::BallisticPalette;

pub const MESH_FLAG_DEFS: &[(u32, &str)] = &[
    (1 << 16, "Single Player Entry Point"),
    (1 << 17, "Supports Unit Trading"),
    (1 << 18, "Supports Veterans"),
    (1 << 19, "Limited Terrain Visibility"),
    (1 << 20, "Complete"),
    (1 << 21, "Can Be Used By Demo"),
    (1 << 22, "Leaves Overhead Map Closed"),
    (1 << 23, "Training Map"),
    (1 << 24, "Can Catch Fire"),
    (1 << 25, "Indoor Map"),
    (1 << 26, "Terrain-Following Camera"),
    (1 << 27, "Overhead Map Doesn't Scroll"),
];

pub const GAME_SCORING_FLAG_DEFS: &[(u32, &str)] = &[
    (1 << 0, "Body Count (Attrition)"),
    (1 << 1, "Steal the Bacon"),
    (1 << 2, "Last Man on the Hill"),
    (1 << 3, "Scavenger Hunt"),
    (1 << 4, "Flag Rally"),
    (1 << 5, "Capture the Flag"),
    (1 << 6, "Balls on Parade"),
    (1 << 7, "Territories"),
    (1 << 8, "Captures"),
    (1 << 9, "King of the Hill"),
    (1 << 10, "Stampede (Cattle Drive)"),
    (1 << 11, "Assassin"),
    (1 << 12, "Hunting"),
    (1 << 13, "Custom"),
];

#[derive(Clone, Debug)]
pub struct TagCandidate {
    pub id: FourCC,
    pub name: String,
    pub from_project: bool,
}

pub fn collect_tag_candidates(
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    groups: &[FourCC],
) -> Vec<TagCandidate> {
    let mut map: BTreeMap<FourCC, TagCandidate> = BTreeMap::new();
    if let Some(catalog) = catalog {
        for &group in groups {
            for entry in catalog.tags_in_group(group) {
                map.entry(entry.key.id).or_insert_with(|| TagCandidate {
                    id: entry.key.id,
                    name: entry.name.clone(),
                    from_project: false,
                });
            }
        }
    }
    for tag in &project.tags {
        if groups.contains(&tag.header.tag_type) {
            map.insert(
                tag.header.tag_id,
                TagCandidate {
                    id: tag.header.tag_id,
                    name: tag.header.name_as_str().into_owned(),
                    from_project: true,
                },
            );
        }
    }
    let mut keyed: Vec<(String, TagCandidate)> = map
        .into_values()
        .map(|cand| (cand.name.to_ascii_lowercase(), cand))
        .collect();
    keyed.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.id.as_bytes().cmp(b.1.id.as_bytes()))
    });
    keyed.into_iter().map(|(_, cand)| cand).collect()
}

pub fn resolve_tag_picker_label(
    value: Option<FourCC>,
    groups: &[FourCC],
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
) -> String {
    match value {
        Some(id) => {
            for &group in groups {
                let key = TagKey::new(group, id);
                if let Some(tag) = project.get_tag(key) {
                    return format!("{id} — {}", tag.header.name_as_str());
                }
            }
            if let Some(catalog) = catalog {
                for &group in groups {
                    let key = TagKey::new(group, id);
                    if let Some(entry) = catalog.get(key) {
                        return format!("{id} — {}", entry.name);
                    }
                }
            }
            format!("{id} (unlisted)")
        }
        None => "(None)".to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_tag_picker(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    value: &mut Option<FourCC>,
    groups: &[FourCC],
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    read_only: bool,
) -> bool {
    let mut changed = false;
    let current_label = resolve_tag_picker_label(*value, groups, project, catalog);

    ui.label(label);
    ui.horizontal(|ui| {
        let filter_id = ui.make_persistent_id(("tag_picker_filter", id_salt));
        let manual_id = ui.make_persistent_id(("tag_picker_manual", id_salt));
        let mut filter_text = ui
            .ctx()
            .data_mut(|d| d.get_temp::<String>(filter_id).unwrap_or_default());
        let mut manual_text = ui.ctx().data_mut(|d| {
            d.get_temp::<String>(manual_id)
                .unwrap_or_else(|| value.map_or_else(String::new, |id| id.to_string()))
        });

        ui.add_enabled_ui(!read_only, |ui| {
            egui::ComboBox::from_id_salt(("tag_picker_combo", id_salt))
                .width(240.0)
                .height(300.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .selected_text(&current_label)
                .show_ui(ui, |ui| {
                    let candidates = collect_tag_candidates(project, catalog, groups);
                    ui.add(
                        egui::TextEdit::singleline(&mut filter_text)
                            .hint_text("Filter by name or 4CC...")
                            .desired_width(220.0),
                    );
                    let needle = filter_text.trim().to_ascii_lowercase();
                    ui.separator();
                    if ui.selectable_label(value.is_none(), "(None)").clicked() {
                        if value.is_some() {
                            *value = None;
                            manual_text.clear();
                            changed = true;
                        }
                        ui.close();
                    }
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for cand in &candidates {
                                if !needle.is_empty()
                                    && !cand.name.to_ascii_lowercase().contains(&needle)
                                    && !cand.id.as_str().to_ascii_lowercase().contains(&needle)
                                {
                                    continue;
                                }
                                let suffix = if cand.from_project { " [Plugin]" } else { "" };
                                let text = format!("{} — {}{}", cand.id, cand.name, suffix);
                                if ui.selectable_label(*value == Some(cand.id), text).clicked() {
                                    if *value != Some(cand.id) {
                                        *value = Some(cand.id);
                                        manual_text = cand.id.to_string();
                                        changed = true;
                                    }
                                    ui.close();
                                }
                            }
                        });
                });

            let resp = ui.add(
                egui::TextEdit::singleline(&mut manual_text)
                    .desired_width(48.0)
                    .char_limit(4)
                    .hint_text("4CC"),
            );
            if resp.changed() {
                if manual_text.trim().is_empty() {
                    if value.is_some() {
                        *value = None;
                        changed = true;
                    }
                } else if let Ok(fcc) = validate_fourcc_input(&manual_text)
                    && *value != Some(fcc)
                {
                    *value = Some(fcc);
                    changed = true;
                }
            }
            if ui.small_button("Clear").clicked() && value.is_some() {
                *value = None;
                manual_text.clear();
                changed = true;
            }
        });

        ui.ctx().data_mut(|d| {
            d.insert_temp(filter_id, filter_text);
            d.insert_temp(manual_id, manual_text);
        });
    });

    changed
}

fn read_optional_raw_fourcc(
    raw: &[u8; M3MeshHeader::HEADER_SIZE],
    offset: usize,
) -> Option<FourCC> {
    let bytes: [u8; 4] = raw[offset..offset + 4].try_into().ok()?;
    let v = u32::from_be_bytes(bytes);
    if v == 0 || v == u32::MAX {
        None
    } else {
        Some(FourCC(bytes))
    }
}

fn patch_raw_optional_fourcc(
    raw: &mut [u8; M3MeshHeader::HEADER_SIZE],
    offset: usize,
    value: Option<FourCC>,
) {
    match value {
        Some(fcc) => raw[offset..offset + 4].copy_from_slice(&fcc.0),
        None => raw[offset..offset + 4].copy_from_slice(&0xffff_ffffu32.to_be_bytes()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshHeaderDraft {
    pub header: M3MeshHeader,
    pub postgame_tag: Option<FourCC>,
    pub connector_tag: Option<FourCC>,
    pub environment_texture_tag: Option<FourCC>,
    pub collapsed_detail_txst: Option<FourCC>,
    pub ceiling_height_wu: f32,
    pub fog_color_rgb: [f32; 3],
    pub fog_density: f32,
    pub dirty: bool,
}

impl MeshHeaderDraft {
    pub fn from_editable(editable: &M3EditableMesh) -> Self {
        let fog = editable.mesh.landscape_shading.fog;
        let ceiling_raw =
            i16::from_be_bytes([editable.raw_header[0x70], editable.raw_header[0x71]]);
        Self {
            header: editable.header.clone(),
            postgame_tag: editable.mesh.postgame_tag,
            connector_tag: read_optional_raw_fourcc(&editable.raw_header, 0x48),
            environment_texture_tag: read_optional_raw_fourcc(&editable.raw_header, 0x208),
            collapsed_detail_txst: read_optional_raw_fourcc(&editable.raw_header, 0x214),
            ceiling_height_wu: f32::from(ceiling_raw) / 512.0,
            fog_color_rgb: [
                f32::from(fog.color[0]) / 65535.0,
                f32::from(fog.color[1]) / 65535.0,
                f32::from(fog.color[2]) / 65535.0,
            ],
            fog_density: fog.density(),
            dirty: false,
        }
    }

    pub fn apply_to_editable(&self, editable: &mut M3EditableMesh) {
        editable.header = self.header.clone();
        editable.mesh.landscape_tag = self.header.terrain_txst.unwrap_or(FourCC([0xff; 4]));
        editable.mesh.media_tag = self.header.media_tag.unwrap_or(FourCC([0xff; 4]));
        editable.mesh.string_list_tag = self.header.string_list_tag;
        editable.mesh.overhead_tag = self.header.overhead_map_tag;
        editable.mesh.postgame_tag = self.postgame_tag;
        editable.mesh.next_mesh_id = self.header.next_mesh;

        let fog_r = (self.fog_color_rgb[0].clamp(0.0, 1.0) * 65535.0).round() as u16;
        let fog_g = (self.fog_color_rgb[1].clamp(0.0, 1.0) * 65535.0).round() as u16;
        let fog_b = (self.fog_color_rgb[2].clamp(0.0, 1.0) * 65535.0).round() as u16;
        editable.mesh.landscape_shading.fog = MeshFog {
            color: [fog_r, fog_g, fog_b],
            density_bits: self.fog_density.max(0.0).to_bits(),
        };

        let ceiling_fixed = (self.ceiling_height_wu * 512.0)
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        editable.raw_header[0x70..0x72].copy_from_slice(&ceiling_fixed.to_be_bytes());
        editable.raw_header[0x200..0x202].copy_from_slice(&0xfedcu16.to_be_bytes());
        patch_raw_optional_fourcc(&mut editable.raw_header, 0x48, self.connector_tag);
        patch_raw_optional_fourcc(
            &mut editable.raw_header,
            0x208,
            self.environment_texture_tag,
        );
        patch_raw_optional_fourcc(&mut editable.raw_header, 0x214, self.collapsed_detail_txst);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshHeaderSection {
    Environment,
    StoryAndUi,
    BoundsAndFog,
    FlagsAndScoring,
    Prologue,
}

#[derive(Clone, Debug)]
pub struct MeshHeaderModalState {
    pub mesh_key: crate::catalog::TagKey,
    pub draft: MeshHeaderDraft,
    pub section: MeshHeaderSection,
}

impl MeshHeaderModalState {
    pub fn new(mesh_key: crate::catalog::TagKey, editable: &M3EditableMesh) -> Self {
        Self {
            mesh_key,
            draft: MeshHeaderDraft::from_editable(editable),
            section: MeshHeaderSection::Environment,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshHeaderModalAction {
    None,
    Apply,
    ApplyAndClose,
    Cancel,
}

pub fn render_mesh_header_window(
    ctx: &egui::Context,
    state: &mut MeshHeaderModalState,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    read_only: bool,
) -> MeshHeaderModalAction {
    let mut action = MeshHeaderModalAction::None;
    let mut open = true;

    egui::Window::new(format!("Mesh Header / Terrain — {}", state.mesh_key))
        .open(&mut open)
        .default_width(720.0)
        .default_height(560.0)
        .resizable(true)
        .show(ctx, |ui| {
            let palette = BallisticPalette::for_ui(ui);
            if read_only {
                ui.colored_label(
                    palette.status_warn_text,
                    "Read-only base/patch mesh. Copy the mesh into the active plugin to save changes.",
                );
                ui.add_space(4.0);
            }

            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(
                    &mut state.section,
                    MeshHeaderSection::Environment,
                    "Terrain & Environment",
                );
                ui.selectable_value(
                    &mut state.section,
                    MeshHeaderSection::StoryAndUi,
                    "Text, UI & Audio",
                );
                ui.selectable_value(
                    &mut state.section,
                    MeshHeaderSection::BoundsAndFog,
                    "Bounds, Teams & Fog",
                );
                ui.selectable_value(
                    &mut state.section,
                    MeshHeaderSection::FlagsAndScoring,
                    "Flags & Game Scoring",
                );
                ui.selectable_value(
                    &mut state.section,
                    MeshHeaderSection::Prologue,
                    "Prologue & Cutscenes",
                );
            });
            ui.separator();

            let mut changed = false;
            let body_h = (ui.available_height() - 42.0).max(160.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| match state.section {
                    MeshHeaderSection::Environment => {
                        egui::Grid::new("mh_env_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_terrain_txst",
                                    "Landscape Colormap (txst)",
                                    &mut state.draft.header.terrain_txst,
                                    &[FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_detail_txst",
                                    "Detail Texture Stack (txst)",
                                    &mut state.draft.header.detail_txst,
                                    &[FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_collapsed_txst",
                                    "Collapsed Detail Stack (txst)",
                                    &mut state.draft.collapsed_detail_txst,
                                    &[FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_env_txst",
                                    "Environment Map (txst)",
                                    &mut state.draft.environment_texture_tag,
                                    &[FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_grsp",
                                    "Ground Sprites (grsp)",
                                    &mut state.draft.header.ground_sprites_tag,
                                    &[FourCC(*b"grsp")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_medi",
                                    "Media / Water (medi)",
                                    &mut state.draft.header.media_tag,
                                    &[FourCC(*b"medi")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_glli",
                                    "Global Lighting (glli)",
                                    &mut state.draft.header.global_lighting_tag,
                                    &[FourCC(*b"glli")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_weather",
                                    "Weather / Particle (part)",
                                    &mut state.draft.header.weather_tag,
                                    &[FourCC(*b"part")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_amso",
                                    "Ambient Sound (amso)",
                                    &mut state.draft.header.ambient_sound_tag,
                                    &[FourCC(*b"amso")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_wind",
                                    "Wind (wind)",
                                    &mut state.draft.header.wind_tag,
                                    &[FourCC(*b"wind")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_conn",
                                    "Connector / Fence (conn)",
                                    &mut state.draft.connector_tag,
                                    &[FourCC(*b"conn")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                            });
                    }
                    MeshHeaderSection::StoryAndUi => {
                        egui::Grid::new("mh_ui_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_stli",
                                    "String List / Map Name (stli)",
                                    &mut state.draft.header.string_list_tag,
                                    &[FourCC(*b"stli")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_hints_stli",
                                    "Hints String List (stli)",
                                    &mut state.draft.header.hints_stli,
                                    &[FourCC(*b"stli")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_journal_text",
                                    "Map Description / Story (text)",
                                    &mut state.draft.header.journal_text_tag,
                                    &[FourCC(*b"text")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_overhead",
                                    "Overhead Map (.256 / txst)",
                                    &mut state.draft.header.overhead_map_tag,
                                    &[FourCC(*b".256"), FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_map_art",
                                    "Map Art / Pregame (.256 / txst)",
                                    &mut state.draft.header.map_art_tag,
                                    &[FourCC(*b".256"), FourCC(*b"txst")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_postgame",
                                    "Postgame Collection (.256)",
                                    &mut state.draft.postgame_tag,
                                    &[FourCC(*b".256")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_level_pic",
                                    "Level Picture (.256)",
                                    &mut state.draft.header.level_picture_256,
                                    &[FourCC(*b".256")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_next_mesh",
                                    "Next Mesh (mesh)",
                                    &mut state.draft.header.next_mesh,
                                    &[FourCC(*b"mesh")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_narration",
                                    "Narration Audio (soun)",
                                    &mut state.draft.header.narration_audio,
                                    &[FourCC(*b"soun")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_vic_jpeg",
                                    "Victory Image (jpeg)",
                                    &mut state.draft.header.victory_jpeg,
                                    &[FourCC(*b"jpeg")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_def_jpeg",
                                    "Defeat Image (jpeg)",
                                    &mut state.draft.header.defeat_jpeg,
                                    &[FourCC(*b"jpeg")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_vic_text",
                                    "Victory Text (text)",
                                    &mut state.draft.header.victory_text,
                                    &[FourCC(*b"text")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_def_text",
                                    "Defeat Text (text)",
                                    &mut state.draft.header.defeat_text,
                                    &[FourCC(*b"text")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_vic_audio",
                                    "Victory Audio",
                                    &mut state.draft.header.victory_audio,
                                    &[FourCC(*b"soun"), FourCC(*b"quik")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                                changed |= render_tag_picker(
                                    ui,
                                    "mh_def_audio",
                                    "Defeat Audio",
                                    &mut state.draft.header.defeat_audio,
                                    &[FourCC(*b"soun"), FourCC(*b"quik")],
                                    project,
                                    catalog,
                                    read_only,
                                );
                                ui.end_row();
                            });
                    }
                    MeshHeaderSection::BoundsAndFog => {
                        ui.add_enabled_ui(!read_only, |ui| {
                            ui.label(RichText::new("Edge Buffer Zones (Cells)").strong());
                            egui::Grid::new("mh_edge_grid")
                                .num_columns(4)
                                .spacing([10.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Top");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(
                                                &mut state.draft.header.edge_margins[0],
                                            )
                                            .range(0..=256),
                                        )
                                        .changed();
                                    ui.label("Bottom");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(
                                                &mut state.draft.header.edge_margins[2],
                                            )
                                            .range(0..=256),
                                        )
                                        .changed();
                                    ui.end_row();

                                    ui.label("Left");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(
                                                &mut state.draft.header.edge_margins[1],
                                            )
                                            .range(0..=256),
                                        )
                                        .changed();
                                    ui.label("Right");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(
                                                &mut state.draft.header.edge_margins[3],
                                            )
                                            .range(0..=256),
                                        )
                                        .changed();
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            ui.label(RichText::new("Teams & World Limits").strong());
                            egui::Grid::new("mh_teams_grid")
                                .num_columns(2)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Starting Locations (Teams)");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(
                                                &mut state.draft.header.starting_locations,
                                            )
                                            .range(1..=16),
                                        )
                                        .changed();
                                    ui.end_row();

                                    ui.label("Ceiling Height (WU)");
                                    changed |= ui
                                        .add(
                                            egui::DragValue::new(&mut state.draft.ceiling_height_wu)
                                                .speed(0.25)
                                                .range(-63.0..=63.0),
                                        )
                                        .changed();
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            ui.label(RichText::new("Distance Fog").strong());
                            egui::Grid::new("mh_fog_grid")
                                .num_columns(2)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Fog Color");
                                    changed |= ui
                                        .color_edit_button_rgb(&mut state.draft.fog_color_rgb)
                                        .changed();
                                    ui.end_row();

                                    ui.label("Fog Density (per cell)");
                                    let mut density_per_cell = state.draft.fog_density * 512.0;
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut density_per_cell, 0.0..=0.1)
                                                .fixed_decimals(4),
                                        )
                                        .changed()
                                    {
                                        state.draft.fog_density = density_per_cell / 512.0;
                                        changed = true;
                                    }
                                    ui.end_row();
                                });
                        });
                    }
                    MeshHeaderSection::FlagsAndScoring => {
                        ui.add_enabled_ui(!read_only, |ui| {
                            ui.columns(2, |cols| {
                                cols[0].label(RichText::new("Mesh Flags").strong());
                                for &(bit, label) in MESH_FLAG_DEFS {
                                    let mut on = (state.draft.header.flags & bit) != 0;
                                    if cols[0].checkbox(&mut on, label).changed() {
                                        if on {
                                            state.draft.header.flags |= bit;
                                        } else {
                                            state.draft.header.flags &= !bit;
                                        }
                                        changed = true;
                                    }
                                }

                                cols[1].label(RichText::new("Game Scoring Types").strong());
                                for &(bit, label) in GAME_SCORING_FLAG_DEFS {
                                    let mut on = (state.draft.header.flags & bit) != 0;
                                    if cols[1].checkbox(&mut on, label).changed() {
                                        if on {
                                            state.draft.header.flags |= bit;
                                        } else {
                                            state.draft.header.flags &= !bit;
                                        }
                                        changed = true;
                                    }
                                }
                            });
                        });
                    }
                    MeshHeaderSection::Prologue => {
                        ui.add_enabled_ui(!read_only, |ui| {
                            ui.label(RichText::new("Briefing / Prologue Controls").strong());
                            egui::Grid::new("mh_prologue_grid")
                                .num_columns(2)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Briefing Map X");
                                    changed |= ui
                                        .add(egui::DragValue::new(
                                            &mut state.draft.header.briefing_map_x,
                                        ))
                                        .changed();
                                    ui.end_row();

                                    ui.label("Briefing Map Y");
                                    changed |= ui
                                        .add(egui::DragValue::new(
                                            &mut state.draft.header.briefing_map_y,
                                        ))
                                        .changed();
                                    ui.end_row();

                                    ui.label("Zoom Duration (seconds)");
                                    let mut zoom_sec =
                                        (state.draft.header.briefing_zoom_duration_fp as f32)
                                            / 65536.0;
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut zoom_sec)
                                                .speed(0.05)
                                                .range(0.0..=120.0),
                                        )
                                        .changed()
                                    {
                                        state.draft.header.briefing_zoom_duration_fp =
                                            (zoom_sec * 65536.0).round() as i32;
                                        changed = true;
                                    }
                                    ui.end_row();

                                    ui.label("Campaign Flags");
                                    changed |= ui
                                        .add(egui::DragValue::new(
                                            &mut state.draft.header.campaign_flags,
                                        ))
                                        .changed();
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            ui.label(RichText::new("Cutscenes").strong());
                            egui::Grid::new("mh_cutscenes_grid")
                                .num_columns(2)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    changed |= render_tag_picker(
                                        ui,
                                        "mh_pre_cut_0",
                                        "Pre-Briefing Cutscene 1",
                                        &mut state.draft.header.pre_briefing_cutscenes[0],
                                        &[FourCC(*b"quik")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                    changed |= render_tag_picker(
                                        ui,
                                        "mh_pre_cut_1",
                                        "Pre-Briefing Cutscene 2",
                                        &mut state.draft.header.pre_briefing_cutscenes[1],
                                        &[FourCC(*b"quik")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                    changed |= render_tag_picker(
                                        ui,
                                        "mh_post_cut",
                                        "Post-Briefing Cutscene",
                                        &mut state.draft.header.post_briefing_cutscene,
                                        &[FourCC(*b"quik")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                });
                        });
                    }
                });

            if changed {
                state.draft.dirty = true;
            }

            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!read_only, egui::Button::new("Apply"))
                    .clicked()
                {
                    action = MeshHeaderModalAction::Apply;
                }
                if ui
                    .add_enabled(!read_only, egui::Button::new("OK"))
                    .clicked()
                {
                    action = MeshHeaderModalAction::ApplyAndClose;
                }
                if ui.button("Cancel").clicked() {
                    action = MeshHeaderModalAction::Cancel;
                }
                if state.draft.dirty {
                    ui.colored_label(palette.status_warn_text, "Unsaved changes");
                }
            });
        });

    if !open && action == MeshHeaderModalAction::None {
        action = MeshHeaderModalAction::Cancel;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::archive_writer::MonolithTag;
    use mandrake_tag::header::{SBTagHeader, encode_c_string};

    fn make_tag(group: &[u8; 4], id: &[u8; 4], name: &str) -> MonolithTag {
        MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string(name),
                tag_type: FourCC(*group),
                tag_id: FourCC(*id),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: Vec::new(),
        }
    }

    #[test]
    fn resolve_tag_picker_label_resolves_without_scanning_candidates() {
        let mut project = PluginProject::new_empty();
        project.tags.push(make_tag(b"glli", b"gl02", "Zeta Light"));
        project.tags.push(make_tag(b"glli", b"gl01", "alpha light"));
        project.tags.push(make_tag(b"txst", b"tx01", "Terrain"));

        let groups = [FourCC(*b"glli")];
        assert_eq!(
            resolve_tag_picker_label(None, &groups, &project, None),
            "(None)"
        );
        assert_eq!(
            resolve_tag_picker_label(Some(FourCC(*b"gl02")), &groups, &project, None),
            "gl02 — Zeta Light"
        );
        assert_eq!(
            resolve_tag_picker_label(Some(FourCC(*b"tx01")), &groups, &project, None),
            "tx01 (unlisted)"
        );
        assert_eq!(
            resolve_tag_picker_label(Some(FourCC(*b"miss")), &groups, &project, None),
            "miss (unlisted)"
        );

        let cands = collect_tag_candidates(&project, None, &groups);
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].id, FourCC(*b"gl01"));
        assert_eq!(cands[1].id, FourCC(*b"gl02"));
    }

    #[test]
    fn tag_picker_filter_combobox_stays_open_filters_and_closes_on_select_none_or_outside() {
        let mut project = PluginProject::new_empty();
        project.tags.push(make_tag(b"glli", b"gl01", "Dawn Light"));
        project.tags.push(make_tag(b"glli", b"gl02", "Storm Light"));
        let groups = [FourCC(*b"glli")];
        let mut selected: Option<FourCC> = None;
        let mut underlying_checked = false;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(700.0, 500.0));
        let mut t = 0.0;

        let find_rect = |out: &egui::FullOutput,
                         pred: &dyn Fn(&egui::accesskit::Node) -> bool|
         -> Option<egui::Rect> {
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
        };

        let run = |selected: &mut Option<FourCC>,
                   underlying_checked: &mut bool,
                   time: f64,
                   events: Vec<egui::Event>|
         -> egui::FullOutput {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Window::new("Mesh Header")
                        .fixed_pos([30.0, 30.0])
                        .fixed_size([560.0, 360.0])
                        .show(ui.ctx(), |ui| {
                            render_tag_picker(
                                ui,
                                "test_glli",
                                "Global Lighting",
                                selected,
                                &groups,
                                &project,
                                None,
                                false,
                            );
                            ui.add_space(4.0);
                            ui.checkbox(underlying_checked, "Underlying Flag");
                        });
                },
            );
            out.textures_delta.clear();
            out
        };

        let click = |selected: &mut Option<FourCC>,
                     underlying_checked: &mut bool,
                     t: &mut f64,
                     pos: egui::Pos2|
         -> egui::FullOutput {
            *t += 0.03;
            let _ = run(
                selected,
                underlying_checked,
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
                selected,
                underlying_checked,
                *t,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            *t += 0.03;
            run(selected, underlying_checked, *t, Vec::new())
        };

        let _ = run(&mut selected, &mut underlying_checked, t, Vec::new());
        t += 0.03;
        let out = run(&mut selected, &mut underlying_checked, t, Vec::new());

        let combo_rect = find_rect(&out, &|n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("(None)")
        })
        .expect("tag picker ComboBox rect");
        let cb_rect = find_rect(&out, &|n| {
            n.role() == egui::Role::CheckBox && n.label() == Some("Underlying Flag")
        })
        .expect("underlying checkbox rect");

        let out = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            combo_rect.center(),
        );
        assert!(egui::Popup::is_any_open(&ctx));

        let filter_rect = find_rect(&out, &|n| {
            n.role() == egui::Role::TextInput && n.placeholder() == Some("Filter by name or 4CC...")
        })
        .expect("tag picker filter TextEdit rect");

        let overlap = filter_rect.intersect(cb_rect);
        let click_pos = if overlap.is_positive() {
            overlap.center()
        } else {
            filter_rect.center()
        };
        let _ = click(&mut selected, &mut underlying_checked, &mut t, click_pos);
        assert!(
            egui::Popup::is_any_open(&ctx),
            "clicking tag picker filter must keep popup open"
        );
        assert!(
            !underlying_checked,
            "clicking tag picker filter must not toggle widget underneath"
        );

        t += 0.03;
        let _ = run(
            &mut selected,
            &mut underlying_checked,
            t,
            vec![egui::Event::Text("storm".to_owned())],
        );
        t += 0.03;
        let out = run(&mut selected, &mut underlying_checked, t, Vec::new());
        assert!(egui::Popup::is_any_open(&ctx));
        let storm_rect = find_rect(&out, &|n| n.label() == Some("gl02 — Storm Light [Plugin]"))
            .expect("filtered Storm Light item");
        assert!(
            find_rect(&out, &|n| n.label() == Some("gl01 — Dawn Light [Plugin]")).is_none(),
            "non-matching tag candidates must be filtered out"
        );

        let _ = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            storm_rect.center(),
        );
        assert_eq!(selected, Some(FourCC(*b"gl02")));
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "selecting a tag candidate must close the popup"
        );

        let out = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            combo_rect.center(),
        );
        assert!(egui::Popup::is_any_open(&ctx));
        let none_rect = find_rect(&out, &|n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("(None)")
        })
        .expect("(None) selectable item");
        let _ = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            none_rect.center(),
        );
        assert_eq!(selected, None);
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "clicking (None) must close the tag picker popup"
        );

        let _ = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            combo_rect.center(),
        );
        assert!(egui::Popup::is_any_open(&ctx));
        let _ = click(
            &mut selected,
            &mut underlying_checked,
            &mut t,
            egui::Pos2::new(650.0, 450.0),
        );
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn tag_picker_noop_reselection_closes_popup_without_reporting_changed() {
        let mut project = PluginProject::new_empty();
        project.tags.push(make_tag(b"glli", b"gl01", "Dawn Light"));
        project.tags.push(make_tag(b"glli", b"gl02", "Storm Light"));
        let groups = [FourCC(*b"glli")];
        let mut selected: Option<FourCC> = None;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(700.0, 500.0));
        let mut t = 0.0;

        let find_rect = |out: &egui::FullOutput,
                         pred: &dyn Fn(&egui::accesskit::Node) -> bool|
         -> Option<egui::Rect> {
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
        };

        let run = |selected: &mut Option<FourCC>,
                   time: f64,
                   events: Vec<egui::Event>|
         -> (egui::FullOutput, bool) {
            let mut changed = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Window::new("Mesh Header")
                        .fixed_pos([30.0, 30.0])
                        .fixed_size([560.0, 360.0])
                        .show(ui.ctx(), |ui| {
                            changed = render_tag_picker(
                                ui,
                                "noop_glli",
                                "Global Lighting",
                                selected,
                                &groups,
                                &project,
                                None,
                                false,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            (out, changed)
        };

        let click = |selected: &mut Option<FourCC>,
                     t: &mut f64,
                     pos: egui::Pos2|
         -> (egui::FullOutput, bool) {
            *t += 0.03;
            let (_, c1) = run(
                selected,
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
            let (_, c2) = run(
                selected,
                *t,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            *t += 0.03;
            let (out, c3) = run(selected, *t, Vec::new());
            (out, c1 || c2 || c3)
        };

        let _ = run(&mut selected, t, Vec::new());
        t += 0.03;
        let (out, _) = run(&mut selected, t, Vec::new());
        let combo_rect = find_rect(&out, &|n| {
            n.role() == egui::Role::ComboBox && n.value() == Some("(None)")
        })
        .expect("tag picker ComboBox rect");

        let (out, changed) = click(&mut selected, &mut t, combo_rect.center());
        assert!(!changed);
        assert!(egui::Popup::is_any_open(&ctx));

        let none_rect = find_rect(&out, &|n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("(None)")
        })
        .expect("(None) selectable item");
        let (_, changed) = click(&mut selected, &mut t, none_rect.center());
        assert!(!changed, "re-selecting (None) must not mark changed");
        assert_eq!(selected, None);
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "re-selecting (None) must still close the popup"
        );

        let (out, _) = click(&mut selected, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let storm_rect = find_rect(&out, &|n| n.label() == Some("gl02 — Storm Light [Plugin]"))
            .expect("Storm Light candidate");
        let (_, changed) = click(&mut selected, &mut t, storm_rect.center());
        assert!(changed, "selecting a new candidate must mark changed");
        assert_eq!(selected, Some(FourCC(*b"gl02")));
        assert!(!egui::Popup::is_any_open(&ctx));

        let (out, _) = click(&mut selected, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let storm_rect = find_rect(&out, &|n| n.label() == Some("gl02 — Storm Light [Plugin]"))
            .expect("Storm Light candidate");
        let (_, changed) = click(&mut selected, &mut t, storm_rect.center());
        assert!(
            !changed,
            "re-selecting the already-active candidate must not mark changed"
        );
        assert_eq!(selected, Some(FourCC(*b"gl02")));
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "re-selecting the already-active candidate must still close the popup"
        );

        let (out, _) = click(&mut selected, &mut t, combo_rect.center());
        assert!(egui::Popup::is_any_open(&ctx));
        let none_rect = find_rect(&out, &|n| {
            n.role() != egui::Role::ComboBox && n.label() == Some("(None)")
        })
        .expect("(None) selectable item");
        let (_, changed) = click(&mut selected, &mut t, none_rect.center());
        assert!(changed, "clearing a selected candidate must mark changed");
        assert_eq!(selected, None);
        assert!(!egui::Popup::is_any_open(&ctx));
    }
}
