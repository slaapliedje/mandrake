use std::path::Path;

use egui::{CornerRadius, Margin, RichText, Stroke};
use mandrake_conf::plugins::{AddonChoice, EnhancementMode, Myth2PluginProfile};
use mandrake_tag::plugin_catalog::{Myth2PluginInfo, Myth2PluginKind, PluginSource};
use mandrake_tag::tfl::Game;

use super::widgets::{
    addon_choice_combo, contains_ci, find_ci_index, meta_row, pill_badge, render_addon_row_pill,
    render_empty_inspector, render_preset_badge, render_preset_inspector_section,
    render_reorder_controls, render_scanning_placeholder, render_selectable_row_frame,
    split_list_and_inspector,
};
use super::{
    Myth2CategoryFilter, PluginsTabNotice, PluginsTabState, SelectedItem, move_ordered_list_item,
    set_disabled_flag, set_ordered_list_member,
};
use crate::folders::GlobalGameFolders;
use crate::format_bytes;
use crate::os_integration::open_in_os;
use crate::presets_sync::LocalPresetInfo;
use crate::theme::LauncherPalette;

enum Myth2QuickAssign {
    Interface(String),
    Formations(String),
    Camera(String),
    Metaserver(String),
}

impl PluginsTabState {
    pub(super) fn render_myth2_view(
        &mut self,
        ui: &mut egui::Ui,
        config_dir: &Path,
        folders: &GlobalGameFolders,
        ballistic_disabled_reason: Option<&str>,
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        let m2_dir = folders.effective_dir(Game::Myth2).map(Path::to_path_buf);
        let (plugins_arc, scanning) =
            self.ensure_myth2_catalog(m2_dir.as_deref(), config_dir, ui.ctx());
        let preset_index = self.ensure_preset_index(config_dir, folders, ui.ctx());
        let plugins: &[Myth2PluginInfo] = plugins_arc.as_deref().unwrap_or(&[]);
        let local_loose_tag_count = self.myth2_local_loose_tag_count(m2_dir.as_deref(), config_dir);

        let mut profile_dirty = false;
        self.render_myth2_quick_selectors(ui, plugins, local_loose_tag_count, &mut profile_dirty);
        ui.add_space(6.0);

        self.render_myth2_registry_panel(ui, config_dir, m2_dir.as_deref(), plugins, notice);
        ui.add_space(6.0);

        self.render_action_bar(
            ui,
            Game::Myth2,
            m2_dir.as_deref(),
            config_dir,
            folders,
            notice,
        );
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for filter in Myth2CategoryFilter::ALL {
                let count = plugins.iter().filter(|p| filter.matches(p.kind)).count();
                let label = format!("{} ({count})", filter.label());
                if ui
                    .selectable_label(self.myth2_filter == filter, RichText::new(label).small())
                    .clicked()
                {
                    self.myth2_filter = filter;
                }
            }
        });
        ui.add_space(6.0);

        let query = self.search.trim().to_ascii_lowercase();
        let active_profile = self.profiles.active_myth2().cloned().unwrap_or_default();

        let mut filtered: Vec<&Myth2PluginInfo> = plugins
            .iter()
            .filter(|p| self.myth2_filter.matches(p.kind))
            .filter(|p| {
                query.is_empty()
                    || p.plugin_name.to_ascii_lowercase().contains(&query)
                    || p.file_name.to_ascii_lowercase().contains(&query)
                    || p.kind.label().to_ascii_lowercase().contains(&query)
            })
            .collect();

        if active_profile.enhancement_mode == EnhancementMode::Custom {
            let order = &active_profile.enhancement_packs;
            filtered.sort_by(|a, b| {
                let rank = |p: &Myth2PluginInfo| -> (u8, usize) {
                    if p.kind.is_enhancement() {
                        if let Some(pos) = find_ci_index(order, &p.plugin_name)
                            .or_else(|| find_ci_index(order, &p.file_name))
                        {
                            (0, pos)
                        } else {
                            (1, usize::MAX)
                        }
                    } else {
                        (2, usize::MAX)
                    }
                };
                rank(a).cmp(&rank(b)).then_with(|| {
                    a.plugin_name
                        .to_ascii_lowercase()
                        .cmp(&b.plugin_name.to_ascii_lowercase())
                })
            });
        }

        if let Some(SelectedItem::Myth2(path)) = &self.selected {
            if !plugins.iter().any(|p| &p.path == path) {
                self.selected = filtered
                    .first()
                    .map(|p| SelectedItem::Myth2(p.path.clone()));
            }
        } else {
            self.selected = filtered
                .first()
                .map(|p| SelectedItem::Myth2(p.path.clone()));
        }

        let mut toggle_disabled: Option<(String, bool)> = None;
        let mut toggle_enhancement: Option<(String, bool)> = None;
        let mut move_enhancement: Option<(String, i32)> = None;
        let mut quick_assign: Option<Myth2QuickAssign> = None;

        let selected_snapshot = self.selected.clone();
        let mut next_selected = self.selected.clone();

        split_list_and_inspector(
            ui,
            &palette,
            |ui, inner_h| {
                if m2_dir.is_none() {
                    ui.label(
                        RichText::new(
                            "Configure your Myth II data folder in Games & Folders to browse installed plugins.",
                        )
                        .color(palette.muted_text),
                    );
                } else if scanning && plugins.is_empty() {
                    render_scanning_placeholder(ui, &palette);
                } else if filtered.is_empty() {
                    ui.label(
                        RichText::new("No plugins match the current filter.")
                            .italics()
                            .color(palette.muted_text),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("myth2_plugin_list")
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for &info in &filtered {
                                let is_selected = matches!(
                                    &next_selected,
                                    Some(SelectedItem::Myth2(p)) if p == &info.path
                                );
                                let resp = render_selectable_row_frame(
                                    ui,
                                    ("myth2_row", &info.path),
                                    is_selected,
                                    &palette,
                                    |ui| {
                                        match info.kind {
                                            Myth2PluginKind::RequiredPatch => {
                                                pill_badge(
                                                    ui,
                                                    "Locked",
                                                    palette.info_banner_bg,
                                                    palette.info_banner_border,
                                                    palette.info_banner_text,
                                                )
                                                .on_hover_text(
                                                    "Required Myth II patch (always loaded)",
                                                );
                                            }
                                            Myth2PluginKind::MapsetOrCampaign
                                            | Myth2PluginKind::Tagset
                                            | Myth2PluginKind::TflUnityPatch => {
                                                let mut enabled = !contains_ci(
                                                    &active_profile.disabled_plugins,
                                                    &info.plugin_name,
                                                );
                                                if ui.checkbox(&mut enabled, "").changed() {
                                                    toggle_disabled =
                                                        Some((info.plugin_name.clone(), enabled));
                                                }
                                            }
                                            Myth2PluginKind::EnhancementDetail
                                            | Myth2PluginKind::EnhancementHdSprites => {
                                                match active_profile.enhancement_mode {
                                                    EnhancementMode::Custom => {
                                                        let pos = find_ci_index(
                                                            &active_profile.enhancement_packs,
                                                            &info.plugin_name,
                                                        );
                                                        let mut enabled = pos.is_some();
                                                        if ui.checkbox(&mut enabled, "").changed() {
                                                            toggle_enhancement = Some((
                                                                info.plugin_name.clone(),
                                                                enabled,
                                                            ));
                                                        }
                                                        if let Some(idx) = pos
                                                            && let Some(delta) =
                                                                render_reorder_controls(
                                                                    ui,
                                                                    idx,
                                                                    active_profile
                                                                        .enhancement_packs
                                                                        .len(),
                                                                    &palette,
                                                                )
                                                        {
                                                            move_enhancement = Some((
                                                                info.plugin_name.clone(),
                                                                delta,
                                                            ));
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
                                            }
                                            Myth2PluginKind::Interface => {
                                                let active = active_profile
                                                    .interface
                                                    .as_deref()
                                                    .is_some_and(|s| {
                                                        s.eq_ignore_ascii_case(&info.plugin_name)
                                                            || s.eq_ignore_ascii_case(
                                                                &info.file_name,
                                                            )
                                                    });
                                                if active {
                                                    pill_badge(
                                                        ui,
                                                        "Active",
                                                        palette.selected_badge_bg,
                                                        palette.selected_badge_border,
                                                        palette.selected_badge_text,
                                                    );
                                                } else {
                                                    pill_badge(
                                                        ui,
                                                        "UI",
                                                        palette.card_bg,
                                                        palette.card_border,
                                                        palette.secondary_text,
                                                    );
                                                }
                                            }
                                            Myth2PluginKind::AddonFormations => {
                                                let active = matches!(
                                                    &active_profile.formation_addon,
                                                    AddonChoice::Named(n)
                                                        if n.eq_ignore_ascii_case(&info.plugin_name)
                                                            || n.eq_ignore_ascii_case(&info.file_name)
                                                );
                                                render_addon_row_pill(
                                                    ui,
                                                    active,
                                                    &active_profile.formation_addon,
                                                    &palette,
                                                );
                                            }
                                            Myth2PluginKind::AddonCamera => {
                                                let active = matches!(
                                                    &active_profile.camera_addon,
                                                    AddonChoice::Named(n)
                                                        if n.eq_ignore_ascii_case(&info.plugin_name)
                                                            || n.eq_ignore_ascii_case(&info.file_name)
                                                );
                                                render_addon_row_pill(
                                                    ui,
                                                    active,
                                                    &active_profile.camera_addon,
                                                    &palette,
                                                );
                                            }
                                            Myth2PluginKind::AddonOther => {
                                                pill_badge(
                                                    ui,
                                                    "Add-on",
                                                    palette.card_bg,
                                                    palette.card_border,
                                                    palette.secondary_text,
                                                );
                                            }
                                            Myth2PluginKind::Metaserver => {
                                                let active = active_profile
                                                    .metaserver
                                                    .as_deref()
                                                    .is_some_and(|s| {
                                                        s.eq_ignore_ascii_case(&info.plugin_name)
                                                            || s.eq_ignore_ascii_case(
                                                                &info.file_name,
                                                            )
                                                    });
                                                if active {
                                                    pill_badge(
                                                        ui,
                                                        "Active",
                                                        palette.selected_badge_bg,
                                                        palette.selected_badge_border,
                                                        palette.selected_badge_text,
                                                    );
                                                } else {
                                                    pill_badge(
                                                        ui,
                                                        "Meta",
                                                        palette.card_bg,
                                                        palette.card_border,
                                                        palette.secondary_text,
                                                    );
                                                }
                                            }
                                        }

                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&info.plugin_name)
                                                    .strong()
                                                    .color(palette.body_text),
                                            )
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            next_selected =
                                                Some(SelectedItem::Myth2(info.path.clone()));
                                        }

                                        if !info.missing_dependencies.is_empty() {
                                            pill_badge(
                                                ui,
                                                "Missing Dep",
                                                palette.error_banner_bg,
                                                palette.error_banner_border,
                                                palette.error_banner_text,
                                            );
                                        }
                                        if info.source == PluginSource::Downloaded {
                                            pill_badge(
                                                ui,
                                                "DL",
                                                palette.warn_banner_bg,
                                                palette.warn_banner_border,
                                                palette.warn_banner_text,
                                            )
                                            .on_hover_text("Downloaded plugin");
                                        }
                                        if let Some(preset_info) = preset_index.lookup(
                                            Game::Myth2,
                                            &info.plugin_name,
                                            Some(&info.file_name),
                                            Some(info.checksum),
                                        ) {
                                            render_preset_badge(ui, &preset_info, &palette);
                                        }

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format_bytes(info.file_size))
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                ui.label(
                                                    RichText::new(info.kind.label())
                                                        .small()
                                                        .color(palette.secondary_text),
                                                );
                                            },
                                        );
                                    });

                                if resp.clicked() {
                                    next_selected = Some(SelectedItem::Myth2(info.path.clone()));
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
            },
            |ui, inner_h| {
                let selected_info = match &selected_snapshot {
                    Some(SelectedItem::Myth2(path)) => plugins.iter().find(|p| &p.path == path),
                    _ => None,
                };
                let preset_info = selected_info.and_then(|info| {
                    preset_index.lookup(
                        Game::Myth2,
                        &info.plugin_name,
                        Some(&info.file_name),
                        Some(info.checksum),
                    )
                });
                render_myth2_inspector(
                    ui,
                    inner_h,
                    selected_info,
                    preset_info.as_ref(),
                    ballistic_disabled_reason,
                    &mut quick_assign,
                    notice,
                );
            },
        );
        self.selected = next_selected;

        if let Some((name, enabled)) = toggle_disabled {
            let prof = self.profiles.active_myth2_mut();
            set_disabled_flag(&mut prof.disabled_plugins, &name, !enabled);
            profile_dirty = true;
        }
        if let Some((name, enabled)) = toggle_enhancement {
            let prof = self.profiles.active_myth2_mut();
            set_ordered_list_member(&mut prof.enhancement_packs, &name, enabled);
            profile_dirty = true;
        }
        if let Some((name, delta)) = move_enhancement {
            let prof = self.profiles.active_myth2_mut();
            if move_ordered_list_item(&mut prof.enhancement_packs, &name, delta) {
                profile_dirty = true;
            }
        }
        if let Some(action) = quick_assign {
            let prof = self.profiles.active_myth2_mut();
            match action {
                Myth2QuickAssign::Interface(name) => prof.interface = Some(name),
                Myth2QuickAssign::Formations(name) => {
                    prof.formation_addon = AddonChoice::Named(name)
                }
                Myth2QuickAssign::Camera(name) => prof.camera_addon = AddonChoice::Named(name),
                Myth2QuickAssign::Metaserver(name) => prof.metaserver = Some(name),
            }
            profile_dirty = true;
        }

        if profile_dirty {
            self.save_profiles(config_dir, notice);
        }
    }

    fn render_myth2_quick_selectors(
        &mut self,
        ui: &mut egui::Ui,
        plugins: &[Myth2PluginInfo],
        local_loose_tag_count: usize,
        dirty: &mut bool,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        let interface_plugins: Vec<&str> = plugins
            .iter()
            .filter(|p| p.kind == Myth2PluginKind::Interface)
            .map(|p| p.plugin_name.as_str())
            .collect();
        let formation_plugins: Vec<&str> = plugins
            .iter()
            .filter(|p| p.kind == Myth2PluginKind::AddonFormations)
            .map(|p| p.plugin_name.as_str())
            .collect();
        let camera_plugins: Vec<&str> = plugins
            .iter()
            .filter(|p| p.kind == Myth2PluginKind::AddonCamera)
            .map(|p| p.plugin_name.as_str())
            .collect();
        let metaserver_plugins: Vec<&str> = plugins
            .iter()
            .filter(|p| p.kind == Myth2PluginKind::Metaserver)
            .map(|p| p.plugin_name.as_str())
            .collect();

        let profile: &mut Myth2PluginProfile = self.profiles.active_myth2_mut();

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
                            *dirty = true;
                        }
                    }

                    ui.separator();
                    ui.label(
                        RichText::new("Interface:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    let iface_label = match profile.interface.as_deref() {
                        None => "Inherit Preset".to_owned(),
                        Some(v) if v.eq_ignore_ascii_case("800x600") => "800x600".to_owned(),
                        Some(v) if v.eq_ignore_ascii_case("stock") => "Stock".to_owned(),
                        Some(other) => other.to_owned(),
                    };
                    egui::ComboBox::from_id_salt("m2_iface_override")
                        .width(155.0)
                        .selected_text(iface_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(profile.interface.is_none(), "Inherit Preset")
                                .clicked()
                                && profile.interface.is_some()
                            {
                                profile.interface = None;
                                *dirty = true;
                            }
                            if ui
                                .selectable_label(
                                    profile
                                        .interface
                                        .as_deref()
                                        .is_some_and(|v| v.eq_ignore_ascii_case("800x600")),
                                    "800x600",
                                )
                                .clicked()
                            {
                                profile.interface = Some("800x600".to_owned());
                                *dirty = true;
                            }
                            if ui
                                .selectable_label(
                                    profile
                                        .interface
                                        .as_deref()
                                        .is_some_and(|v| v.eq_ignore_ascii_case("stock")),
                                    "Stock",
                                )
                                .clicked()
                            {
                                profile.interface = Some("stock".to_owned());
                                *dirty = true;
                            }
                            for &name in &interface_plugins {
                                let selected = profile
                                    .interface
                                    .as_deref()
                                    .is_some_and(|v| v.eq_ignore_ascii_case(name));
                                if ui.selectable_label(selected, name).clicked() {
                                    profile.interface = Some(name.to_owned());
                                    *dirty = true;
                                }
                            }
                        });

                    ui.separator();
                    ui.label(
                        RichText::new("Metaserver:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    let meta_label = profile
                        .metaserver
                        .as_deref()
                        .unwrap_or("Default")
                        .to_owned();
                    egui::ComboBox::from_id_salt("m2_meta_override")
                        .width(150.0)
                        .selected_text(meta_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(profile.metaserver.is_none(), "Default")
                                .clicked()
                                && profile.metaserver.is_some()
                            {
                                profile.metaserver = None;
                                *dirty = true;
                            }
                            for &name in &metaserver_plugins {
                                let selected = profile
                                    .metaserver
                                    .as_deref()
                                    .is_some_and(|v| v.eq_ignore_ascii_case(name));
                                if ui.selectable_label(selected, name).clicked() {
                                    profile.metaserver = Some(name.to_owned());
                                    *dirty = true;
                                }
                            }
                        });
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Formations Add-on:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    if addon_choice_combo(
                        ui,
                        "m2_formation_addon",
                        190.0,
                        &mut profile.formation_addon,
                        &formation_plugins,
                    ) {
                        *dirty = true;
                    }

                    ui.separator();
                    ui.label(
                        RichText::new("Camera Add-on:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    if addon_choice_combo(
                        ui,
                        "m2_camera_addon",
                        190.0,
                        &mut profile.camera_addon,
                        &camera_plugins,
                    ) {
                        *dirty = true;
                    }

                    ui.separator();
                    let local_label =
                        format!("Load loose overrides from local/ ({local_loose_tag_count} files)");
                    if ui
                        .checkbox(&mut profile.local_overrides, local_label)
                        .changed()
                    {
                        *dirty = true;
                    }
                });
            });
    }
}

fn render_myth2_inspector(
    ui: &mut egui::Ui,
    height: f32,
    selected: Option<&Myth2PluginInfo>,
    preset_info: Option<&LocalPresetInfo>,
    ballistic_disabled_reason: Option<&str>,
    quick_assign: &mut Option<Myth2QuickAssign>,
    notice: &mut PluginsTabNotice,
) {
    let palette = LauncherPalette::for_ui(ui);
    egui::ScrollArea::vertical()
        .id_salt("myth2_inspector_scroll")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let Some(info) = selected else {
                render_empty_inspector(ui, &palette);
                return;
            };

            ui.label(
                RichText::new(&info.plugin_name)
                    .size(15.0)
                    .strong()
                    .color(palette.heading_text),
            );
            ui.label(
                RichText::new(&info.file_name)
                    .small()
                    .monospace()
                    .color(palette.muted_text),
            );
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                pill_badge(
                    ui,
                    info.kind.label(),
                    palette.info_banner_bg,
                    palette.info_banner_border,
                    palette.info_banner_text,
                );
                let src_text = match info.source {
                    PluginSource::Installed => "Installed",
                    PluginSource::Downloaded => "Downloaded",
                };
                pill_badge(
                    ui,
                    src_text,
                    palette.card_bg,
                    palette.card_border,
                    palette.secondary_text,
                );
            });

            if !info.missing_dependencies.is_empty() {
                ui.add_space(8.0);
                egui::Frame::group(ui.style())
                    .fill(palette.error_banner_bg)
                    .stroke(Stroke::new(1.0, palette.error_banner_border))
                    .inner_margin(Margin::same(8))
                    .corner_radius(CornerRadius::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("Missing Required Dependencies")
                                .small()
                                .strong()
                                .color(palette.error_banner_text),
                        );
                        for dep in &info.missing_dependencies {
                            ui.label(
                                RichText::new(format!("• {dep}"))
                                    .small()
                                    .color(palette.error_banner_detail_text),
                            );
                        }
                    });
            }

            ui.add_space(8.0);
            egui::Grid::new("m2_inspector_meta")
                .num_columns(2)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    meta_row(ui, "Version", &info.version.to_string(), &palette);
                    meta_row(
                        ui,
                        "Checksum",
                        &format!("0x{:08x}", info.checksum),
                        &palette,
                    );
                    meta_row(ui, "Size", &format_bytes(info.file_size), &palette);
                    meta_row(
                        ui,
                        "Header Type",
                        &format!("Type {}", info.header_type),
                        &palette,
                    );
                });

            render_preset_inspector_section(ui, preset_info, &palette);

            if !info.required_plugins.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Dependencies")
                        .small()
                        .strong()
                        .color(palette.heading_text),
                );
                for dep in &info.required_plugins {
                    let missing = info
                        .missing_dependencies
                        .iter()
                        .any(|m| m.eq_ignore_ascii_case(dep));
                    let (prefix, color) = if missing {
                        ("Missing: ", palette.status_error_text)
                    } else {
                        ("OK: ", palette.status_ok_text)
                    };
                    ui.label(RichText::new(format!("{prefix}{dep}")).small().color(color));
                }
            }

            if !info.entry_names.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Maps ({})", info.map_count))
                        .small()
                        .strong()
                        .color(palette.heading_text),
                );
                for name in info.entry_names.iter().take(12) {
                    ui.label(
                        RichText::new(format!("• {name}"))
                            .small()
                            .color(palette.secondary_text),
                    );
                }
                if info.entry_names.len() > 12 {
                    ui.label(
                        RichText::new(format!("+ {} more map(s)", info.entry_names.len() - 12))
                            .small()
                            .italics()
                            .color(palette.muted_text),
                    );
                }
            }

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                match info.kind {
                    Myth2PluginKind::Interface if ui.button("Use as Interface").clicked() => {
                        *quick_assign = Some(Myth2QuickAssign::Interface(info.plugin_name.clone()));
                    }
                    Myth2PluginKind::AddonFormations
                        if ui.button("Use as Formations").clicked() =>
                    {
                        *quick_assign =
                            Some(Myth2QuickAssign::Formations(info.plugin_name.clone()));
                    }
                    Myth2PluginKind::AddonCamera if ui.button("Use as Camera").clicked() => {
                        *quick_assign = Some(Myth2QuickAssign::Camera(info.plugin_name.clone()));
                    }
                    Myth2PluginKind::Metaserver if ui.button("Use as Metaserver").clicked() => {
                        *quick_assign =
                            Some(Myth2QuickAssign::Metaserver(info.plugin_name.clone()));
                    }
                    _ => {}
                }
                let ballistic_resp = ui
                    .add_enabled(
                        ballistic_disabled_reason.is_none(),
                        egui::Button::new("Open in Ballistic"),
                    )
                    .on_hover_text(
                        "Open this Myth II plugin in Mandrake Ballistic Studio (tags, maps, and 3D preset studio)",
                    );
                if let Some(reason) = ballistic_disabled_reason {
                    ballistic_resp.clone().on_disabled_hover_text(reason);
                }
                if ballistic_resp.clicked() {
                    notice.open_in_ballistic = Some((Game::Myth2, info.path.clone()));
                }
                if let Some(parent) = info.path.parent()
                    && ui.button("Open Folder").clicked()
                    && let Err(err) = open_in_os(parent)
                {
                    notice.error = Some(err);
                }
            });
        });
}
