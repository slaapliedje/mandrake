use std::path::Path;

use egui::{CornerRadius, Margin, RichText, Stroke};
use mandrake_conf::plugins::{EnhancementMode, TflPluginProfile};
use mandrake_tag::plugin_catalog::{
    TflEnhancementEntry, TflEnhancementSource, TflGorEntry, TflPluginCatalog,
};
use mandrake_tag::tfl::Game;

use super::widgets::{
    find_ci_index, meta_row, pill_badge, render_empty_inspector, render_preset_badge,
    render_preset_inspector_section, render_reorder_controls, render_scanning_placeholder,
    render_selectable_row_frame, split_list_and_inspector,
};
use super::{
    PluginsTabNotice, PluginsTabState, SelectedItem, TflCategoryFilter, move_ordered_list_item,
    set_ordered_list_member,
};
use crate::folders::GlobalGameFolders;
use crate::format_bytes;
use crate::os_integration::open_in_os;
use crate::presets_sync::PresetIndex;
use crate::theme::LauncherPalette;

impl PluginsTabState {
    pub(super) fn render_tfl_view(
        &mut self,
        ui: &mut egui::Ui,
        config_dir: &Path,
        folders: &GlobalGameFolders,
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        let tfl_dir = folders.effective_dir(Game::Tfl).map(Path::to_path_buf);
        let m2_dir = folders.effective_dir(Game::Myth2).map(Path::to_path_buf);
        let (catalog_arc, scanning) =
            self.ensure_tfl_catalog(tfl_dir.as_deref(), m2_dir.as_deref(), ui.ctx());
        let preset_index = self.ensure_preset_index(config_dir, folders, ui.ctx());
        let empty_catalog = TflPluginCatalog::default();
        let catalog = catalog_arc.as_deref().unwrap_or(&empty_catalog);

        let mut profile_dirty = false;
        {
            let profile: &mut TflPluginProfile = self.profiles.active_tfl_mut();
            egui::Frame::group(ui.style())
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .inner_margin(Margin::symmetric(12, 8))
                .corner_radius(CornerRadius::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Enhancements:")
                                .small()
                                .strong()
                                .color(palette.secondary_text),
                        );
                        for mode in [
                            EnhancementMode::Auto,
                            EnhancementMode::None,
                            EnhancementMode::Custom,
                        ] {
                            if ui
                                .selectable_label(
                                    profile.enhancement_mode == mode,
                                    RichText::new(mode.label()).small(),
                                )
                                .clicked()
                                && profile.enhancement_mode != mode
                            {
                                profile.enhancement_mode = mode;
                                profile_dirty = true;
                            }
                        }

                        ui.separator();
                        let loose = catalog.local_loose_file_count;
                        let loose_text = if loose == 0 {
                            "tags/Local/: no loose overrides".to_owned()
                        } else {
                            format!("tags/Local/: {loose} loose tag file(s)")
                        };
                        ui.label(RichText::new(loose_text).small().color(palette.muted_text));
                    });
                });
        }
        ui.add_space(8.0);

        self.render_action_bar(
            ui,
            Game::Tfl,
            tfl_dir.as_deref(),
            config_dir,
            folders,
            notice,
        );
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            for filter in TflCategoryFilter::ALL {
                let count = match filter {
                    TflCategoryFilter::All => {
                        catalog.enhancement_packs.len() + catalog.gor_files.len()
                    }
                    TflCategoryFilter::Enhancements => catalog.enhancement_packs.len(),
                    TflCategoryFilter::GorArchives => catalog.gor_files.len(),
                };
                if ui
                    .selectable_label(
                        self.tfl_filter == filter,
                        RichText::new(format!("{} ({count})", filter.label())).small(),
                    )
                    .clicked()
                {
                    self.tfl_filter = filter;
                }
            }
        });
        ui.add_space(6.0);

        let query = self.search.trim().to_ascii_lowercase();
        let active_profile = self.profiles.active_tfl().cloned().unwrap_or_default();

        let mut enhancements: Vec<&TflEnhancementEntry> = if matches!(
            self.tfl_filter,
            TflCategoryFilter::All | TflCategoryFilter::Enhancements
        ) {
            catalog
                .enhancement_packs
                .iter()
                .filter(|e| {
                    query.is_empty()
                        || e.plugin_name.to_ascii_lowercase().contains(&query)
                        || e.file_name.to_ascii_lowercase().contains(&query)
                })
                .collect()
        } else {
            Vec::new()
        };
        if active_profile.enhancement_mode == EnhancementMode::Custom {
            let order = &active_profile.enhancement_packs;
            enhancements.sort_by(|a, b| {
                let ra = find_ci_index(order, &a.plugin_name).unwrap_or(usize::MAX);
                let rb = find_ci_index(order, &b.plugin_name).unwrap_or(usize::MAX);
                ra.cmp(&rb).then_with(|| {
                    a.plugin_name
                        .to_ascii_lowercase()
                        .cmp(&b.plugin_name.to_ascii_lowercase())
                })
            });
        }

        let gors: Vec<&TflGorEntry> = if matches!(
            self.tfl_filter,
            TflCategoryFilter::All | TflCategoryFilter::GorArchives
        ) {
            catalog
                .gor_files
                .iter()
                .filter(|g| {
                    query.is_empty()
                        || g.file_name.to_ascii_lowercase().contains(&query)
                        || g.archive_name.to_ascii_lowercase().contains(&query)
                })
                .collect()
        } else {
            Vec::new()
        };

        if !matches!(
            self.selected,
            Some(SelectedItem::TflEnhancement(_) | SelectedItem::TflGor(_))
        ) {
            self.selected = enhancements
                .first()
                .map(|e| SelectedItem::TflEnhancement(e.path.clone()))
                .or_else(|| gors.first().map(|g| SelectedItem::TflGor(g.path.clone())));
        }

        let mut toggle_enhancement: Option<(String, bool)> = None;
        let mut move_enhancement: Option<(String, i32)> = None;
        let mut set_external_plugin_list: Option<Option<String>> = None;
        let mut set_external_plugin_inspector: Option<Option<String>> = None;
        let selected_snapshot = self.selected.clone();
        let mut next_selected = self.selected.clone();

        split_list_and_inspector(
            ui,
            &palette,
            |ui, inner_h| {
                if tfl_dir.is_none() {
                    ui.label(
                        RichText::new(
                            "Configure your TFL data folder in Games & Folders to browse archives and packs.",
                        )
                        .color(palette.muted_text),
                    );
                } else if scanning && catalog_arc.is_none() {
                    render_scanning_placeholder(ui, &palette);
                } else if enhancements.is_empty() && gors.is_empty() {
                    ui.label(
                        RichText::new("No TFL archives or enhancement packs found.")
                            .italics()
                            .color(palette.muted_text),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("tfl_plugin_list")
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for &pack in &enhancements {
                                let is_selected = matches!(
                                    &next_selected,
                                    Some(SelectedItem::TflEnhancement(p)) if p == &pack.path
                                );
                                let resp = render_selectable_row_frame(
                                    ui,
                                    ("tfl_enh_row", &pack.path),
                                    is_selected,
                                    &palette,
                                    |ui| {
                                        match active_profile.enhancement_mode {
                                            EnhancementMode::Custom => {
                                                let pos = find_ci_index(
                                                    &active_profile.enhancement_packs,
                                                    &pack.plugin_name,
                                                );
                                                let mut enabled = pos.is_some();
                                                if ui.checkbox(&mut enabled, "").changed() {
                                                    toggle_enhancement =
                                                        Some((pack.plugin_name.clone(), enabled));
                                                }
                                                if let Some(idx) = pos
                                                    && let Some(delta) = render_reorder_controls(
                                                        ui,
                                                        idx,
                                                        active_profile.enhancement_packs.len(),
                                                        &palette,
                                                    )
                                                {
                                                    move_enhancement =
                                                        Some((pack.plugin_name.clone(), delta));
                                                }
                                            }
                                            EnhancementMode::Auto => {
                                                pill_badge(
                                                    ui,
                                                    "Auto",
                                                    palette.info_banner_bg,
                                                    palette.info_banner_border,
                                                    palette.info_banner_text,
                                                );
                                            }
                                            EnhancementMode::None => {
                                                pill_badge(
                                                    ui,
                                                    "Off",
                                                    palette.card_bg,
                                                    palette.card_border,
                                                    palette.muted_text,
                                                );
                                            }
                                        }
                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&pack.plugin_name)
                                                    .strong()
                                                    .color(palette.body_text),
                                            )
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            next_selected = Some(SelectedItem::TflEnhancement(
                                                pack.path.clone(),
                                            ));
                                        }
                                        let src_label = match pack.source {
                                            TflEnhancementSource::TflDir => "TFL",
                                            TflEnhancementSource::Myth2Fallback => "Myth II",
                                        };
                                        pill_badge(
                                            ui,
                                            src_label,
                                            palette.card_bg,
                                            palette.card_border,
                                            palette.secondary_text,
                                        );
                                        if let Some(preset_info) = preset_index.lookup(
                                            Game::Tfl,
                                            &pack.plugin_name,
                                            Some(&pack.file_name),
                                            Some(pack.checksum),
                                        ) {
                                            render_preset_badge(ui, &preset_info, &palette);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format_bytes(pack.file_size))
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                ui.label(
                                                    RichText::new(pack.kind.label())
                                                        .small()
                                                        .color(palette.secondary_text),
                                                );
                                            },
                                        );
                                    },
                                );
                                if resp.clicked() {
                                    next_selected =
                                        Some(SelectedItem::TflEnhancement(pack.path.clone()));
                                }
                                ui.add_space(4.0);
                            }

                            for &gor in &gors {
                                let is_selected = matches!(
                                    &next_selected,
                                    Some(SelectedItem::TflGor(p)) if p == &gor.path
                                );
                                let is_external_plugin =
                                    !gor.is_stock && is_in_tfl_plugins_dir(&gor.path);
                                let is_active_plugin =
                                    is_active_tfl_external_plugin(&active_profile, gor);
                                let resp = render_selectable_row_frame(
                                    ui,
                                    ("tfl_gor_row", &gor.path),
                                    is_selected,
                                    &palette,
                                    |ui| {
                                        if is_external_plugin {
                                            let mut enabled = is_active_plugin;
                                            if ui
                                                .checkbox(&mut enabled, "")
                                                .on_hover_text(
                                                    "Activate this TFL external plugin for Single Player \
                                                     and default Multiplayer (at most one active at a time)",
                                                )
                                                .changed()
                                            {
                                                set_external_plugin_list =
                                                    Some(enabled.then(|| gor.file_name.clone()));
                                            }
                                        }
                                        if gor.is_stock {
                                            pill_badge(
                                                ui,
                                                "Stock",
                                                palette.info_banner_bg,
                                                palette.info_banner_border,
                                                palette.info_banner_text,
                                            );
                                        } else if is_external_plugin {
                                            pill_badge(
                                                ui,
                                                "Plugin",
                                                palette.card_bg,
                                                palette.card_border,
                                                palette.secondary_text,
                                            );
                                            if is_active_plugin {
                                                pill_badge(
                                                    ui,
                                                    "Active",
                                                    palette.selected_badge_bg,
                                                    palette.selected_badge_border,
                                                    palette.selected_badge_text,
                                                );
                                            }
                                        } else {
                                            pill_badge(
                                                ui,
                                                "Custom",
                                                palette.selected_badge_bg,
                                                palette.selected_badge_border,
                                                palette.selected_badge_text,
                                            );
                                        }
                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&gor.file_name)
                                                    .strong()
                                                    .color(palette.body_text),
                                            )
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            next_selected =
                                                Some(SelectedItem::TflGor(gor.path.clone()));
                                        }
                                        let gor_name = if gor.archive_name.trim().is_empty() {
                                            gor.file_name.as_str()
                                        } else {
                                            gor.archive_name.as_str()
                                        };
                                        if let Some(preset_info) = preset_index.lookup(
                                            Game::Tfl,
                                            gor_name,
                                            Some(&gor.file_name),
                                            None,
                                        ) {
                                            render_preset_badge(ui, &preset_info, &palette);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format_bytes(gor.file_size))
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} tags",
                                                        gor.tag_count
                                                    ))
                                                    .small()
                                                    .color(palette.secondary_text),
                                                );
                                            },
                                        );
                                    },
                                );
                                if resp.clicked() {
                                    next_selected = Some(SelectedItem::TflGor(gor.path.clone()));
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
            },
            |ui, inner_h| {
                render_tfl_inspector(
                    ui,
                    inner_h,
                    &selected_snapshot,
                    catalog,
                    &active_profile,
                    &preset_index,
                    &mut set_external_plugin_inspector,
                    notice,
                );
            },
        );
        self.selected = next_selected;

        if let Some(next_plugin) = set_external_plugin_list.or(set_external_plugin_inspector) {
            let prof = self.profiles.active_tfl_mut();
            if prof.external_plugin != next_plugin {
                prof.external_plugin = next_plugin;
                profile_dirty = true;
            }
        }
        if let Some((name, enabled)) = toggle_enhancement {
            let prof = self.profiles.active_tfl_mut();
            set_ordered_list_member(&mut prof.enhancement_packs, &name, enabled);
            profile_dirty = true;
        }
        if let Some((name, delta)) = move_enhancement {
            let prof = self.profiles.active_tfl_mut();
            if move_ordered_list_item(&mut prof.enhancement_packs, &name, delta) {
                profile_dirty = true;
            }
        }
        if profile_dirty {
            self.save_profiles(config_dir, notice);
        }
    }
}

fn is_in_tfl_plugins_dir(path: &Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("plugins"))
}

fn is_active_tfl_external_plugin(profile: &TflPluginProfile, gor: &TflGorEntry) -> bool {
    if gor.is_stock || !is_in_tfl_plugins_dir(&gor.path) {
        return false;
    }
    let Some(active) = profile
        .external_plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if gor.file_name.eq_ignore_ascii_case(active) {
        return true;
    }
    if gor
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(active))
    {
        return true;
    }
    let archive_name = gor.archive_name.trim();
    !archive_name.is_empty() && archive_name.eq_ignore_ascii_case(active)
}

#[allow(clippy::too_many_arguments)]
fn render_tfl_inspector(
    ui: &mut egui::Ui,
    height: f32,
    selected: &Option<SelectedItem>,
    catalog: &TflPluginCatalog,
    active_profile: &TflPluginProfile,
    preset_index: &PresetIndex,
    set_external_plugin: &mut Option<Option<String>>,
    notice: &mut PluginsTabNotice,
) {
    let palette = LauncherPalette::for_ui(ui);
    egui::ScrollArea::vertical()
        .id_salt("tfl_inspector_scroll")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| match selected {
            Some(SelectedItem::TflEnhancement(path)) => {
                let Some(pack) = catalog.enhancement_packs.iter().find(|p| &p.path == path) else {
                    render_empty_inspector(ui, &palette);
                    return;
                };
                ui.label(
                    RichText::new(&pack.plugin_name)
                        .size(15.0)
                        .strong()
                        .color(palette.heading_text),
                );
                ui.label(
                    RichText::new(&pack.file_name)
                        .small()
                        .monospace()
                        .color(palette.muted_text),
                );
                ui.add_space(6.0);
                let src = match pack.source {
                    TflEnhancementSource::TflDir => "TFL plugins/",
                    TflEnhancementSource::Myth2Fallback => "Myth II plugins/ fallback",
                };
                pill_badge(
                    ui,
                    pack.kind.label(),
                    palette.info_banner_bg,
                    palette.info_banner_border,
                    palette.info_banner_text,
                );
                ui.add_space(8.0);
                egui::Grid::new("tfl_enh_meta")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        meta_row(ui, "Source", src, &palette);
                        meta_row(ui, "Version", &pack.version.to_string(), &palette);
                        meta_row(
                            ui,
                            "Checksum",
                            &format!("0x{:08x}", pack.checksum),
                            &palette,
                        );
                        meta_row(ui, "Size", &format_bytes(pack.file_size), &palette);
                    });
                let preset_info = preset_index.lookup(
                    Game::Tfl,
                    &pack.plugin_name,
                    Some(&pack.file_name),
                    Some(pack.checksum),
                );
                render_preset_inspector_section(ui, preset_info.as_ref(), &palette);
                if let Some(parent) = pack.path.parent() {
                    ui.add_space(10.0);
                    if ui.button("Open Folder").clicked()
                        && let Err(err) = open_in_os(parent)
                    {
                        notice.error = Some(err);
                    }
                }
            }
            Some(SelectedItem::TflGor(path)) => {
                let Some(gor) = catalog.gor_files.iter().find(|g| &g.path == path) else {
                    render_empty_inspector(ui, &palette);
                    return;
                };
                ui.label(
                    RichText::new(&gor.file_name)
                        .size(15.0)
                        .strong()
                        .color(palette.heading_text),
                );
                if !gor.archive_name.is_empty() {
                    ui.label(
                        RichText::new(&gor.archive_name)
                            .small()
                            .monospace()
                            .color(palette.muted_text),
                    );
                }
                ui.add_space(6.0);
                let is_external_plugin = !gor.is_stock && is_in_tfl_plugins_dir(&gor.path);
                let is_active_plugin = is_active_tfl_external_plugin(active_profile, gor);
                ui.horizontal_wrapped(|ui| {
                    pill_badge(
                        ui,
                        if gor.is_stock {
                            "Stock TFL Archive"
                        } else if is_external_plugin {
                            "TFL Plugin"
                        } else {
                            "Custom .gor Archive"
                        },
                        palette.info_banner_bg,
                        palette.info_banner_border,
                        palette.info_banner_text,
                    );
                    if is_active_plugin {
                        pill_badge(
                            ui,
                            "Active",
                            palette.selected_badge_bg,
                            palette.selected_badge_border,
                            palette.selected_badge_text,
                        );
                    }
                });
                ui.add_space(8.0);
                egui::Grid::new("tfl_gor_meta")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        meta_row(ui, "Tags", &gor.tag_count.to_string(), &palette);
                        meta_row(ui, "Size", &format_bytes(gor.file_size), &palette);
                        if is_external_plugin {
                            meta_row(
                                ui,
                                "Status",
                                if is_active_plugin {
                                    "Active for Single Player / default Multiplayer"
                                } else {
                                    "Inactive (available in Multiplayer Game Options)"
                                },
                                &palette,
                            );
                        }
                    });
                if is_external_plugin {
                    ui.add_space(8.0);
                    let button_label = if is_active_plugin {
                        "Deactivate"
                    } else {
                        "Activate for Single Player"
                    };
                    if ui.button(button_label).clicked() {
                        *set_external_plugin =
                            Some((!is_active_plugin).then(|| gor.file_name.clone()));
                    }
                }
                let gor_name = if gor.archive_name.trim().is_empty() {
                    gor.file_name.as_str()
                } else {
                    gor.archive_name.as_str()
                };
                let preset_info =
                    preset_index.lookup(Game::Tfl, gor_name, Some(&gor.file_name), None);
                render_preset_inspector_section(ui, preset_info.as_ref(), &palette);
                if let Some(parent) = gor.path.parent() {
                    ui.add_space(10.0);
                    if ui.button("Open Folder").clicked()
                        && let Err(err) = open_in_os(parent)
                    {
                        notice.error = Some(err);
                    }
                }
            }
            _ => render_empty_inspector(ui, &palette),
        });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn gor_entry(path: &str, file_name: &str, archive_name: &str, is_stock: bool) -> TflGorEntry {
        TflGorEntry {
            path: PathBuf::from(path),
            file_name: file_name.to_owned(),
            archive_name: archive_name.to_owned(),
            tag_count: 10,
            file_size: 4096,
            is_stock,
        }
    }

    #[test]
    fn active_external_plugin_matches_only_plugins_dir_entries_case_insensitively() {
        let plugin = gor_entry(
            "tfl/tags/plugins/FallenCampaign.gor",
            "FallenCampaign.gor",
            "The Fallen Campaign",
            false,
        );
        let stock = gor_entry("tfl/tags/TAGS.GOR", "TAGS.GOR", "public.gor", true);
        let custom_root = gor_entry(
            "tfl/tags/FallenCampaign.gor",
            "FallenCampaign.gor",
            "The Fallen Campaign",
            false,
        );

        let mut profile = TflPluginProfile::default();
        assert!(!is_active_tfl_external_plugin(&profile, &plugin));

        profile.external_plugin = Some("fallencampaign.gor".to_owned());
        assert!(is_active_tfl_external_plugin(&profile, &plugin));
        assert!(!is_active_tfl_external_plugin(&profile, &stock));
        assert!(!is_active_tfl_external_plugin(&profile, &custom_root));

        profile.external_plugin = Some("FALLENCAMPAIGN".to_owned());
        assert!(is_active_tfl_external_plugin(&profile, &plugin));

        profile.external_plugin = Some("the fallen campaign".to_owned());
        assert!(is_active_tfl_external_plugin(&profile, &plugin));

        profile.external_plugin = Some("other.gor".to_owned());
        assert!(!is_active_tfl_external_plugin(&profile, &plugin));
    }
}
