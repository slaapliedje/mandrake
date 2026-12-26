use super::*;

impl LauncherApp {
    pub(super) fn render_modals(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.clone() else {
            return;
        };

        match modal {
            ModalDialog::ClonePreset {
                mut name_input,
                save_pending_edits,
                play_after_save,
            } => {
                let mut open = true;
                let mut submitted = false;
                let title = if play_after_save {
                    "Save Custom Preset & Play"
                } else if save_pending_edits {
                    "Save as Custom Preset"
                } else {
                    "Clone Preset"
                };
                let primary_label = if play_after_save {
                    "Save & Play"
                } else {
                    "Create"
                };
                let max_modal_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 420.0);
                let input_w = (max_modal_w - 28.0).clamp(180.0, 320.0);
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .max_width(max_modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.label("New custom preset name (stored as mandrake.<name>.toml):");
                        let resp = ui.add_sized(
                            Vec2::new(input_w, 28.0),
                            egui::TextEdit::singleline(&mut name_input),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            submitted = true;
                        }
                        let validation = validate_custom_name(&name_input).and_then(|valid| {
                            if self.store.custom_path(&valid).exists() {
                                Err(format!("Preset `{valid}` already exists"))
                            } else {
                                Ok(valid)
                            }
                        });
                        if let Err(err) = &validation {
                            ui.label(RichText::new(err).small().color(palette.status_error_text));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let can_submit = validation.is_ok();
                            let primary_btn = if play_after_save {
                                let (fill, text_color) = if can_submit {
                                    (palette.play_enabled_bg, palette.play_enabled_text)
                                } else {
                                    (palette.play_disabled_bg, palette.play_disabled_text)
                                };
                                egui::Button::new(
                                    RichText::new(primary_label).strong().color(text_color),
                                )
                                .fill(fill)
                            } else {
                                egui::Button::new(primary_label)
                            };
                            if ui.add_enabled(can_submit, primary_btn).clicked() {
                                submitted = true;
                            }
                            if ui.button("Cancel").clicked() {
                                open = false;
                            }
                        });
                    });

                if submitted {
                    self.submit_clone_preset_modal(
                        ctx,
                        name_input,
                        save_pending_edits,
                        play_after_save,
                    );
                } else if open {
                    self.modal = Some(ModalDialog::ClonePreset {
                        name_input,
                        save_pending_edits,
                        play_after_save,
                    });
                } else {
                    self.modal = None;
                }
            }
            ModalDialog::RenamePreset {
                old_name,
                mut new_name,
            } => {
                let mut open = true;
                let mut submitted = false;
                let max_modal_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 420.0);
                let input_w = (max_modal_w - 28.0).clamp(180.0, 320.0);
                egui::Window::new("Rename Custom Preset")
                    .collapsible(false)
                    .resizable(false)
                    .max_width(max_modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.label(format!("Rename `{old_name}` to:"));
                        let resp = ui.add_sized(
                            Vec2::new(input_w, 28.0),
                            egui::TextEdit::singleline(&mut new_name),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            submitted = true;
                        }
                        let validation = validate_custom_name(&new_name).and_then(|valid| {
                            if valid != old_name && self.store.custom_path(&valid).exists() {
                                Err(format!("Preset `{valid}` already exists"))
                            } else {
                                Ok(valid)
                            }
                        });
                        if let Err(err) = &validation {
                            ui.label(RichText::new(err).small().color(palette.status_error_text));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(validation.is_ok(), egui::Button::new("Rename"))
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
                    match self.store.rename_preset(&old_name, &new_name) {
                        Ok(new_id) => {
                            let label = new_id.display_name();
                            self.state.on_preset_renamed(&old_name, &new_id);
                            self.select_preset(new_id);
                            self.status_notice = Some(format!("Renamed preset to `{label}`"));
                            self.modal = None;
                        }
                        Err(e) => {
                            self.error_notice = Some(e);
                            self.modal = Some(ModalDialog::RenamePreset { old_name, new_name });
                        }
                    }
                } else if open {
                    self.modal = Some(ModalDialog::RenamePreset { old_name, new_name });
                } else {
                    self.modal = None;
                }
            }
            ModalDialog::ConfirmDelete { name } => {
                let mut open = true;
                let mut confirm = false;
                let max_modal_w = (ctx.content_rect().width() - 24.0).clamp(240.0, 440.0);
                egui::Window::new("Delete Custom Preset")
                    .collapsible(false)
                    .resizable(false)
                    .max_width(max_modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.label(format!(
                            "Delete custom preset `{name}` (mandrake.{name}.toml)?"
                        ));
                        ui.label(
                            RichText::new("This removes the file from disk and cannot be undone.")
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
                    match self.store.delete_preset(&name) {
                        Ok(()) => {
                            self.state.on_preset_deleted(&name);
                            self.select_preset(PresetId::default());
                            self.status_notice = Some(format!("Deleted preset `{name}`"));
                            self.modal = None;
                        }
                        Err(e) => {
                            self.error_notice = Some(e);
                            self.modal = None;
                        }
                    }
                } else if !open {
                    self.modal = None;
                }
            }
            ModalDialog::ShippedPerMapDefaults => {
                let mut open = true;
                let mut insert_into_editor = false;
                let is_custom = self.state.preset.custom_name().is_some();
                let screen = ctx.content_rect();
                let default_w = (screen.width() - 24.0).clamp(280.0, 680.0);
                let default_h = (screen.height() - 40.0).clamp(220.0, 480.0);
                egui::Window::new("Shipped Per-Map Defaults ([fog], [lighting], [water])")
                    .open(&mut open)
                    .default_size(Vec2::new(default_w, default_h))
                    .max_width((screen.width() - 24.0).max(280.0))
                    .show(ctx, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Copy All").clicked() {
                                ctx.copy_text(self.shipped_per_map_reference.clone());
                                self.status_notice =
                                    Some("Copied shipped per-map defaults.".to_owned());
                            }
                            if ui
                                .add_enabled(
                                    is_custom,
                                    egui::Button::new("Insert into Active Custom Preset"),
                                )
                                .clicked()
                            {
                                insert_into_editor = true;
                            }
                        });
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical()
                            .id_salt("shipped_per_map_modal_scroll")
                            .show(ui, |ui| {
                                let mut ro = self.shipped_per_map_reference.clone();
                                ui.add_sized(
                                    Vec2::new(ui.available_width(), 400.0),
                                    egui::TextEdit::multiline(&mut ro)
                                        .font(egui::TextStyle::Monospace)
                                        .interactive(false),
                                );
                            });
                    });
                if insert_into_editor {
                    if self.per_map_text.trim().is_empty() {
                        self.per_map_text = self.shipped_per_map_reference.clone();
                    } else {
                        self.per_map_text.push_str("\n\n");
                        self.per_map_text.push_str(&self.shipped_per_map_reference);
                    }
                    self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                    self.modal = None;
                } else if !open {
                    self.modal = None;
                }
            }
            ModalDialog::ImportMyth2Controls {
                target_profile,
                source_path,
                parsed,
                mut selected_set,
            } => {
                let mut open = true;
                let mut browse_clicked = false;
                let mut import_clicked = false;
                let picker_busy = self.controls_import_picker_rx.is_some();

                let modal_w = (ctx.content_rect().width() - 24.0).clamp(280.0, 560.0);
                egui::Window::new("Import Controls from Myth II")
                    .collapsible(false)
                    .resizable(false)
                    .min_width(modal_w)
                    .max_width(modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);

                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("Target profile:")
                                    .strong()
                                    .color(palette.secondary_text),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} ({})",
                                    target_profile.label(),
                                    target_profile.table_name()
                                ))
                                .strong()
                                .color(palette.body_text),
                            );
                        });

                        ui.add_space(4.0);
                        egui::Frame::group(ui.style())
                            .fill(palette.card_bg)
                            .stroke(Stroke::new(1.0, palette.card_border))
                            .inner_margin(Margin::symmetric(10, 6))
                            .corner_radius(CornerRadius::same(6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("Myth II preferences/input file:")
                                            .strong()
                                            .color(palette.secondary_text),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add_enabled(
                                                    !picker_busy,
                                                    egui::Button::new("Browse…"),
                                                )
                                                .clicked()
                                            {
                                                browse_clicked = true;
                                            }
                                        },
                                    );
                                });
                                match &source_path {
                                    Some(path) => {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(path.display().to_string())
                                                    .small()
                                                    .monospace()
                                                    .color(palette.body_text),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    None => {
                                        ui.label(
                                            RichText::new("Not auto-detected")
                                                .small()
                                                .italics()
                                                .color(palette.muted_text),
                                        );
                                    }
                                }
                            });

                        ui.add_space(6.0);
                        match &parsed {
                            Err(err) => {
                                let (bg, border, text_col) = if source_path.is_some() {
                                    (
                                        palette.error_banner_bg,
                                        palette.error_banner_border,
                                        palette.error_banner_text,
                                    )
                                } else {
                                    (
                                        palette.warn_banner_bg,
                                        palette.warn_banner_border,
                                        palette.warn_banner_text,
                                    )
                                };
                                egui::Frame::group(ui.style())
                                    .fill(bg)
                                    .stroke(Stroke::new(1.0, border))
                                    .inner_margin(Margin::same(10))
                                    .corner_radius(CornerRadius::same(6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(err).small().color(text_col),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                            Ok(prefs) => {
                                if selected_set >= prefs.sets.len() {
                                    selected_set = prefs.active_set;
                                }
                                ui.label(
                                    RichText::new("Choose a Myth II control set to import:")
                                        .strong()
                                        .color(palette.secondary_text),
                                );
                                ui.add_space(2.0);
                                egui::Frame::group(ui.style())
                                    .fill(palette.card_bg)
                                    .stroke(Stroke::new(1.0, palette.card_border))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .corner_radius(CornerRadius::same(6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.spacing_mut().interact_size.y = 20.0;
                                        for set in &prefs.sets {
                                            ui.horizontal(|ui| {
                                                let layout_tag = match set.preset {
                                                    LayoutPreset::RightHanded => "Right Handed",
                                                    LayoutPreset::LeftHanded => "Left Handed",
                                                };
                                                let label = RichText::new(&set.name)
                                                    .strong()
                                                    .color(palette.body_text);
                                                ui.radio_value(
                                                    &mut selected_set,
                                                    set.index,
                                                    label,
                                                );
                                                ui.label(
                                                    RichText::new(format!("({layout_tag})"))
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                if set.index == prefs.active_set {
                                                    egui::Frame::new()
                                                        .fill(palette.selected_badge_bg)
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            palette.selected_badge_border,
                                                        ))
                                                        .inner_margin(Margin::symmetric(6, 1))
                                                        .corner_radius(CornerRadius::same(8))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new("Active in Myth II")
                                                                    .small()
                                                                    .strong()
                                                                    .color(
                                                                        palette.selected_badge_text,
                                                                    ),
                                                            );
                                                        });
                                                }
                                            });
                                        }
                                    });

                                if let Some(chosen) = prefs.sets.get(selected_set) {
                                    ui.add_space(6.0);
                                    render_myth2_import_preview(ui, chosen, &palette);
                                }

                                ui.add_space(6.0);
                                egui::Frame::group(ui.style())
                                    .fill(palette.info_banner_bg)
                                    .stroke(Stroke::new(1.0, palette.info_banner_border))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .corner_radius(CornerRadius::same(6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(
                                                    "Mandrake client-only bindings (Quit, Screenshot, Game Speed, Fullscreen, Quicksave, etc.) will be preserved.",
                                                )
                                                .small()
                                                .color(palette.info_banner_text),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        }

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let can_import = parsed.is_ok();
                            let (fill, text_color) = if can_import {
                                (palette.play_enabled_bg, palette.play_enabled_text)
                            } else {
                                (palette.play_disabled_bg, palette.play_disabled_text)
                            };
                            if ui
                                .add_enabled(
                                    can_import,
                                    egui::Button::new(
                                        RichText::new("Import").strong().color(text_color),
                                    )
                                    .fill(fill),
                                )
                                .clicked()
                            {
                                import_clicked = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Cancel").clicked() {
                                        open = false;
                                    }
                                },
                            );
                        });
                    });

                if import_clicked {
                    if let Ok(prefs) = &parsed
                        && let Some(chosen) = prefs.sets.get(selected_set)
                    {
                        self.apply_myth2_controls_import(target_profile, chosen);
                    }
                } else if !open {
                    self.modal = None;
                } else {
                    if browse_clicked {
                        self.trigger_myth2_controls_import_browse(ctx, source_path.as_deref());
                    }
                    self.modal = Some(ModalDialog::ImportMyth2Controls {
                        target_profile,
                        source_path,
                        parsed,
                        selected_set,
                    });
                }
            }
            ModalDialog::JoinInvite {
                mut input,
                mut direct_game,
                mut error,
            } => {
                let mut open = true;
                let mut confirm_clicked = false;
                let mut cancel_resolve = false;
                let resolving = self.invite_resolve_rx.is_some();
                let trimmed_empty = input.trim().is_empty();
                let parsed = (!trimmed_empty).then(|| parse_launcher_invite_input(&input));

                let modal_w = (ctx.content_rect().width() - 24.0).clamp(200.0, 520.0);
                egui::Window::new("Join Multiplayer Invite")
                    .collapsible(false)
                    .resizable(false)
                    .min_width(modal_w)
                    .max_width(modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let palette = LauncherPalette::for_ui(ui);
                        ui.label("Paste an invite link or server address:");
                        let input_w = ui.available_width().max(140.0);
                        let resp = ui.add_enabled(
                            !resolving,
                            egui::TextEdit::singleline(&mut input)
                                .desired_width(input_w)
                                .font(egui::TextStyle::Monospace)
                                .hint_text(
                                    "mandrake://join/host/room, https://host/join/room, or host:port",
                                ),
                        );
                        if resp.changed() {
                            error = None;
                        }

                        ui.add_space(6.0);
                        match &parsed {
                            None => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Accepts mandrake://join/<host>/<room>, https://<host>/join/<room>, mandrake://tcp/<host>:<port>, or direct <host>:<port>.",
                                        )
                                        .small()
                                        .color(palette.muted_text),
                                    )
                                    .wrap(),
                                );
                            }
                            Some(Err(parse_err)) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(parse_err)
                                            .small()
                                            .color(palette.status_error_text),
                                    )
                                    .wrap(),
                                );
                            }
                            Some(Ok(target)) => {
                                egui::Frame::group(ui.style())
                                    .fill(palette.card_bg)
                                    .stroke(Stroke::new(1.0, palette.card_border))
                                    .inner_margin(Margin::symmetric(10, 8))
                                    .corner_radius(CornerRadius::same(6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            RichText::new("Confirm Connection Target")
                                                .small()
                                                .strong()
                                                .color(palette.heading_text),
                                        );
                                        ui.add_space(4.0);
                                        match target {
                                            mandrake_conf::InviteTarget::Room {
                                                host,
                                                http_port,
                                                room,
                                                ..
                                            } => {
                                                let authority =
                                                    mandrake_conf::format_authority(host, *http_port);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new("Server:")
                                                            .small()
                                                            .strong()
                                                            .color(palette.secondary_text),
                                                    );
                                                    ui.label(
                                                        RichText::new(&authority)
                                                            .small()
                                                            .monospace()
                                                            .color(palette.body_text),
                                                    );
                                                });
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new("Room:")
                                                            .small()
                                                            .strong()
                                                            .color(palette.secondary_text),
                                                    );
                                                    ui.label(
                                                        RichText::new(room)
                                                            .small()
                                                            .monospace()
                                                            .color(palette.body_text),
                                                    );
                                                });
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new("Game:")
                                                            .small()
                                                            .strong()
                                                            .color(palette.secondary_text),
                                                    );
                                                    ui.label(
                                                        RichText::new(game_label(Game::Myth2))
                                                            .small()
                                                            .strong()
                                                            .color(palette.body_text),
                                                    );
                                                });
                                                ui.add_space(4.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(
                                                            "Joining a multi-room link launches Myth II and queries the room server over HTTPS.",
                                                        )
                                                        .small()
                                                        .color(palette.info_banner_text),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                            mandrake_conf::InviteTarget::DirectTcp {
                                                host,
                                                port,
                                            } => {
                                                let addr = mandrake_conf::format_host_port(host, *port);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new("Server (TCP):")
                                                            .small()
                                                            .strong()
                                                            .color(palette.secondary_text),
                                                    );
                                                    ui.label(
                                                        RichText::new(&addr)
                                                            .small()
                                                            .monospace()
                                                            .color(palette.body_text),
                                                    );
                                                });
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new("Game:")
                                                            .small()
                                                            .strong()
                                                            .color(palette.secondary_text),
                                                    );
                                                    ui.add_enabled_ui(!resolving, |ui| {
                                                        for candidate in ALL_GAMES {
                                                            let selected = direct_game == candidate;
                                                            if ui
                                                                .selectable_label(
                                                                    selected,
                                                                    RichText::new(game_short_label(
                                                                        candidate,
                                                                    ))
                                                                    .small(),
                                                                )
                                                                .clicked()
                                                                && !selected
                                                            {
                                                                direct_game = candidate;
                                                                error = None;
                                                            }
                                                        }
                                                    });
                                                });
                                                ui.add_space(4.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "Launches {} and connects directly to {addr}.",
                                                            game_label(direct_game)
                                                        ))
                                                        .small()
                                                        .color(palette.secondary_text),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                        }
                                    });

                                let live_ready = match target {
                                    mandrake_conf::InviteTarget::Room { .. } => {
                                        self.can_play_game(Game::Myth2)
                                    }
                                    mandrake_conf::InviteTarget::DirectTcp { .. } => {
                                        self.can_play_game(direct_game)
                                    }
                                };
                                if let Err(reason) = &live_ready {
                                    ui.add_space(6.0);
                                    egui::Frame::group(ui.style())
                                        .fill(palette.warn_banner_bg)
                                        .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                        .inner_margin(Margin::same(8))
                                        .corner_radius(CornerRadius::same(6))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(reason)
                                                        .small()
                                                        .color(palette.warn_banner_text),
                                                )
                                                .wrap(),
                                            );
                                        });
                                }
                            }
                        }

                        if let Some(err_msg) = &error {
                            ui.add_space(6.0);
                            egui::Frame::group(ui.style())
                                .fill(palette.error_banner_bg)
                                .stroke(Stroke::new(1.0, palette.error_banner_border))
                                .inner_margin(Margin::same(8))
                                .corner_radius(CornerRadius::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(err_msg)
                                                .small()
                                                .color(palette.error_banner_text),
                                        )
                                        .wrap(),
                                    );
                                });
                        }

                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if resolving {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Resolving room over HTTPS...")
                                        .small()
                                        .color(palette.secondary_text),
                                );
                                if ui.button("Cancel").clicked() {
                                    cancel_resolve = true;
                                }
                            } else {
                                let ready_check = parsed.as_ref().and_then(|res| match res {
                                    Ok(mandrake_conf::InviteTarget::Room { .. }) => {
                                        Some(self.can_play_game(Game::Myth2))
                                    }
                                    Ok(mandrake_conf::InviteTarget::DirectTcp { .. }) => {
                                        Some(self.can_play_game(direct_game))
                                    }
                                    Err(_) => None,
                                });
                                let can_confirm = matches!(&parsed, Some(Ok(_)))
                                    && ready_check.as_ref().is_some_and(Result::is_ok);
                                let (fill, text_color) = if can_confirm {
                                    (palette.play_enabled_bg, palette.play_enabled_text)
                                } else {
                                    (palette.play_disabled_bg, palette.play_disabled_text)
                                };
                                let confirm_resp = ui.add_enabled(
                                    can_confirm,
                                    egui::Button::new(
                                        RichText::new("Confirm & Join").strong().color(text_color),
                                    )
                                    .fill(fill),
                                );
                                if let Some(Err(reason)) = &ready_check {
                                    confirm_resp.clone().on_disabled_hover_text(reason);
                                }
                                if confirm_resp.clicked() {
                                    confirm_clicked = true;
                                }
                                if ui.button("Cancel").clicked() {
                                    open = false;
                                }
                            }
                        });
                    });

                if cancel_resolve {
                    self.invite_resolve_rx = None;
                    self.modal = Some(ModalDialog::JoinInvite {
                        input,
                        direct_game,
                        error,
                    });
                } else if confirm_clicked {
                    let reparsed = parse_launcher_invite_input(&input).ok();
                    self.modal = Some(ModalDialog::JoinInvite {
                        input,
                        direct_game,
                        error,
                    });
                    if let Some(target) = reparsed {
                        self.start_invite_join(ctx, target, direct_game);
                    }
                } else if !open {
                    self.invite_resolve_rx = None;
                    self.modal = None;
                } else {
                    self.modal = Some(ModalDialog::JoinInvite {
                        input,
                        direct_game,
                        error,
                    });
                }
            }
        }
    }

    pub(super) fn render_update_modal(&mut self, ctx: &egui::Context) {
        let Some((phase, target, is_open)) = self
            .update_modal
            .as_ref()
            .map(|m| (m.phase.clone(), m.target, m.open))
        else {
            return;
        };
        if !is_open {
            return;
        }

        let game_running = self.running_rx.is_some();
        let missing_binaries = self.missing_bundled_binaries();
        let mut close_modal = false;
        let mut hide_only = false;
        let mut trigger_recheck = false;
        let mut trigger_install = false;
        let mut trigger_relaunch = false;
        let mut open_external_url: Option<String> = None;

        let modal_w = (ctx.content_rect().width() - 24.0).clamp(280.0, 520.0);
        egui::Window::new("Mandrake Update")
            .collapsible(false)
            .resizable(false)
            .min_width(modal_w)
            .max_width(modal_w)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let palette = LauncherPalette::for_ui(ui);

                egui::Frame::group(ui.style())
                    .fill(palette.card_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .inner_margin(Margin::same(10))
                    .corner_radius(CornerRadius::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Installed: v{CURRENT_VERSION}"))
                                    .strong()
                                    .color(palette.body_text),
                            );
                            if let Some(rel) = phase.release() {
                                ui.add_space(12.0);
                                let latest_color = match &phase {
                                    UpdatePhase::UpToDate { .. }
                                    | UpdatePhase::Installed { .. } => palette.status_ok_text,
                                    _ => palette.accent_text,
                                };
                                ui.label(
                                    RichText::new(format!("Latest: {}", rel.tag_name))
                                        .strong()
                                        .color(latest_color),
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(target.display_name())
                                            .small()
                                            .color(palette.muted_text),
                                    );
                                },
                            );
                        });
                    });

                ui.add_space(10.0);

                match &phase {
                    UpdatePhase::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Checking GitHub Releases for updates...")
                                    .color(palette.body_text),
                            );
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    UpdatePhase::UpToDate {
                        release,
                        install_check,
                    } => {
                        ui.label(
                            RichText::new(format!(
                                "You are up to date (v{CURRENT_VERSION})."
                            ))
                            .strong()
                            .color(palette.status_ok_text),
                        );

                        let can_reinstall_target = release.asset.is_some()
                            && release.checksums_asset.is_some()
                            && install_check.is_ok();
                        let has_missing_binaries = !missing_binaries.is_empty();

                        if has_missing_binaries && install_check.is_ok() {
                            let missing_list = missing_binaries.join(" and ");
                            let verb = if missing_binaries.len() == 1 {
                                "is"
                            } else {
                                "are"
                            };
                            let pronoun = if missing_binaries.len() == 1 {
                                "it"
                            } else {
                                "them"
                            };
                            let upgrade_note = if missing_binaries.contains(&"mandrake-server") {
                                " (this can happen after upgrading from v0.7.3 or earlier)"
                            } else {
                                ""
                            };
                            ui.add_space(6.0);
                            egui::Frame::group(ui.style())
                                .fill(palette.warn_banner_bg)
                                .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                .inner_margin(Margin::same(8))
                                .corner_radius(CornerRadius::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(format!(
                                            "{missing_list} {verb} missing from this installation{upgrade_note}. Reinstall {} to restore {pronoun}.",
                                            release.tag_name
                                        ))
                                        .small()
                                        .color(palette.warn_banner_text),
                                    );
                                });
                        }

                        render_release_notes_box(ui, &release.body, &palette);
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if can_reinstall_target {
                                let can_click = !game_running;
                                if has_missing_binaries {
                                    let (fill, text_color) = if can_click {
                                        (palette.play_enabled_bg, palette.play_enabled_text)
                                    } else {
                                        (palette.play_disabled_bg, palette.play_disabled_text)
                                    };
                                    let btn = egui::Button::new(
                                        RichText::new(format!(
                                            "Reinstall / Repair {}",
                                            release.tag_name
                                        ))
                                        .strong()
                                        .color(text_color),
                                    )
                                    .fill(fill);
                                    let resp = ui.add_enabled(can_click, btn);
                                    if game_running {
                                        resp.clone().on_disabled_hover_text(
                                            "Close the running game before reinstalling.",
                                        );
                                    }
                                    if resp.clicked() {
                                        trigger_install = true;
                                    }
                                } else {
                                    let resp = ui.add_enabled(can_click, egui::Button::new("Reinstall"));
                                    if game_running {
                                        resp.clone().on_disabled_hover_text(
                                            "Close the running game before reinstalling.",
                                        );
                                    }
                                    if resp.clicked() {
                                        trigger_install = true;
                                    }
                                }
                            }
                            if ui.button("Check Again").clicked() {
                                trigger_recheck = true;
                            }
                            if ui.button("Open Release Page").clicked() {
                                open_external_url = Some(release.html_url.clone());
                            }
                            if ui.button("Close").clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    UpdatePhase::Available {
                        release,
                        install_check,
                    } => {
                        egui::Frame::group(ui.style())
                            .fill(palette.info_banner_bg)
                            .stroke(Stroke::new(1.0, palette.info_banner_border))
                            .inner_margin(Margin::same(10))
                            .corner_radius(CornerRadius::same(6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(format!(
                                        "Mandrake {} is available.",
                                        release.tag_name
                                    ))
                                    .strong()
                                    .color(palette.info_banner_text),
                                );
                                if let Some(asset) = &release.asset {
                                    let size_label = if asset.size > 0 {
                                        format!(" ({})", crate::format_bytes(asset.size))
                                    } else {
                                        String::new()
                                    };
                                    let checksum_note = if release.checksums_asset.is_some() {
                                        "  |  SHA-256 verified"
                                    } else {
                                        "  |  SHA256SUMS.txt missing"
                                    };
                                    ui.label(
                                        RichText::new(format!(
                                            "Package: {}{size_label}{checksum_note}",
                                            asset.name
                                        ))
                                        .small()
                                        .color(palette.info_banner_text),
                                    );
                                }
                            });

                        render_release_notes_box(ui, &release.body, &palette);

                        let disabled_reason = if release.asset.is_none() {
                            Some(format!(
                                "No prebuilt archive found for {}. Download manually from GitHub Releases.",
                                target.display_name()
                            ))
                        } else if release.checksums_asset.is_none() {
                            Some(
                                "Release is missing SHA256SUMS.txt; automatic installation requires SHA-256 verification. Download manually from GitHub Releases."
                                    .to_owned(),
                            )
                        } else if let Err(reason) = install_check {
                            Some(reason.clone())
                        } else if game_running {
                            Some("Close the running game before installing an update.".to_owned())
                        } else {
                            None
                        };

                        if let Some(reason) = &disabled_reason {
                            ui.add_space(6.0);
                            egui::Frame::group(ui.style())
                                .fill(palette.warn_banner_bg)
                                .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                .inner_margin(Margin::same(8))
                                .corner_radius(CornerRadius::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(reason)
                                            .small()
                                            .color(palette.warn_banner_text),
                                    );
                                });
                        }

                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            let can_install = disabled_reason.is_none();
                            let (fill, text_color) = if can_install {
                                (palette.play_enabled_bg, palette.play_enabled_text)
                            } else {
                                (palette.play_disabled_bg, palette.play_disabled_text)
                            };
                            let btn = egui::Button::new(
                                RichText::new("Download & Install")
                                    .strong()
                                    .color(text_color),
                            )
                            .fill(fill);
                            let resp = ui.add_enabled(can_install, btn);
                            if let Some(reason) = &disabled_reason {
                                resp.clone().on_disabled_hover_text(reason);
                            }
                            if resp.clicked() {
                                trigger_install = true;
                            }

                            if ui.button("Check Again").clicked() {
                                trigger_recheck = true;
                            }
                            if ui.button("Open Release Page").clicked() {
                                open_external_url = Some(release.html_url.clone());
                            }
                            if ui.button("Close").clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    UpdatePhase::Downloading {
                        release,
                        downloaded,
                        total,
                    } => {
                        let asset_name = release
                            .asset
                            .as_ref()
                            .map_or("release archive", |a| a.name.as_str());
                        ui.label(
                            RichText::new(format!("Downloading {asset_name}..."))
                                .strong()
                                .color(palette.body_text),
                        );
                        ui.add_space(6.0);
                        let (fraction, progress_text) = match *total {
                            Some(t) if t > 0 => {
                                let frac = (*downloaded as f32 / t as f32).clamp(0.0, 1.0);
                                let pct = frac * 100.0;
                                (
                                    frac,
                                    format!(
                                        "{} / {} ({pct:.0}%)",
                                        crate::format_bytes(*downloaded),
                                        crate::format_bytes(t)
                                    ),
                                )
                            }
                            _ => (
                                0.0,
                                format!("{} downloaded...", crate::format_bytes(*downloaded)),
                            ),
                        };
                        let mut bar = egui::ProgressBar::new(fraction).text(progress_text);
                        if total.is_none_or(|t| t == 0) {
                            bar = bar.animate(true);
                        }
                        ui.add(bar);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Please wait while the update downloads.")
                                .small()
                                .color(palette.muted_text),
                        );
                    }
                    UpdatePhase::Verifying { .. } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(
                                    "Verifying SHA-256 checksum against SHA256SUMS.txt...",
                                )
                                .strong()
                                .color(palette.body_text),
                            );
                        });
                    }
                    UpdatePhase::Installing { .. } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Extracting and installing update...")
                                    .strong()
                                    .color(palette.body_text),
                            );
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Your mandrake.toml configuration, saves, films, and plugins will not be modified.",
                            )
                            .small()
                            .color(palette.muted_text),
                        );
                    }
                    UpdatePhase::Installed { release, outcome } => {
                        egui::Frame::group(ui.style())
                            .fill(palette.info_banner_bg)
                            .stroke(Stroke::new(1.0, palette.info_banner_border))
                            .inner_margin(Margin::same(10))
                            .corner_radius(CornerRadius::same(6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(format!(
                                        "Mandrake {} installed successfully!",
                                        release.tag_name
                                    ))
                                    .strong()
                                    .color(palette.status_ok_text),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Updated {} item(s). Your configuration, saves, films, and plugins were preserved.",
                                        outcome.updated_files.len()
                                    ))
                                    .small()
                                    .color(palette.info_banner_text),
                                );
                            });

                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Restart Launcher")
                                            .strong()
                                            .color(palette.play_enabled_text),
                                    )
                                    .fill(palette.play_enabled_bg),
                                )
                                .clicked()
                            {
                                trigger_relaunch = true;
                            }
                            if ui.button("Open Release Page").clicked() {
                                open_external_url = Some(release.html_url.clone());
                            }
                            if ui.button("Later").clicked() {
                                hide_only = true;
                            }
                        });
                    }
                    UpdatePhase::Error { message, release } => {
                        egui::Frame::group(ui.style())
                            .fill(palette.error_banner_bg)
                            .stroke(Stroke::new(1.0, palette.error_banner_border))
                            .inner_margin(Margin::same(10))
                            .corner_radius(CornerRadius::same(6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(message).color(palette.error_banner_text),
                                );
                            });

                        let release_url = release
                            .as_ref()
                            .map_or(GITHUB_RELEASES_PAGE_URL, |r| r.html_url.as_str())
                            .to_owned();

                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Try Again").clicked() {
                                trigger_recheck = true;
                            }
                            if ui.button("Open GitHub Releases").clicked() {
                                open_external_url = Some(release_url);
                            }
                            if ui.button("Close").clicked() {
                                close_modal = true;
                            }
                        });
                    }
                }
            });

        if let Some(url) = open_external_url
            && let Err(err) = open_url(&url)
        {
            self.error_notice = Some(format!("Failed to open browser: {err}"));
        }
        if trigger_recheck {
            self.start_update_check(Some(ctx));
        } else if trigger_install {
            self.start_update_install(Some(ctx));
        } else if trigger_relaunch {
            self.trigger_relaunch_after_update(ctx);
        } else if hide_only {
            if let Some(m) = self.update_modal.as_mut() {
                m.open = false;
            }
        } else if close_modal {
            self.update_modal = None;
            self.update_rx = None;
        }
    }
}

fn format_action_key(set: &Myth2InputSet, action: ControlAction) -> String {
    set.bindings
        .get(&action)
        .filter(|keys| !keys.is_empty())
        .map_or_else(|| "–".to_owned(), |keys| format_binding_list(keys))
}

fn summarize_extra_options(opts: &crate::controls::ControlOptions) -> String {
    let mut flags = Vec::new();
    if opts.top_corners_rotate_camera {
        flags.push("Top corners rotate");
    }
    if opts.bottom_corners_orbit_camera {
        flags.push("Bottom corners orbit");
    }
    if opts.reverse_axis {
        flags.push("Reverse axis");
    }
    if opts.left_click_doesnt_gesture {
        flags.push("Left click no gesture");
    }
    if opts.tfl_mouse_actions {
        flags.push("TFL mouse");
    }
    if opts.use_control_bar_inventory {
        flags.push("Control bar inventory");
    }
    if opts.alternate_preset_recall {
        flags.push("Alt preset recall");
    }
    if opts.right_click_through_ui {
        flags.push("Right click through UI");
    }
    if opts.tilde_ignores_inventory {
        flags.push("Tilde ignores inventory");
    }
    if opts.alternate_unit_selection {
        flags.push("Alt unit selection");
    }
    if !opts.system_keyboard_layout {
        flags.push("Non-system keyboard layout");
    }
    if flags.is_empty() {
        "None".to_owned()
    } else {
        flags.join(", ")
    }
}

fn render_myth2_import_preview(ui: &mut egui::Ui, set: &Myth2InputSet, palette: &LauncherPalette) {
    let move_keys = format!(
        "{} / {} / {} / {}",
        format_action_key(set, ControlAction::MoveForward),
        format_action_key(set, ControlAction::MoveBackward),
        format_action_key(set, ControlAction::MoveLeft),
        format_action_key(set, ControlAction::MoveRight),
    );
    let turn_orbit_keys = format!(
        "Turn {} / {}   •   Orbit {} / {}   •   Zoom {} / {}",
        format_action_key(set, ControlAction::TurnLeft),
        format_action_key(set, ControlAction::TurnRight),
        format_action_key(set, ControlAction::OrbitLeft),
        format_action_key(set, ControlAction::OrbitRight),
        format_action_key(set, ControlAction::ZoomIn),
        format_action_key(set, ControlAction::ZoomOut),
    );
    let edge_scroll = if set.options.enable_mouse_movement {
        format!("On ({})", set.options.horiz_mouse_movement.label())
    } else {
        format!("Off ({})", set.options.horiz_mouse_movement.label())
    };
    let extras = summarize_extra_options(&set.options);

    egui::Frame::group(ui.style())
        .fill(palette.card_bg)
        .stroke(Stroke::new(1.0, palette.card_border))
        .inner_margin(Margin::symmetric(10, 6))
        .corner_radius(CornerRadius::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = 16.0;
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(format!("Preview: {}", set.name))
                    .strong()
                    .color(palette.accent_text),
            );
            egui::Grid::new("myth2_import_preview_grid")
                .num_columns(2)
                .spacing([10.0, 2.0])
                .min_row_height(15.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Camera:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Move {move_keys}   •   {turn_orbit_keys}"))
                                .small()
                                .monospace()
                                .color(palette.body_text),
                        )
                        .wrap(),
                    );
                    ui.end_row();

                    ui.label(
                        RichText::new("Mouse & Keys:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Right Click: {}   •   Wheel: {}   •   Caps Lock: {}",
                                set.options.right_click.label(),
                                set.options.mouse_wheel.label(),
                                set.options.caps_lock.label(),
                            ))
                            .small()
                            .color(palette.body_text),
                        )
                        .wrap(),
                    );
                    ui.end_row();

                    ui.label(
                        RichText::new("Edge Scrolling:")
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{edge_scroll}   •   Other: {extras}"))
                                .small()
                                .color(palette.body_text),
                        )
                        .wrap(),
                    );
                    ui.end_row();
                });
        });
}

fn render_release_notes_box(ui: &mut egui::Ui, body: &str, palette: &LauncherPalette) {
    ui.add_space(8.0);
    ui.label(
        RichText::new("Release Notes")
            .small()
            .strong()
            .color(palette.secondary_text),
    );
    ui.add_space(2.0);
    egui::Frame::group(ui.style())
        .fill(palette.card_bg)
        .stroke(Stroke::new(1.0, palette.card_border))
        .inner_margin(Margin::same(8))
        .corner_radius(CornerRadius::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("update_release_notes_scroll")
                .max_height(190.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let trimmed = body.trim();
                    if trimmed.is_empty() {
                        ui.label(
                            RichText::new("No release notes provided.")
                                .italics()
                                .color(palette.muted_text),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(trimmed).size(12.5).color(palette.body_text),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                });
        });
}
