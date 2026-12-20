use std::path::Path;

use egui::{CornerRadius, Margin, RichText, Stroke};
use mandrake_conf::plugins::M3PluginProfile;
use mandrake_tag::plugin_catalog::{M3PluginCatalog, M3PluginCatalogEntry};
use mandrake_tag::tfl::Game;

use super::widgets::{
    meta_row, pill_badge, render_empty_inspector, render_reorder_controls,
    render_scanning_placeholder, render_selectable_row_frame, split_list_and_inspector,
};
use super::{
    M3CategoryFilter, PluginsTabNotice, PluginsTabState, SelectedItem, move_ordered_list_item,
};
use crate::folders::GlobalGameFolders;
use crate::format_bytes;
use crate::os_integration::open_in_os;
use crate::theme::LauncherPalette;

fn m3_plugin_order_index(enabled_list: &[String], entry: &M3PluginCatalogEntry) -> Option<usize> {
    enabled_list.iter().position(|p| {
        p.eq_ignore_ascii_case(&entry.file_name) || p.eq_ignore_ascii_case(&entry.stem)
    })
}

impl PluginsTabState {
    pub(super) fn render_m3_view(
        &mut self,
        ui: &mut egui::Ui,
        config_dir: &Path,
        folders: &GlobalGameFolders,
        ballistic_disabled_reason: Option<&str>,
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        let m3_dir = folders.effective_dir(Game::Myth3).map(Path::to_path_buf);
        let (catalog_arc, scanning) = self.ensure_m3_catalog(m3_dir.as_deref(), ui.ctx());
        let empty_catalog = M3PluginCatalog::default();
        let catalog = catalog_arc.as_deref().unwrap_or(&empty_catalog);

        let mut profile_dirty = false;
        {
            let profile: &mut M3PluginProfile = self.profiles.active_myth3_mut();
            egui::Frame::group(ui.style())
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .inner_margin(Margin::symmetric(12, 8))
                .corner_radius(CornerRadius::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let local_label = format!(
                            "Load loose overrides from local/ ({} files)",
                            catalog.local_loose_tag_count
                        );
                        if ui
                            .checkbox(&mut profile.local_overrides, local_label)
                            .changed()
                        {
                            profile_dirty = true;
                        }
                        ui.separator();
                        if catalog.has_ff_patch {
                            pill_badge(
                                ui,
                                "ffPatch.tag OK",
                                palette.info_banner_bg,
                                palette.info_banner_border,
                                palette.info_banner_text,
                            );
                        } else {
                            pill_badge(
                                ui,
                                "ffPatch.tag missing",
                                palette.warn_banner_bg,
                                palette.warn_banner_border,
                                palette.warn_banner_text,
                            );
                        }
                        if catalog.has_ballistic_plugin {
                            pill_badge(
                                ui,
                                "ballistic.tag present",
                                palette.card_bg,
                                palette.card_border,
                                palette.secondary_text,
                            );
                        }
                    });
                });
        }
        ui.add_space(8.0);

        self.render_action_bar(
            ui,
            Game::Myth3,
            m3_dir.as_deref(),
            config_dir,
            folders,
            notice,
        );
        ui.add_space(6.0);

        let active_profile = self.profiles.active_myth3().cloned().unwrap_or_default();
        let enabled_count = catalog
            .plugins
            .iter()
            .filter(|p| m3_plugin_order_index(&active_profile.plugins, p).is_some())
            .count();
        let disabled_count = catalog.plugins.len().saturating_sub(enabled_count);

        ui.horizontal_wrapped(|ui| {
            for filter in M3CategoryFilter::ALL {
                let count = match filter {
                    M3CategoryFilter::All => catalog.plugins.len(),
                    M3CategoryFilter::Enabled => enabled_count,
                    M3CategoryFilter::Disabled => disabled_count,
                };
                if ui
                    .selectable_label(
                        self.m3_filter == filter,
                        RichText::new(format!("{} ({count})", filter.label())).small(),
                    )
                    .clicked()
                {
                    self.m3_filter = filter;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new("Enabled .tag plugins load top-to-bottom via --plugin")
                        .small()
                        .color(palette.muted_text),
                );
            });
        });
        ui.add_space(6.0);

        let query = self.search.trim().to_ascii_lowercase();
        let mut entries: Vec<&M3PluginCatalogEntry> = catalog
            .plugins
            .iter()
            .filter(|p| {
                let is_en = m3_plugin_order_index(&active_profile.plugins, p).is_some();
                match self.m3_filter {
                    M3CategoryFilter::All => true,
                    M3CategoryFilter::Enabled => is_en,
                    M3CategoryFilter::Disabled => !is_en,
                }
            })
            .filter(|p| {
                query.is_empty()
                    || p.file_name.to_ascii_lowercase().contains(&query)
                    || p.header_name.to_ascii_lowercase().contains(&query)
            })
            .collect();

        entries.sort_by(|a, b| {
            let ra = m3_plugin_order_index(&active_profile.plugins, a).unwrap_or(usize::MAX);
            let rb = m3_plugin_order_index(&active_profile.plugins, b).unwrap_or(usize::MAX);
            ra.cmp(&rb).then_with(|| {
                a.file_name
                    .to_ascii_lowercase()
                    .cmp(&b.file_name.to_ascii_lowercase())
            })
        });

        if !matches!(
            self.selected,
            Some(SelectedItem::M3Plugin(_) | SelectedItem::M3Patch(_))
        ) {
            self.selected = entries
                .first()
                .map(|p| SelectedItem::M3Plugin(p.path.clone()))
                .or_else(|| catalog.ff_patch_path.clone().map(SelectedItem::M3Patch));
        }

        let mut toggle_m3: Option<(String, bool)> = None;
        let mut move_m3: Option<(String, i32)> = None;
        let selected_snapshot = self.selected.clone();
        let mut next_selected = self.selected.clone();

        split_list_and_inspector(
            ui,
            &palette,
            |ui, inner_h| {
                if m3_dir.is_none() {
                    ui.label(
                        RichText::new(
                            "Configure your Myth III data folder in Games & Folders to browse plugins.",
                        )
                        .color(palette.muted_text),
                    );
                } else if scanning && catalog_arc.is_none() {
                    render_scanning_placeholder(ui, &palette);
                } else if entries.is_empty() && catalog.ff_patch_path.is_none() {
                    ui.label(
                        RichText::new("No Myth III .tag plugins found in plugins/.")
                            .italics()
                            .color(palette.muted_text),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("m3_plugin_list")
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some(ff_path) = &catalog.ff_patch_path
                                && self.m3_filter == M3CategoryFilter::All
                            {
                                let is_selected = matches!(
                                    &next_selected,
                                    Some(SelectedItem::M3Patch(p)) if p == ff_path
                                );
                                let resp = render_selectable_row_frame(
                                    ui,
                                    ("m3_patch_row", ff_path),
                                    is_selected,
                                    &palette,
                                    |ui| {
                                        pill_badge(
                                            ui,
                                            "Locked",
                                            palette.info_banner_bg,
                                            palette.info_banner_border,
                                            palette.info_banner_text,
                                        )
                                        .on_hover_text("Protected Myth III base patch");
                                        ui.label(
                                            RichText::new("ffPatch.tag")
                                                .strong()
                                                .color(palette.body_text),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new("Base Patch")
                                                        .small()
                                                        .color(palette.secondary_text),
                                                );
                                            },
                                        );
                                    },
                                );
                                if resp.clicked() {
                                    next_selected = Some(SelectedItem::M3Patch(ff_path.clone()));
                                }
                                ui.add_space(4.0);
                            }

                            for &entry in &entries {
                                let pos = m3_plugin_order_index(&active_profile.plugins, entry);
                                let is_selected = matches!(
                                    &next_selected,
                                    Some(SelectedItem::M3Plugin(p)) if p == &entry.path
                                );
                                let resp = render_selectable_row_frame(
                                    ui,
                                    ("m3_plugin_row", &entry.path),
                                    is_selected,
                                    &palette,
                                    |ui| {
                                        let mut enabled = pos.is_some();
                                        if ui.checkbox(&mut enabled, "").changed() {
                                            toggle_m3 = Some((entry.file_name.clone(), enabled));
                                        }
                                        if let Some(idx) = pos
                                            && let Some(delta) = render_reorder_controls(
                                                ui,
                                                idx,
                                                active_profile.plugins.len(),
                                                &palette,
                                            )
                                        {
                                            move_m3 = Some((entry.file_name.clone(), delta));
                                        }
                                        let display = if entry.header_name.is_empty() {
                                            entry.file_name.as_str()
                                        } else {
                                            entry.header_name.as_str()
                                        };
                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(display)
                                                    .strong()
                                                    .color(palette.body_text),
                                            )
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            next_selected =
                                                Some(SelectedItem::M3Plugin(entry.path.clone()));
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format_bytes(entry.file_size))
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                if entry.map_count > 0 {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} maps",
                                                            entry.map_count
                                                        ))
                                                        .small()
                                                        .color(palette.secondary_text),
                                                    );
                                                }
                                            },
                                        );
                                    },
                                );
                                if resp.clicked() {
                                    next_selected =
                                        Some(SelectedItem::M3Plugin(entry.path.clone()));
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
            },
            |ui, inner_h| {
                render_m3_inspector(
                    ui,
                    inner_h,
                    &selected_snapshot,
                    catalog,
                    ballistic_disabled_reason,
                    notice,
                );
            },
        );
        self.selected = next_selected;

        if let Some((name, enabled)) = toggle_m3 {
            let prof = self.profiles.active_myth3_mut();
            let stem = Path::new(&name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            prof.plugins
                .retain(|p| !p.eq_ignore_ascii_case(&name) && !p.eq_ignore_ascii_case(&stem));
            if enabled {
                prof.plugins.push(name);
            }
            profile_dirty = true;
        }
        if let Some((name, delta)) = move_m3 {
            let prof = self.profiles.active_myth3_mut();
            let stem = Path::new(&name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            if move_ordered_list_item(&mut prof.plugins, &name, delta)
                || move_ordered_list_item(&mut prof.plugins, &stem, delta)
            {
                profile_dirty = true;
            }
        }
        if profile_dirty {
            self.save_profiles(config_dir, notice);
        }
    }
}

fn render_m3_inspector(
    ui: &mut egui::Ui,
    height: f32,
    selected: &Option<SelectedItem>,
    catalog: &M3PluginCatalog,
    ballistic_disabled_reason: Option<&str>,
    notice: &mut PluginsTabNotice,
) {
    let palette = LauncherPalette::for_ui(ui);
    egui::ScrollArea::vertical()
        .id_salt("m3_inspector_scroll")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| match selected {
            Some(SelectedItem::M3Patch(path)) => {
                ui.label(
                    RichText::new("ffPatch.tag")
                        .size(15.0)
                        .strong()
                        .color(palette.heading_text),
                );
                ui.add_space(6.0);
                pill_badge(
                    ui,
                    "Protected Base Patch",
                    palette.info_banner_bg,
                    palette.info_banner_border,
                    palette.info_banner_text,
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Myth III's base patch archive is loaded automatically and cannot be disabled or overwritten.",
                    )
                    .small()
                    .color(palette.secondary_text),
                );
                if let Some(parent) = path.parent() {
                    ui.add_space(10.0);
                    if ui.button("Open Folder").clicked()
                        && let Err(err) = open_in_os(parent)
                    {
                        notice.error = Some(err);
                    }
                }
            }
            Some(SelectedItem::M3Plugin(path)) => {
                let Some(entry) = catalog.plugins.iter().find(|p| &p.path == path) else {
                    render_empty_inspector(ui, &palette);
                    return;
                };
                let title = if entry.header_name.is_empty() {
                    entry.file_name.as_str()
                } else {
                    entry.header_name.as_str()
                };
                ui.label(
                    RichText::new(title)
                        .size(15.0)
                        .strong()
                        .color(palette.heading_text),
                );
                ui.label(
                    RichText::new(&entry.file_name)
                        .small()
                        .monospace()
                        .color(palette.muted_text),
                );
                ui.add_space(6.0);
                pill_badge(
                    ui,
                    "Myth III Plugin (.tag)",
                    palette.info_banner_bg,
                    palette.info_banner_border,
                    palette.info_banner_text,
                );
                ui.add_space(8.0);
                egui::Grid::new("m3_plugin_meta")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        meta_row(ui, "Version", &entry.version.to_string(), &palette);
                        meta_row(
                            ui,
                            "Checksum",
                            &format!("0x{:08x}", entry.checksum),
                            &palette,
                        );
                        meta_row(ui, "Size", &format_bytes(entry.file_size), &palette);
                        meta_row(ui, "Maps", &entry.map_count.to_string(), &palette);
                    });

                if !entry.map_names.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Maps")
                            .small()
                            .strong()
                            .color(palette.heading_text),
                    );
                    for name in entry.map_names.iter().take(12) {
                        ui.label(
                            RichText::new(format!("• {name}"))
                                .small()
                                .color(palette.secondary_text),
                        );
                    }
                    if entry.map_names.len() > 12 {
                        ui.label(
                            RichText::new(format!(
                                "+ {} more map(s)",
                                entry.map_names.len() - 12
                            ))
                            .small()
                            .italics()
                            .color(palette.muted_text),
                        );
                    }
                }

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    let ballistic_resp = ui
                        .add_enabled(
                            ballistic_disabled_reason.is_none(),
                            egui::Button::new("Open in Ballistic"),
                        )
                        .on_hover_text(
                            "Open this Myth III .tag plugin in Mandrake Ballistic Editor",
                        );
                    if let Some(reason) = ballistic_disabled_reason {
                        ballistic_resp.clone().on_disabled_hover_text(reason);
                    }
                    if ballistic_resp.clicked() {
                        notice.open_in_ballistic = Some((Game::Myth3, entry.path.clone()));
                    }
                    if let Some(parent) = entry.path.parent()
                        && ui.button("Open Folder").clicked()
                        && let Err(err) = open_in_os(parent)
                    {
                        notice.error = Some(err);
                    }
                });
            }
            _ => render_empty_inspector(ui, &palette),
        });
}
