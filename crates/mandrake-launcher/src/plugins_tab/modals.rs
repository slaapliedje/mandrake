use std::path::Path;
use std::sync::mpsc;

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_tag::tfl::Game;

use super::widgets::pill_badge;
use super::{InstallModalState, PluginsTabNotice, PluginsTabState, ProfileModal};
use crate::folders::game_short_label;
use crate::format_bytes;
use crate::mod_install::InstallItemStatus;
use crate::theme::LauncherPalette;

struct ProfileNameModalSpec<'a> {
    title: String,
    prompt: String,
    submit_label: &'a str,
    ignore_existing: Option<&'a str>,
}

enum NameModalAction {
    KeepOpen,
    Cancel,
    Submit,
}

fn render_profile_name_modal_window(
    ctx: &egui::Context,
    existing_names: &[&str],
    spec: &ProfileNameModalSpec<'_>,
    name_input: &mut String,
) -> NameModalAction {
    let mut open = true;
    let mut submitted = false;
    let max_modal_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 420.0);
    let input_w = (max_modal_w - 28.0).clamp(180.0, 300.0);
    egui::Window::new(&spec.title)
        .collapsible(false)
        .resizable(false)
        .max_width(max_modal_w)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let palette = LauncherPalette::for_ui(ui);
            ui.label(&spec.prompt);
            let resp = ui.add_sized(
                Vec2::new(input_w, 28.0),
                egui::TextEdit::singleline(name_input),
            );
            let trimmed = name_input.trim();
            let dup = existing_names.iter().any(|n| {
                spec.ignore_existing.is_none_or(|ignored| *n != ignored)
                    && n.eq_ignore_ascii_case(trimmed)
            });
            let valid = !trimmed.is_empty() && !dup;
            if valid && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submitted = true;
            }
            if dup {
                ui.label(
                    RichText::new("A profile with that name already exists.")
                        .small()
                        .color(palette.status_error_text),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(valid, egui::Button::new(spec.submit_label))
                    .clicked()
                {
                    submitted = true;
                }
                if ui.button("Cancel").clicked() {
                    open = false;
                }
            });
        });

    if submitted {
        NameModalAction::Submit
    } else if open {
        NameModalAction::KeepOpen
    } else {
        NameModalAction::Cancel
    }
}

impl PluginsTabState {
    pub(super) fn render_profile_modal(
        &mut self,
        ctx: &egui::Context,
        config_dir: &Path,
        notice: &mut PluginsTabNotice,
    ) {
        let Some(modal) = self.profile_modal.clone() else {
            return;
        };

        match modal {
            ProfileModal::New {
                game,
                mut name_input,
            } => {
                let spec = ProfileNameModalSpec {
                    title: format!("New {} Mod Profile", game_short_label(game)),
                    prompt: "Profile name:".to_owned(),
                    submit_label: "Create",
                    ignore_existing: None,
                };
                let existing = self.profiles.profile_names(game);
                match render_profile_name_modal_window(ctx, &existing, &spec, &mut name_input) {
                    NameModalAction::Submit => {
                        match self.profiles.create_profile(game, &name_input) {
                            Ok(created) => {
                                self.save_profiles(config_dir, notice);
                                notice.status = Some(format!("Created mod profile `{created}`"));
                                self.profile_modal = None;
                            }
                            Err(err) => {
                                notice.error = Some(err);
                                self.profile_modal = Some(ProfileModal::New { game, name_input });
                            }
                        }
                    }
                    NameModalAction::KeepOpen => {
                        self.profile_modal = Some(ProfileModal::New { game, name_input });
                    }
                    NameModalAction::Cancel => {
                        self.profile_modal = None;
                    }
                }
            }
            ProfileModal::Clone {
                game,
                source_name,
                mut name_input,
            } => {
                let spec = ProfileNameModalSpec {
                    title: format!("Clone `{source_name}`"),
                    prompt: "New profile name:".to_owned(),
                    submit_label: "Clone",
                    ignore_existing: None,
                };
                let existing = self.profiles.profile_names(game);
                match render_profile_name_modal_window(ctx, &existing, &spec, &mut name_input) {
                    NameModalAction::Submit => {
                        match self.profiles.clone_profile(game, &source_name, &name_input) {
                            Ok(created) => {
                                self.save_profiles(config_dir, notice);
                                notice.status = Some(format!("Cloned profile to `{created}`"));
                                self.profile_modal = None;
                            }
                            Err(err) => {
                                notice.error = Some(err);
                                self.profile_modal = Some(ProfileModal::Clone {
                                    game,
                                    source_name,
                                    name_input,
                                });
                            }
                        }
                    }
                    NameModalAction::KeepOpen => {
                        self.profile_modal = Some(ProfileModal::Clone {
                            game,
                            source_name,
                            name_input,
                        });
                    }
                    NameModalAction::Cancel => {
                        self.profile_modal = None;
                    }
                }
            }
            ProfileModal::Rename {
                game,
                old_name,
                mut name_input,
            } => {
                let spec = ProfileNameModalSpec {
                    title: format!("Rename `{old_name}`"),
                    prompt: format!("Rename `{old_name}` to:"),
                    submit_label: "Rename",
                    ignore_existing: Some(&old_name),
                };
                let existing = self.profiles.profile_names(game);
                match render_profile_name_modal_window(ctx, &existing, &spec, &mut name_input) {
                    NameModalAction::Submit => {
                        match self.profiles.rename_profile(game, &old_name, &name_input) {
                            Ok(renamed) => {
                                self.save_profiles(config_dir, notice);
                                notice.status = Some(format!("Renamed profile to `{renamed}`"));
                                self.profile_modal = None;
                            }
                            Err(err) => {
                                notice.error = Some(err);
                                self.profile_modal = Some(ProfileModal::Rename {
                                    game,
                                    old_name,
                                    name_input,
                                });
                            }
                        }
                    }
                    NameModalAction::KeepOpen => {
                        self.profile_modal = Some(ProfileModal::Rename {
                            game,
                            old_name,
                            name_input,
                        });
                    }
                    NameModalAction::Cancel => {
                        self.profile_modal = None;
                    }
                }
            }
            ProfileModal::ConfirmDelete { game, name } => {
                self.render_delete_profile_modal(ctx, game, &name, config_dir, notice);
            }
        }
    }

    fn render_delete_profile_modal(
        &mut self,
        ctx: &egui::Context,
        game: Game,
        name: &str,
        config_dir: &Path,
        notice: &mut PluginsTabNotice,
    ) {
        let mut open = true;
        let mut confirm = false;
        let max_modal_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 440.0);
        egui::Window::new("Delete Mod Profile")
            .collapsible(false)
            .resizable(false)
            .max_width(max_modal_w)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let palette = LauncherPalette::for_ui(ui);
                ui.label(format!(
                    "Delete {} mod profile `{name}`?",
                    game_short_label(game)
                ));
                ui.label(
                    RichText::new("Plugin files on disk will not be modified or deleted.")
                        .small()
                        .color(palette.muted_text),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Delete").color(palette.danger_btn_text),
                            )
                            .fill(palette.danger_btn_bg),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() {
                        open = false;
                    }
                });
            });
        if confirm {
            match self.profiles.delete_profile(game, name) {
                Ok(()) => {
                    self.save_profiles(config_dir, notice);
                    notice.status = Some(format!("Deleted mod profile `{name}`"));
                    self.profile_modal = None;
                }
                Err(err) => {
                    notice.error = Some(err);
                    self.profile_modal = None;
                }
            }
        } else if !open {
            self.profile_modal = None;
        }
    }

    pub(super) fn render_install_modal(&mut self, ctx: &egui::Context) {
        let Some(state) = self.install_modal.as_mut() else {
            return;
        };

        let mut close_modal = false;
        let mut start_install = false;

        match state {
            InstallModalState::Inspecting { .. } => {
                let min_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 360.0);
                egui::Window::new("Install Mods & Archives")
                    .collapsible(false)
                    .resizable(false)
                    .max_width(min_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.set_min_width(min_w);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Inspecting selected files and archives...")
                                    .color(palette.body_text),
                            );
                        });
                        ui.add_space(10.0);
                        if ui.button("Cancel").clicked() {
                            close_modal = true;
                        }
                    });
            }
            InstallModalState::Installing { .. } => {
                let min_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 360.0);
                egui::Window::new("Install Mods & Archives")
                    .collapsible(false)
                    .resizable(false)
                    .max_width(min_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.set_min_width(min_w);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Installing selected plugins...")
                                    .color(palette.body_text),
                            );
                        });
                    });
            }
            InstallModalState::Preview(modal) => {
                let screen = ctx.content_rect();
                let default_w = (screen.width() - 24.0).clamp(280.0, 660.0);
                let default_h = (screen.height() - 40.0).clamp(240.0, 440.0);
                egui::Window::new("Install Mods & Archives")
                    .collapsible(false)
                    .resizable(true)
                    .default_size(Vec2::new(default_w, default_h))
                    .max_width((screen.width() - 24.0).max(280.0))
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);

                        if !modal.errors.is_empty() {
                            egui::Frame::group(ui.style())
                                .fill(palette.error_banner_bg)
                                .stroke(Stroke::new(1.0, palette.error_banner_border))
                                .inner_margin(Margin::same(8))
                                .corner_radius(CornerRadius::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for err in &modal.errors {
                                        ui.label(
                                            RichText::new(err)
                                                .small()
                                                .color(palette.error_banner_text),
                                        );
                                    }
                                });
                            ui.add_space(6.0);
                        }

                        if modal.has_overwrites_selected() {
                            egui::Frame::group(ui.style())
                                .fill(palette.warn_banner_bg)
                                .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                .inner_margin(Margin::same(8))
                                .corner_radius(CornerRadius::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(
                                            "One or more selected plugins will overwrite an existing file with the same name.",
                                        )
                                        .small()
                                        .color(palette.warn_banner_text),
                                    );
                                });
                            ui.add_space(6.0);
                        }

                        if modal.items.is_empty() {
                            ui.label(
                                RichText::new("No installable Myth plugins were detected.")
                                    .color(palette.muted_text),
                            );
                        } else {
                            ui.label(
                                RichText::new(format!(
                                    "Detected {} item(s). Review destination paths before installing:",
                                    modal.items.len()
                                ))
                                .color(palette.secondary_text),
                            );
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .id_salt("install_modal_items")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for item in &mut modal.items {
                                        egui::Frame::new()
                                            .fill(palette.card_bg)
                                            .stroke(Stroke::new(1.0, palette.card_border))
                                            .inner_margin(Margin::symmetric(8, 6))
                                            .corner_radius(CornerRadius::same(5))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.add_enabled(
                                                        item.status.is_installable(),
                                                        egui::Checkbox::without_text(
                                                            &mut item.selected,
                                                        ),
                                                    );
                                                    ui.label(
                                                        RichText::new(&item.display_name)
                                                            .strong()
                                                            .color(palette.body_text),
                                                    );
                                                    pill_badge(
                                                        ui,
                                                        item.kind.label(),
                                                        palette.card_bg,
                                                        palette.card_border,
                                                        palette.secondary_text,
                                                    );
                                                    match &item.status {
                                                        InstallItemStatus::Ready => {
                                                            pill_badge(
                                                                ui,
                                                                "New",
                                                                palette.info_banner_bg,
                                                                palette.info_banner_border,
                                                                palette.info_banner_text,
                                                            );
                                                        }
                                                        InstallItemStatus::OverwriteExisting => {
                                                            pill_badge(
                                                                ui,
                                                                "Overwrite",
                                                                palette.warn_banner_bg,
                                                                palette.warn_banner_border,
                                                                palette.warn_banner_text,
                                                            );
                                                        }
                                                        InstallItemStatus::Blocked(_) => {
                                                            pill_badge(
                                                                ui,
                                                                "Blocked",
                                                                palette.error_banner_bg,
                                                                palette.error_banner_border,
                                                                palette.error_banner_text,
                                                            );
                                                        }
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format_bytes(
                                                                    item.file_size,
                                                                ))
                                                                .small()
                                                                .color(palette.muted_text),
                                                            );
                                                        },
                                                    );
                                                });
                                                if let Some(target) = &item.target_path {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "-> {}",
                                                            target.display()
                                                        ))
                                                        .small()
                                                        .monospace()
                                                        .color(palette.muted_text),
                                                    );
                                                }
                                                if let InstallItemStatus::Blocked(reason) =
                                                    &item.status
                                                {
                                                    ui.label(
                                                        RichText::new(reason)
                                                            .small()
                                                            .color(palette.status_error_text),
                                                    );
                                                }
                                            });
                                        ui.add_space(4.0);
                                    }
                                });
                        }

                        if !modal.skipped_files.is_empty() {
                            ui.add_space(4.0);
                            ui.collapsing(
                                RichText::new(format!(
                                    "Skipped {} non-plugin file(s) inside archive",
                                    modal.skipped_files.len()
                                ))
                                .small()
                                .color(palette.muted_text),
                                |ui| {
                                    for skipped in modal.skipped_files.iter().take(20) {
                                        ui.label(
                                            RichText::new(skipped)
                                                .small()
                                                .monospace()
                                                .color(palette.muted_text),
                                        );
                                    }
                                },
                            );
                        }

                        ui.add_space(10.0);
                        let count = modal.selected_installable_count();
                        ui.horizontal(|ui| {
                            let install_btn = egui::Button::new(
                                RichText::new(format!("Install Selected ({count})"))
                                    .strong()
                                    .color(palette.play_enabled_text),
                            )
                            .fill(palette.play_enabled_bg);
                            if ui.add_enabled(count > 0, install_btn).clicked() {
                                start_install = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
        }

        if start_install && let Some(InstallModalState::Preview(modal)) = self.install_modal.take()
        {
            let (tx, rx) = mpsc::channel();
            let repaint_ctx = ctx.clone();
            std::thread::spawn(move || {
                let outcome = modal.execute_install();
                drop(modal);
                let _ = tx.send(outcome);
                repaint_ctx.request_repaint();
            });
            self.install_modal = Some(InstallModalState::Installing { rx });
        } else if close_modal {
            self.install_modal = None;
        }
    }
}
