use std::collections::BTreeMap;

use egui::RichText;
use mandrake_common::FourCC;

use crate::app::BallisticApp;
use crate::catalog::TagKey;
use crate::m2_studio::catalog::{M2TagOrigin, group_label};
use crate::m2_studio::tag_editor::decode_fourcc_mac_roman;
use crate::theme::BallisticPalette;

impl BallisticApp {
    pub(crate) fn render_m2_catalog_panel(&mut self, ui: &mut egui::Ui) {
        let palette = BallisticPalette::for_ui(ui);
        ui.heading("Myth II Catalog");
        ui.add_space(4.0);

        let panel_w = ui.available_width();
        ui.horizontal(|ui| {
            let text_w = (panel_w - 64.0).max(80.0);
            let search_resp = ui.add(
                egui::TextEdit::singleline(&mut self.m2_studio.search_query)
                    .hint_text("Search maps, tags, 4CC...")
                    .desired_width(text_w),
            );
            if self.m2_studio.focus_search {
                search_resp.request_focus();
                self.m2_studio.focus_search = false;
            }
            if ui
                .add_enabled(
                    !self.m2_studio.search_query.is_empty(),
                    egui::Button::new("Clear"),
                )
                .clicked()
            {
                self.m2_studio.search_query.clear();
            }
        });
        ui.add_space(4.0);

        if self.m2_studio.catalog.is_none() {
            ui.label(
                RichText::new("Select a Myth II folder to load archives (`small install`, `large install`, plugins).")
                    .color(palette.muted_text),
            );
            return;
        }

        let mut toggled_plugin: Option<String> = None;
        if let Some(cat) = &self.m2_studio.catalog {
            let installed = cat.installed_plugins().to_vec();
            if !installed.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "Plugins ({} / {})",
                        self.m2_studio.active_plugins.len(),
                        installed.len()
                    ))
                    .strong(),
                )
                .id_salt("m2_plugins_list")
                .default_open(false)
                .show(ui, |ui| {
                    for info in &installed {
                        let mut active = self
                            .m2_studio
                            .active_plugins
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(&info.file_name));
                        if ui
                            .checkbox(&mut active, &info.plugin_name)
                            .on_hover_text(format!("{} (0x{:08x})", info.file_name, info.checksum))
                            .changed()
                        {
                            toggled_plugin = Some(info.file_name.clone());
                        }
                    }
                });
            }
        }
        if let Some(file_name) = toggled_plugin {
            if let Some(pos) = self
                .m2_studio
                .active_plugins
                .iter()
                .position(|n| n.eq_ignore_ascii_case(&file_name))
            {
                self.m2_studio.active_plugins.remove(pos);
            } else {
                self.m2_studio.active_plugins.push(file_name);
            }
            if let Some(dir) = self.myth2_dir.clone() {
                self.reload_m2_catalog(&dir);
            }
        }

        ui.separator();

        let needle = self.m2_studio.search_query.trim().to_ascii_lowercase();
        let mut click_map: Option<FourCC> = None;
        let mut click_open_tag: Option<TagKey> = None;
        let mut click_copy_tag: Option<TagKey> = None;
        let mut click_remove_proj: Option<TagKey> = None;

        egui::ScrollArea::vertical()
            .id_salt("m2_catalog_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);

                if let Some(cat) = &self.m2_studio.catalog {
                    let maps = cat.merged_maps(&self.m2_studio.plugin_project);
                    let filtered_maps: Vec<_> = maps
                        .iter()
                        .filter(|m| {
                            let id_text = decode_fourcc_mac_roman(m.id).to_ascii_lowercase();
                            needle.is_empty()
                                || m.display_name.to_ascii_lowercase().contains(&needle)
                                || m.internal_name.to_ascii_lowercase().contains(&needle)
                                || id_text.contains(&needle)
                        })
                        .collect();

                    egui::CollapsingHeader::new(
                        RichText::new(format!("Maps ({})", filtered_maps.len())).strong(),
                    )
                    .id_salt("m2_maps_header")
                    .default_open(true)
                    .show(ui, |ui| {
                        for m in filtered_maps {
                            let selected = self.m2_studio.selected_map == Some(m.id);
                            let label =
                                format!("[{}] {}", decode_fourcc_mac_roman(m.id), m.display_name);
                            let resp = ui.selectable_label(selected, label);
                            if resp.clicked() {
                                click_map = Some(m.id);
                            }
                            resp.context_menu(|ui| {
                                let mesh_key = TagKey::new(FourCC(*b"mesh"), m.id);
                                if ui.button("Open in 3D Viewport").clicked() {
                                    click_map = Some(m.id);
                                    ui.close();
                                }
                                if ui.button("Edit Mesh Tag...").clicked() {
                                    click_open_tag = Some(mesh_key);
                                    ui.close();
                                }
                                if ui.button("Copy to Active Plugin").clicked() {
                                    click_copy_tag = Some(mesh_key);
                                    ui.close();
                                }
                            });
                        }
                    });

                    ui.add_space(4.0);
                    let proj_tags = &self.m2_studio.plugin_project.tags;
                    egui::CollapsingHeader::new(
                        RichText::new(format!("Active Plugin Tags ({})", proj_tags.len())).strong(),
                    )
                    .id_salt("m2_proj_tags_header")
                    .default_open(!proj_tags.is_empty())
                    .show(ui, |ui| {
                        if proj_tags.is_empty() {
                            ui.label(
                                RichText::new(
                                    "No overridden tags yet. Copy any catalog tag to edit.",
                                )
                                .small()
                                .color(palette.muted_text),
                            );
                        } else {
                            for t in proj_tags {
                                let key = TagKey::new(t.header.tag_type, t.header.tag_id);
                                let name = t.header.name_as_str();
                                let sel = self.m2_studio.selected_catalog_tag == Some(key);
                                ui.horizontal(|ui| {
                                    let resp = ui.selectable_label(
                                        sel,
                                        format!(
                                            "[{}:{}] {}",
                                            decode_fourcc_mac_roman(key.group),
                                            decode_fourcc_mac_roman(key.id),
                                            name
                                        ),
                                    );
                                    if resp.clicked() {
                                        click_open_tag = Some(key);
                                    }
                                    resp.context_menu(|ui| {
                                        if ui.button("Edit Tag").clicked() {
                                            click_open_tag = Some(key);
                                            ui.close();
                                        }
                                        if ui.button("Remove from Plugin").clicked() {
                                            click_remove_proj = Some(key);
                                            ui.close();
                                        }
                                    });
                                });
                            }
                        }
                    });

                    ui.add_space(4.0);
                    let merged = cat.merged_entries(&self.m2_studio.plugin_project);
                    let mut by_group: BTreeMap<[u8; 4], Vec<(TagKey, String, M2TagOrigin)>> =
                        BTreeMap::new();
                    for (key, name, origin, _size) in merged {
                        let id_text = decode_fourcc_mac_roman(key.id).to_ascii_lowercase();
                        let group_text = decode_fourcc_mac_roman(key.group).to_ascii_lowercase();
                        if !needle.is_empty()
                            && !name.to_ascii_lowercase().contains(&needle)
                            && !id_text.contains(&needle)
                            && !group_text.contains(&needle)
                        {
                            continue;
                        }
                        by_group
                            .entry(key.group.0)
                            .or_default()
                            .push((key, name, origin));
                    }

                    let auto_open = !needle.is_empty();
                    for (code, items) in by_group {
                        let group = FourCC(code);
                        egui::CollapsingHeader::new(
                            RichText::new(format!(
                                "{} — {} ({})",
                                decode_fourcc_mac_roman(group),
                                group_label(group),
                                items.len()
                            ))
                            .strong(),
                        )
                        .id_salt(("m2_cat_group", code))
                        .default_open(auto_open)
                        .show(ui, |ui| {
                            for (key, name, origin) in items.iter().take(400) {
                                let sel = self.m2_studio.selected_catalog_tag == Some(*key);
                                ui.horizontal(|ui| {
                                    let resp = ui.selectable_label(
                                        sel,
                                        format!("[{}] {}", decode_fourcc_mac_roman(key.id), name),
                                    );
                                    if resp.clicked() {
                                        click_open_tag = Some(*key);
                                    }
                                    resp.context_menu(|ui| {
                                        if ui.button("Inspect / Edit").clicked() {
                                            click_open_tag = Some(*key);
                                            ui.close();
                                        }
                                        if origin.is_read_only()
                                            && ui.button("Copy to Active Plugin").clicked()
                                        {
                                            click_copy_tag = Some(*key);
                                            ui.close();
                                        }
                                        if key.group == FourCC(*b"mesh")
                                            && ui.button("View in 3D").clicked()
                                        {
                                            click_map = Some(key.id);
                                            ui.close();
                                        }
                                    });
                                });
                            }
                            if items.len() > 400 {
                                ui.label(
                                    RichText::new(format!(
                                        "... and {} more (narrow search filter)",
                                        items.len() - 400
                                    ))
                                    .small()
                                    .color(palette.muted_text),
                                );
                            }
                        });
                    }
                }
            });

        if let Some(map_id) = click_map {
            self.open_m2_map(map_id);
        }
        if let Some(key) = click_open_tag {
            self.open_m2_tag_tab(key);
        }
        if let Some(key) = click_copy_tag {
            self.copy_m2_tag_to_project(key);
        }
        if let Some(key) = click_remove_proj
            && self.m2_studio.plugin_project.remove_tag(key)
        {
            self.m2_studio.plugin_revision = self.m2_studio.plugin_revision.wrapping_add(1);
            if let Some(map_id) = self.m2_studio.selected_map {
                self.open_m2_map(map_id);
            }
        }
    }
}
