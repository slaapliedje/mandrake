use super::*;

impl LauncherApp {
    fn render_header_title_and_games(
        &mut self,
        ui: &mut egui::Ui,
        palette: &LauncherPalette,
        compact: bool,
    ) {
        ui.label(
            RichText::new("Mandrake Launcher")
                .size(if compact { 17.0 } else { 19.0 })
                .strong()
                .color(palette.title_text),
        );
        ui.label(
            RichText::new(format!("v{CURRENT_VERSION}"))
                .small()
                .color(palette.muted_text),
        );
        ui.add_space(if compact { 3.0 } else { 6.0 });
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
    }

    fn render_header_theme_controls(
        &mut self,
        ui: &mut egui::Ui,
        palette: &LauncherPalette,
        show_label: bool,
        rtl: bool,
    ) {
        let mut picked_theme = None;
        if rtl {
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
            if show_label {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Theme:")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
            }
        } else {
            if show_label {
                ui.label(
                    RichText::new("Theme:")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
            }
            for theme in LauncherTheme::ALL {
                let selected = self.active_theme == theme;
                if ui
                    .selectable_label(selected, RichText::new(theme.label()).small())
                    .clicked()
                    && (!selected || self.state.theme != theme)
                {
                    picked_theme = Some(theme);
                }
            }
        }
        if let Some(theme) = picked_theme {
            let ctx = ui.ctx().clone();
            self.select_theme(&ctx, theme);
        }
    }

    fn render_header_scale_controls(
        &mut self,
        ui: &mut egui::Ui,
        palette: &LauncherPalette,
        show_label: bool,
        rtl: bool,
    ) {
        let ctx = ui.ctx().clone();
        let can_zoom_out = self.active_scale_pct > LAUNCHER_SCALE_MIN_PCT;
        let can_zoom_in = self.active_scale_pct < LAUNCHER_SCALE_MAX_PCT;
        let is_default = self.active_scale_pct == LAUNCHER_SCALE_DEFAULT_PCT;
        let readout_tip = if is_default {
            "Launcher UI scale (Ctrl++ / Ctrl+- / Ctrl+0)"
        } else {
            "Reset launcher UI scale to 100% (Ctrl+0). Use Ctrl++ / Ctrl+- to zoom."
        };
        let mut step_delta: Option<i16> = None;
        let mut reset = false;

        let draw_minus = |ui: &mut egui::Ui, delta: &mut Option<i16>| {
            if ui
                .add_enabled(
                    can_zoom_out,
                    egui::Button::new(RichText::new("-").small().strong())
                        .min_size(Vec2::new(20.0, 0.0)),
                )
                .on_hover_text("Zoom out (Ctrl+-)")
                .clicked()
            {
                *delta = Some(-(LAUNCHER_SCALE_STEP_PCT as i16));
            }
        };
        let draw_readout = |ui: &mut egui::Ui, reset_flag: &mut bool| {
            let resp = ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{}%", self.active_scale_pct))
                            .small()
                            .monospace(),
                    )
                    .min_size(Vec2::new(38.0, 0.0)),
                )
                .on_hover_text(readout_tip);
            if resp.clicked() && !is_default {
                *reset_flag = true;
            }
        };
        let draw_plus = |ui: &mut egui::Ui, delta: &mut Option<i16>| {
            if ui
                .add_enabled(
                    can_zoom_in,
                    egui::Button::new(RichText::new("+").small().strong())
                        .min_size(Vec2::new(20.0, 0.0)),
                )
                .on_hover_text("Zoom in (Ctrl++ / Ctrl+=)")
                .clicked()
            {
                *delta = Some(LAUNCHER_SCALE_STEP_PCT as i16);
            }
        };

        if rtl {
            draw_plus(ui, &mut step_delta);
            draw_readout(ui, &mut reset);
            draw_minus(ui, &mut step_delta);
            if show_label {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Scale:")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
            }
        } else {
            if show_label {
                ui.label(
                    RichText::new("Scale:")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
            }
            draw_minus(ui, &mut step_delta);
            draw_readout(ui, &mut reset);
            draw_plus(ui, &mut step_delta);
        }

        if reset {
            self.select_scale(&ctx, LAUNCHER_SCALE_DEFAULT_PCT);
        } else if let Some(delta) = step_delta {
            self.step_scale(&ctx, delta);
        }
    }

    fn render_header_update_button(&mut self, ui: &mut egui::Ui, palette: &LauncherPalette) {
        let update_phase = self.update_modal.as_ref().map(|m| &m.phase);
        let update_resp = if matches!(update_phase, Some(UpdatePhase::Installed { .. })) {
            ui.add(
                egui::Button::new(
                    RichText::new("Restart...")
                        .small()
                        .strong()
                        .color(palette.play_enabled_text),
                )
                .fill(palette.play_enabled_bg)
                .corner_radius(CornerRadius::same(10)),
            )
            .on_hover_text("Update installed — click to restart Mandrake Launcher")
        } else if update_phase.is_some_and(UpdatePhase::is_in_flight_install) {
            ui.button(RichText::new("Updating...").small())
                .on_hover_text("Mandrake update is in progress")
        } else if let Some(avail) = self.available_update.as_ref().filter(|o| o.is_newer) {
            let tip = format!(
                "Mandrake {} is available (installed: v{CURRENT_VERSION}). Click to view release notes and update.",
                avail.release.tag_name
            );
            ui.add(
                egui::Button::new(
                    RichText::new(format!("Update {}", avail.release.tag_name))
                        .small()
                        .strong()
                        .color(palette.selected_badge_text),
                )
                .fill(palette.selected_badge_bg)
                .stroke(Stroke::new(1.0, palette.selected_badge_border))
                .corner_radius(CornerRadius::same(10)),
            )
            .on_hover_text(tip)
        } else {
            ui.button(RichText::new("Update").small())
                .on_hover_text("Check GitHub Releases for Mandrake updates")
        };
        if update_resp.clicked() {
            let ctx = ui.ctx().clone();
            self.open_update_modal(Some(&ctx));
        }
    }

    pub(super) fn render_header(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let available_w = ui.available_width();
        let stacked_header = available_w < 890.0;
        let show_prefix_labels = stacked_header || available_w >= 910.0;
        ui.add_space(4.0);
        if stacked_header {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.spacing_mut().button_padding = Vec2::new(6.0, 3.0);
                ui.horizontal_wrapped(|ui| {
                    self.render_header_title_and_games(ui, &palette, true);
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    self.render_header_update_button(ui, &palette);
                    ui.separator();
                    self.render_header_scale_controls(ui, &palette, true, false);
                    ui.separator();
                    self.render_header_theme_controls(ui, &palette, true, false);
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.spacing_mut().button_padding = Vec2::new(7.0, 4.0);
                self.render_header_title_and_games(ui, &palette, false);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().button_padding = Vec2::new(6.0, 3.0);
                    self.render_header_theme_controls(ui, &palette, show_prefix_labels, true);

                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(2.0);
                    self.render_header_scale_controls(ui, &palette, show_prefix_labels, true);

                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(2.0);
                    self.render_header_update_button(ui, &palette);
                });
            });
        }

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
                    play_after_save: false,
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
                        play_after_save: false,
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
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            ui.spacing_mut().button_padding = Vec2::new(8.0, 5.0);
            ui.horizontal_wrapped(|ui| {
                for tab in LauncherTab::ALL {
                    let selected = self.active_tab == tab;
                    let server_running =
                        tab == LauncherTab::Server && self.server_process.is_running();
                    let mut label = tab.label().to_owned();
                    if tab == LauncherTab::PerMapOptions && self.per_map_is_dirty() {
                        label.push_str(" *");
                    } else if server_running {
                        label.push_str(" ●");
                    }
                    let mut rich = RichText::new(label).size(13.5);
                    if server_running && !selected {
                        rich = rich.color(palette.status_ok_text);
                    }
                    if ui.selectable_label(selected, rich).clicked() {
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
                            if tab == LauncherTab::Bagrada {
                                let ctx = ui.ctx().clone();
                                self.ensure_bagrada_initial_refresh(&ctx);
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

        if let Some(release_tag) = self
            .visible_update_banner_release()
            .map(|r| r.tag_name.clone())
        {
            let mut dismiss = false;
            let mut open_update = false;
            egui::Frame::group(ui.style())
                .fill(palette.info_banner_bg)
                .stroke(Stroke::new(1.0, palette.info_banner_border))
                .inner_margin(Margin::same(8))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Mandrake {release_tag} is available (installed: v{CURRENT_VERSION})."
                            ))
                            .strong()
                            .color(palette.info_banner_text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Update...")
                                            .strong()
                                            .color(palette.play_enabled_text),
                                    )
                                    .fill(palette.play_enabled_bg),
                                )
                                .clicked()
                            {
                                open_update = true;
                            }
                            if ui.button("Dismiss").clicked() {
                                dismiss = true;
                            }
                        });
                    });
                });
            if open_update {
                let ctx = ui.ctx().clone();
                self.open_update_modal(Some(&ctx));
            } else if dismiss {
                self.dismiss_update_banner();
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
        let showing_save_and_play = self.shipped_modified && self.running_rx.is_none();
        let right_reserve = if showing_save_and_play { 390.0 } else { 525.0 };
        let compact = ui.available_width() < right_reserve + 185.0;
        let render_status_labels = |this: &Self, ui: &mut egui::Ui| {
            let preset_display = if this.shipped_modified {
                format!("{} (Modified)", this.state.preset.display_name())
            } else {
                this.state.preset.display_name()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{}  |  Preset: {preset_display}",
                        game_label(this.state.game),
                    ))
                    .strong()
                    .color(palette.body_text),
                )
                .truncate(),
            );
            if let Some(status) = &this.status_notice {
                ui.add(
                    egui::Label::new(RichText::new(status).small().color(palette.status_ok_text))
                        .truncate(),
                );
            } else if this.shipped_modified {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Unsaved edits on shipped preset — click Save & Play... to keep changes.",
                        )
                        .small()
                        .color(palette.status_warn_text),
                    )
                    .truncate(),
                );
            } else {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Config folder: {}", this.config_dir.display()))
                            .small()
                            .color(palette.muted_text),
                    )
                    .truncate(),
                );
            }
        };
        let render_action_buttons = |this: &mut Self, ui: &mut egui::Ui, compact_btns: bool| {
            if this.shipped_modified && this.running_rx.is_none() {
                let ready_check = this.can_play_ignoring_shipped_modified();
                let (fill, text_color) = if ready_check.is_ok() {
                    (palette.play_enabled_bg, palette.play_enabled_text)
                } else {
                    (palette.selected_badge_bg, palette.selected_badge_text)
                };
                let save_play_min = if compact_btns {
                    Vec2::new(122.0, 34.0)
                } else {
                    Vec2::new(148.0, 36.0)
                };
                let discard_min = if compact_btns {
                    Vec2::new(62.0, 34.0)
                } else {
                    Vec2::new(72.0, 36.0)
                };
                let report_min = if compact_btns {
                    Vec2::new(94.0, 34.0)
                } else {
                    Vec2::new(112.0, 36.0)
                };
                let save_play_tip = match &ready_check {
                    Ok(()) => format!(
                        "Save your edits as a custom preset and launch {}",
                        game_short_label(this.state.game)
                    ),
                    Err(reason) => format!("Save your edits as a custom preset ({reason})"),
                };
                let save_play_btn = egui::Button::new(
                    RichText::new("Save & Play...")
                        .size(if compact_btns { 14.0 } else { 15.0 })
                        .strong()
                        .color(text_color),
                )
                .fill(fill)
                .min_size(save_play_min);
                if ui.add(save_play_btn).on_hover_text(save_play_tip).clicked() {
                    this.modal = Some(ModalDialog::ClonePreset {
                        name_input: this.store.suggest_clone_name(&this.state.preset),
                        save_pending_edits: true,
                        play_after_save: true,
                    });
                }

                if ui
                    .add(egui::Button::new("Discard").min_size(discard_min))
                    .on_hover_text("Discard unsaved edits and revert to the shipped preset")
                    .clicked()
                {
                    let id = this.state.preset.clone();
                    this.select_preset(id);
                }

                if ui
                    .add(egui::Button::new("Report a Bug").min_size(report_min))
                    .on_hover_text(
                        "Review and send a diagnostic bug report or save an offline bundle",
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    this.open_manual_bug_report(Some(ctx));
                }
                return;
            }

            let play_check = this.can_play();
            let enabled = play_check.is_ok();
            let btn_label = if this.running_rx.is_some() {
                "Running...".to_owned()
            } else {
                format!("Play {}", game_short_label(this.state.game))
            };
            let (fill, text_color) = if enabled {
                (palette.play_enabled_bg, palette.play_enabled_text)
            } else {
                (palette.play_disabled_bg, palette.play_disabled_text)
            };
            let play_min = if compact_btns {
                Vec2::new(126.0, 34.0)
            } else {
                Vec2::new(150.0, 36.0)
            };
            let join_min = if compact_btns {
                Vec2::new(86.0, 34.0)
            } else {
                Vec2::new(96.0, 36.0)
            };
            let replay_min = if compact_btns {
                Vec2::new(88.0, 34.0)
            } else {
                Vec2::new(98.0, 36.0)
            };
            let report_min = if compact_btns {
                Vec2::new(94.0, 34.0)
            } else {
                Vec2::new(104.0, 36.0)
            };
            let btn = egui::Button::new(
                RichText::new(btn_label)
                    .size(if compact_btns { 14.0 } else { 15.0 })
                    .strong()
                    .color(text_color),
            )
            .fill(fill)
            .min_size(play_min);

            let response = ui.add_enabled(enabled, btn);
            if let Err(reason) = &play_check {
                response.clone().on_disabled_hover_text(reason);
            }
            if response.clicked() {
                let ctx = ui.ctx().clone();
                this.trigger_play(&ctx);
            }

            let join_disabled_reason = if this.running_rx.is_some() {
                Some("Mandrake is already running.")
            } else if this.is_update_installing() {
                Some("Wait for the Mandrake update to finish before launching.")
            } else {
                None
            };
            let join_resp = ui
                .add_enabled(
                    join_disabled_reason.is_none(),
                    egui::Button::new("Join Invite...").min_size(join_min),
                )
                .on_hover_text(
                    "Paste a mandrake://, https://.../join/<room>, or host:port multiplayer invite to confirm and join",
                );
            if let Some(reason) = join_disabled_reason {
                join_resp.clone().on_disabled_hover_text(reason);
            }
            if join_resp.clicked() {
                this.open_join_invite_modal();
            }

            let replay_enabled = play_check.is_ok() && this.film_replay_picker_rx.is_none();
            let replay_resp = ui
                .add_enabled(
                    replay_enabled,
                    egui::Button::new("Replay Film...").min_size(replay_min),
                )
                .on_hover_text(format!(
                    "Pick a saved {} film recording to replay directly",
                    game_short_label(this.state.game)
                ));
            if let Err(reason) = &play_check {
                replay_resp.clone().on_disabled_hover_text(reason);
            } else if this.film_replay_picker_rx.is_some() {
                replay_resp
                    .clone()
                    .on_disabled_hover_text("Saved film file picker is already open.");
            }
            if replay_resp.clicked() {
                let ctx = ui.ctx().clone();
                this.trigger_replay_film_browse(&ctx);
            }

            if ui
                .add(egui::Button::new("Report a Bug").min_size(report_min))
                .on_hover_text("Review and send a diagnostic bug report or save an offline bundle")
                .clicked()
            {
                let ctx = ui.ctx().clone();
                this.open_manual_bug_report(Some(ctx));
            }
        };

        if compact {
            render_status_labels(self, ui);
            ui.add_space(4.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.horizontal_wrapped(|ui| {
                    render_action_buttons(self, ui, true);
                });
            });
        } else {
            ui.horizontal(|ui| {
                let left_width = (ui.available_width() - right_reserve).max(160.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(left_width, 38.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        render_status_labels(self, ui);
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    render_action_buttons(self, ui, false);
                });
            });
        }
        ui.add_space(2.0);
    }
}
