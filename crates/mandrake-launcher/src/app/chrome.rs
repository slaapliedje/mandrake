use super::*;

impl LauncherApp {
    pub(super) fn render_header(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Mandrake Launcher")
                    .size(19.0)
                    .strong()
                    .color(palette.title_text),
            );
            ui.add_space(16.0);
            ui.label(
                RichText::new("Game:")
                    .strong()
                    .color(palette.secondary_text),
            );
            for game in ALL_GAMES {
                let selected = self.state.game == game;
                let valid = self.folders.validation(game).is_valid();
                let label = if valid {
                    game_short_label(game).to_owned()
                } else {
                    format!("{} !", game_short_label(game))
                };
                let resp = ui.selectable_label(selected, label);
                if !valid {
                    resp.clone()
                        .on_hover_text("Data folder not configured or invalid");
                }
                if resp.clicked() && !selected {
                    self.select_game(game);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = Vec2::new(7.0, 4.0);
                let mut picked_theme = None;
                for theme in LauncherTheme::ALL.into_iter().rev() {
                    let selected = self.active_theme == theme;
                    if ui
                        .selectable_label(selected, RichText::new(theme.label()).small())
                        .clicked()
                        && (!selected || self.state.theme != theme)
                    {
                        picked_theme = Some(theme);
                    }
                }
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Theme:")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
                if let Some(theme) = picked_theme {
                    let ctx = ui.ctx().clone();
                    self.select_theme(&ctx, theme);
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Preset:")
                    .strong()
                    .color(palette.secondary_text),
            );
            let current_label = if self.shipped_modified {
                format!("{} (Modified)", self.state.preset.display_name())
            } else if self.state.preset.is_shipped() {
                format!("{} (Shipped)", self.state.preset.display_name())
            } else {
                self.state.preset.display_name()
            };

            let mut chosen: Option<PresetId> = None;
            egui::ComboBox::from_id_salt("preset_selector")
                .width(240.0)
                .selected_text(current_label)
                .show_ui(ui, |ui| {
                    ui.label(
                        RichText::new("Shipped Presets (Read-Only)")
                            .small()
                            .color(palette.muted_text),
                    );
                    for shipped in ShippedPreset::ALL {
                        let id = PresetId::Shipped(shipped);
                        if ui
                            .selectable_label(self.state.preset == id, shipped.label())
                            .clicked()
                        {
                            chosen = Some(id);
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new("Custom Presets")
                            .small()
                            .color(palette.muted_text),
                    );
                    if self.store.custom_names().is_empty() {
                        ui.label(
                            RichText::new("  (None yet — click Clone to create one)")
                                .italics()
                                .color(palette.muted_text),
                        );
                    } else {
                        for name in self.store.custom_names() {
                            let id = PresetId::Custom(name.clone());
                            if ui.selectable_label(self.state.preset == id, name).clicked() {
                                chosen = Some(id);
                            }
                        }
                    }
                });
            if let Some(id) = chosen
                && id != self.state.preset
            {
                self.select_preset(id);
            }

            if ui.button("Clone...").clicked() {
                self.modal = Some(ModalDialog::ClonePreset {
                    name_input: self.store.suggest_clone_name(&self.state.preset),
                    save_pending_edits: self.shipped_modified,
                });
            }

            let is_custom = self.state.preset.custom_name().is_some();
            if ui
                .add_enabled(is_custom, egui::Button::new("Rename..."))
                .clicked()
                && let Some(old_name) = self.state.preset.custom_name().map(str::to_owned)
            {
                self.modal = Some(ModalDialog::RenamePreset {
                    new_name: old_name.clone(),
                    old_name,
                });
            }
            if ui
                .add_enabled(is_custom, egui::Button::new("Delete"))
                .clicked()
                && let Some(name) = self.state.preset.custom_name().map(str::to_owned)
            {
                self.modal = Some(ModalDialog::ConfirmDelete { name });
            }

            let active_default = self.resolved_default_preset(self.state.game);
            if self.state.preset != active_default {
                let tip = format!(
                    "Use `{}` as the default preset for {}",
                    self.state.preset.display_name(),
                    game_short_label(self.state.game)
                );
                if ui.button("Set as Default").on_hover_text(tip).clicked() {
                    let preset = self.state.preset.clone();
                    self.set_game_default_preset(self.state.game, preset);
                }
            }

            if self.shipped_modified {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("(Modified — Save As...)")
                        .strong()
                        .color(palette.status_warn_text),
                );
                if ui.button("Save as Custom Preset...").clicked() {
                    self.modal = Some(ModalDialog::ClonePreset {
                        name_input: self.store.suggest_clone_name(&self.state.preset),
                        save_pending_edits: true,
                    });
                }
                if ui.button("Discard").clicked() {
                    let id = self.state.preset.clone();
                    self.select_preset(id);
                }
            }
        });

        ui.add_space(4.0);
        ui.separator();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.spacing_mut().button_padding = Vec2::new(8.0, 5.0);
            ui.horizontal(|ui| {
                for tab in LauncherTab::ALL {
                    let selected = self.active_tab == tab;
                    let mut label = tab.label().to_owned();
                    if tab == LauncherTab::PerMapOptions && self.per_map_is_dirty() {
                        label.push_str(" *");
                    }
                    if ui
                        .selectable_label(selected, RichText::new(label).size(13.5))
                        .clicked()
                    {
                        if self.active_tab != tab {
                            self.key_capture = None;
                            if tab == LauncherTab::Display
                                && !self.tfl_sprite_cache.is_busy()
                                && !self.tfl_sprite_cache.is_checking()
                            {
                                let tfl_dir = self.valid_tfl_dir();
                                let ctx = ui.ctx().clone();
                                self.tfl_sprite_cache.refresh_status_quiet(
                                    &self.mandrake_bin,
                                    tfl_dir.as_deref(),
                                    Some(&ctx),
                                );
                            }
                        }
                        self.active_tab = tab;
                    }
                }
            });
        });
        ui.add_space(2.0);
    }

    pub(super) fn render_banners(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        if let Some(banner) = self.launch_error.clone() {
            let mut dismiss = false;
            let mut open_report = false;
            let mut save_bundle = false;
            egui::Frame::group(ui.style())
                .fill(palette.error_banner_bg)
                .stroke(Stroke::new(1.0, palette.error_banner_border))
                .inner_margin(Margin::same(10))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&banner.summary)
                                .strong()
                                .color(palette.error_banner_text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Dismiss").clicked() {
                                dismiss = true;
                            }
                            if ui
                                .add_enabled(
                                    self.banner_save_rx.is_none(),
                                    egui::Button::new("Save Bundle..."),
                                )
                                .on_hover_text("Save a redacted diagnostic bundle to disk")
                                .clicked()
                            {
                                save_bundle = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Report Crash...")
                                            .strong()
                                            .color(palette.danger_btn_text),
                                    )
                                    .fill(palette.danger_btn_bg),
                                )
                                .clicked()
                            {
                                open_report = true;
                            }
                        });
                    });
                    if !banner.stderr_tail.is_empty() {
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("launch_error_stderr")
                            .max_height(110.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&banner.stderr_tail)
                                            .monospace()
                                            .size(12.0)
                                            .color(palette.error_banner_detail_text),
                                    )
                                    .selectable(true),
                                );
                            });
                    }
                });
            if open_report {
                let ctx = ui.ctx().clone();
                self.open_report_modal(
                    banner.pending_report,
                    banner.source_pending_path,
                    Some(ctx),
                );
            } else if save_bundle {
                let ctx = ui.ctx().clone();
                self.trigger_banner_save_bundle(&ctx, banner.pending_report);
            }
            if dismiss {
                self.launch_error = None;
            }
            ui.add_space(6.0);
        }

        if let Some(err) = self.error_notice.clone() {
            let mut dismiss = false;
            egui::Frame::group(ui.style())
                .fill(palette.notice_error_bg)
                .stroke(Stroke::new(1.0, palette.notice_error_border))
                .inner_margin(Margin::same(8))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(err).color(palette.notice_error_text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Dismiss").clicked() {
                                dismiss = true;
                            }
                        });
                    });
                });
            if dismiss {
                self.error_notice = None;
            }
            ui.add_space(6.0);
        }

        if !self.folders.validation(self.state.game).is_valid()
            && self.active_tab != LauncherTab::GamesAndFolders
        {
            let hint = match self.folders.validation(self.state.game) {
                FolderValidation::Unconfigured => "not configured yet".to_owned(),
                FolderValidation::Invalid { hint } => hint.clone(),
                FolderValidation::Valid { .. } => String::new(),
            };
            egui::Frame::group(ui.style())
                .fill(palette.warn_banner_bg)
                .stroke(Stroke::new(1.0, palette.warn_banner_border))
                .inner_margin(Margin::same(8))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} data folder is {hint}.",
                                game_label(self.state.game)
                            ))
                            .color(palette.warn_banner_text),
                        );
                        if ui.button("Locate Folder...").clicked() {
                            self.active_tab = LauncherTab::GamesAndFolders;
                        }
                    });
                });
            ui.add_space(6.0);
        }
    }

    pub(super) fn render_footer(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 315.0).max(160.0);
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, 38.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}  |  Preset: {}",
                                game_label(self.state.game),
                                self.state.preset.display_name()
                            ))
                            .strong()
                            .color(palette.body_text),
                        )
                        .truncate(),
                    );
                    if let Some(status) = &self.status_notice {
                        ui.add(
                            egui::Label::new(
                                RichText::new(status).small().color(palette.status_ok_text),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "Config folder: {}",
                                    self.config_dir.display()
                                ))
                                .small()
                                .color(palette.muted_text),
                            )
                            .truncate(),
                        );
                    }
                },
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let play_check = self.can_play();
                let enabled = play_check.is_ok();
                let btn_label = if self.running_rx.is_some() {
                    "Running...".to_owned()
                } else {
                    format!("Play {}", game_short_label(self.state.game))
                };
                let (fill, text_color) = if enabled {
                    (palette.play_enabled_bg, palette.play_enabled_text)
                } else {
                    (palette.play_disabled_bg, palette.play_disabled_text)
                };
                let btn = egui::Button::new(
                    RichText::new(btn_label)
                        .size(15.0)
                        .strong()
                        .color(text_color),
                )
                .fill(fill)
                .min_size(Vec2::new(165.0, 36.0));

                let response = ui.add_enabled(enabled, btn);
                if let Err(reason) = &play_check {
                    response.clone().on_disabled_hover_text(reason);
                }
                if response.clicked() {
                    let ctx = ui.ctx().clone();
                    self.trigger_play(&ctx);
                }

                ui.add_space(6.0);
                if ui
                    .add(egui::Button::new("Report a Bug").min_size(Vec2::new(112.0, 36.0)))
                    .on_hover_text(
                        "Review and send a diagnostic bug report or save an offline bundle",
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.open_manual_bug_report(Some(ctx));
                }
            });
        });
        ui.add_space(2.0);
    }
}
