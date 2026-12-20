use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_conf::plugins::AddonChoice;

use crate::presets_sync::{LocalPresetInfo, PresetSource};
use crate::theme::LauncherPalette;

pub(super) fn split_list_and_inspector(
    ui: &mut egui::Ui,
    palette: &LauncherPalette,
    render_list: impl FnOnce(&mut egui::Ui, f32),
    render_inspector: impl FnOnce(&mut egui::Ui, f32),
) {
    let avail_w = ui.available_width();
    let gap = 10.0;
    let inspector_w = (avail_w * 0.34).clamp(260.0, 420.0);
    let list_w = (avail_w - inspector_w - gap).max(260.0);
    let pane_h = (ui.available_height() - 6.0).clamp(320.0, 760.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(
            Vec2::new(list_w, pane_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_size(Vec2::new(list_w, pane_h));
                ui.set_max_width(list_w);
                egui::Frame::group(ui.style())
                    .fill(palette.card_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .inner_margin(Margin::same(8))
                    .corner_radius(CornerRadius::same(8))
                    .show(ui, |ui| {
                        let inner_h = (pane_h - 18.0).max(280.0);
                        ui.set_width(ui.available_width());
                        ui.set_min_height(inner_h);
                        render_list(ui, inner_h);
                    });
            },
        );
        ui.allocate_ui_with_layout(
            Vec2::new(inspector_w, pane_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_size(Vec2::new(inspector_w, pane_h));
                ui.set_max_width(inspector_w);
                egui::Frame::group(ui.style())
                    .fill(palette.card_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .inner_margin(Margin::same(10))
                    .corner_radius(CornerRadius::same(8))
                    .show(ui, |ui| {
                        let inner_h = (pane_h - 22.0).max(280.0);
                        ui.set_width(ui.available_width());
                        ui.set_min_height(inner_h);
                        render_inspector(ui, inner_h);
                    });
            },
        );
    });
}

pub(super) fn render_selectable_row_frame(
    ui: &mut egui::Ui,
    id_salt: impl egui::AsIdSalt,
    is_selected: bool,
    palette: &LauncherPalette,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let row_bg = if is_selected {
        palette.card_selected_bg
    } else {
        palette.canvas_bg
    };
    let row_border = if is_selected {
        palette.card_selected_border
    } else {
        palette.card_border
    };
    ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt(id_salt)
            .sense(egui::Sense::click()),
        |ui| {
            egui::Frame::new()
                .fill(row_bg)
                .stroke(Stroke::new(1.0, row_border))
                .inner_margin(Margin::symmetric(8, 5))
                .corner_radius(CornerRadius::same(5))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.horizontal(content);
                });
        },
    )
    .response
}

pub(super) fn render_reorder_controls(
    ui: &mut egui::Ui,
    index: usize,
    total: usize,
    palette: &LauncherPalette,
) -> Option<i32> {
    let mut delta = None;
    ui.label(
        RichText::new(format!("#{}", index + 1))
            .small()
            .strong()
            .color(palette.accent_text),
    );
    if ui
        .add_enabled(index > 0, egui::Button::new("^").small())
        .on_hover_text("Move earlier in load order")
        .clicked()
    {
        delta = Some(-1);
    }
    if ui
        .add_enabled(index + 1 < total, egui::Button::new("v").small())
        .on_hover_text("Move later in load order")
        .clicked()
    {
        delta = Some(1);
    }
    delta
}

pub(super) fn render_scanning_placeholder(ui: &mut egui::Ui, palette: &LauncherPalette) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new("Scanning plugins...").color(palette.secondary_text));
    });
}

pub(super) fn render_empty_inspector(ui: &mut egui::Ui, palette: &LauncherPalette) {
    ui.label(
        RichText::new("Inspector")
            .size(14.0)
            .strong()
            .color(palette.heading_text),
    );
    ui.add_space(6.0);
    ui.label(
        RichText::new(
            "Select any plugin on the left to inspect its version, checksum, dependencies, and map list.",
        )
        .small()
        .color(palette.secondary_text),
    );
    ui.add_space(8.0);
    ui.label(
        RichText::new(
            "Tip: Drag and drop .zip packs, Myth II plugins, TFL .gor archives, or Myth III .tag files onto this window to install them.",
        )
        .small()
        .color(palette.muted_text),
    );
}

pub(super) fn meta_row(ui: &mut egui::Ui, key: &str, value: &str, palette: &LauncherPalette) {
    ui.label(RichText::new(key).small().color(palette.muted_text));
    ui.label(
        RichText::new(value)
            .small()
            .monospace()
            .color(palette.body_text),
    );
    ui.end_row();
}

pub(super) fn pill_badge(
    ui: &mut egui::Ui,
    text: &str,
    bg: egui::Color32,
    border: egui::Color32,
    fg: egui::Color32,
) -> egui::Response {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .inner_margin(Margin::symmetric(6, 2))
        .corner_radius(CornerRadius::same(4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        })
        .response
}

fn preset_source_colors(
    source: PresetSource,
    palette: &LauncherPalette,
) -> (egui::Color32, egui::Color32, egui::Color32) {
    match source {
        PresetSource::Local => (
            palette.selected_badge_bg,
            palette.selected_badge_border,
            palette.selected_badge_text,
        ),
        PresetSource::Bundled => (palette.card_bg, palette.card_border, palette.accent_text),
        PresetSource::Synced => (
            palette.info_banner_bg,
            palette.info_banner_border,
            palette.info_banner_text,
        ),
    }
}

pub(super) fn render_preset_badge(
    ui: &mut egui::Ui,
    info: &LocalPresetInfo,
    palette: &LauncherPalette,
) {
    let (bg, border, fg) = preset_source_colors(info.source, palette);
    let mut tooltip = format!("{} preset", info.source.label());
    if let Some(fname) = info.path.file_name().and_then(|n| n.to_str()) {
        tooltip.push_str(&format!(" ({fname})"));
    }
    if let Some(author) = &info.author {
        tooltip.push_str(&format!("\nAuthor: {author}"));
    }
    if let Some(notes) = &info.notes {
        tooltip.push_str(&format!("\n{notes}"));
    }
    pill_badge(ui, info.source.badge_label(), bg, border, fg).on_hover_text(tooltip);
}

pub(super) fn render_preset_inspector_section(
    ui: &mut egui::Ui,
    info: Option<&LocalPresetInfo>,
    palette: &LauncherPalette,
) {
    let Some(preset) = info else {
        return;
    };
    ui.add_space(8.0);
    ui.label(
        RichText::new("Visual Preset")
            .small()
            .strong()
            .color(palette.heading_text),
    );
    ui.add_space(3.0);
    egui::Frame::group(ui.style())
        .fill(palette.canvas_bg)
        .stroke(Stroke::new(1.0, palette.card_border))
        .inner_margin(Margin::same(8))
        .corner_radius(CornerRadius::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (bg, border, fg) = preset_source_colors(preset.source, palette);
                pill_badge(ui, preset.source.label(), bg, border, fg);
                if let Some(fname) = preset.path.file_name().and_then(|n| n.to_str()) {
                    ui.label(
                        RichText::new(fname)
                            .small()
                            .monospace()
                            .color(palette.muted_text),
                    );
                }
            });
            if let Some(author) = &preset.author {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Author:").small().color(palette.muted_text));
                    ui.label(RichText::new(author).small().color(palette.body_text));
                });
            }
            if let Some(notes) = &preset.notes {
                ui.add_space(4.0);
                ui.label(RichText::new(notes).small().color(palette.secondary_text));
            }
        });
}

pub(super) fn render_addon_row_pill(
    ui: &mut egui::Ui,
    active: bool,
    choice: &AddonChoice,
    palette: &LauncherPalette,
) {
    if active {
        pill_badge(
            ui,
            "Active",
            palette.selected_badge_bg,
            palette.selected_badge_border,
            palette.selected_badge_text,
        );
    } else if matches!(choice, AddonChoice::Auto) {
        pill_badge(
            ui,
            "Auto",
            palette.info_banner_bg,
            palette.info_banner_border,
            palette.info_banner_text,
        );
    } else {
        pill_badge(
            ui,
            "Off",
            palette.card_bg,
            palette.card_border,
            palette.muted_text,
        );
    }
}

pub(super) fn addon_choice_combo(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    current: &mut AddonChoice,
    installed: &[&str],
) -> bool {
    let mut changed = false;
    let selected_label = match current {
        AddonChoice::Auto => "Auto".to_owned(),
        AddonChoice::Stock => "Stock (Disable Add-on)".to_owned(),
        AddonChoice::Named(name) => name.clone(),
    };
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(selected_label)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(*current == AddonChoice::Auto, "Auto")
                .clicked()
                && *current != AddonChoice::Auto
            {
                *current = AddonChoice::Auto;
                changed = true;
            }
            if ui
                .selectable_label(*current == AddonChoice::Stock, "Stock (Disable Add-on)")
                .clicked()
                && *current != AddonChoice::Stock
            {
                *current = AddonChoice::Stock;
                changed = true;
            }
            for &name in installed {
                let is_sel =
                    matches!(current, AddonChoice::Named(n) if n.eq_ignore_ascii_case(name));
                if ui.selectable_label(is_sel, name).clicked() && !is_sel {
                    *current = AddonChoice::Named(name.to_owned());
                    changed = true;
                }
            }
        });
    changed
}

pub(super) fn contains_ci(list: &[String], needle: &str) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(needle))
}

pub(super) fn find_ci_index(list: &[String], needle: &str) -> Option<usize> {
    list.iter()
        .position(|item| item.eq_ignore_ascii_case(needle))
}

pub(super) fn suggest_profile_clone_name(source: &str, existing: &[String]) -> String {
    let base = format!("{source} Copy");
    if !existing.iter().any(|n| n.eq_ignore_ascii_case(&base)) {
        return base;
    }
    for n in 2..=99 {
        let candidate = format!("{source} Copy {n}");
        if !existing.iter().any(|e| e.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
    }
    format!("{source} Custom")
}
