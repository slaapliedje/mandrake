use super::*;

impl LauncherApp {
    pub(super) fn render_per_map_tab(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let is_shipped = self.state.preset.is_shipped();

        ui.label(
            RichText::new(
                "Edit only this preset's [fog], [lighting], and [water] tables (including [fog.map.*], [fog.tfl.map.*], [lighting.map.*], [lighting.tfl.map.*], [water.map.*], and [water.tfl.map.*]). Other tables are left untouched.",
            )
            .color(palette.secondary_text),
        );
        ui.add_space(8.0);

        if is_shipped {
            egui::Frame::group(ui.style())
                .fill(palette.info_banner_bg)
                .stroke(Stroke::new(1.0, palette.info_banner_border))
                .inner_margin(Margin::same(10))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(
                                "Shipped presets are read-only. Clone into a custom preset to edit per-map TOML overrides.",
                            )
                            .color(palette.info_banner_text),
                        );
                        if ui.button("Clone to Custom Preset...").clicked() {
                            self.modal = Some(ModalDialog::ClonePreset {
                                name_input: self.store.suggest_clone_name(&self.state.preset),
                                save_pending_edits: self.shipped_modified,
                                play_after_save: false,
                            });
                        }
                    });
                });
            ui.add_space(8.0);
        }

        let game_dir = self
            .folders
            .effective_dir(self.per_map_game.game())
            .map(Path::to_path_buf);
        let (maps_slice, maps_scanning) =
            self.map_catalog
                .ensure_maps(self.per_map_game, game_dir.as_deref(), Some(ui.ctx()));
        let maps: Vec<MapEntry> = maps_slice.to_vec();
        let selected_map = self
            .per_map_selected_id
            .as_deref()
            .and_then(|id| maps.iter().find(|m| m.mesh_id == id))
            .or_else(|| maps.first())
            .cloned();
        if let Some(m) = &selected_map
            && self.per_map_selected_id.as_deref() != Some(m.mesh_id.as_str())
        {
            self.per_map_selected_id = Some(m.mesh_id.clone());
        }

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::symmetric(11, 8))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Add Map Block:")
                            .strong()
                            .color(palette.heading_text),
                    );

                    for candidate in PerMapGame::ALL {
                        let active = self.per_map_game == candidate;
                        if ui.selectable_label(active, candidate.label()).clicked() && !active {
                            self.per_map_game = candidate;
                            self.per_map_selected_id = None;
                            self.per_map_search.clear();
                            self.per_map_add_notice = None;
                        }
                    }

                    ui.separator();
                    ui.label(RichText::new("Map:").color(palette.secondary_text));
                    let map_label = selected_map
                        .as_ref()
                        .map_or_else(|| "(No maps)".to_owned(), MapEntry::display_label);
                    let mut newly_selected: Option<String> = None;
                    egui::ComboBox::from_id_salt("per_map_picker_combo")
                        .width(270.0)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .selected_text(map_label)
                        .show_ui(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    Vec2::new(205.0, 24.0),
                                    egui::TextEdit::singleline(&mut self.per_map_search)
                                        .hint_text("Search name or ID..."),
                                );
                                if ui
                                    .add_enabled(
                                        !self.per_map_search.is_empty(),
                                        egui::Button::new("Clear"),
                                    )
                                    .clicked()
                                {
                                    self.per_map_search.clear();
                                }
                            });
                            ui.separator();
                            let query = self.per_map_search.trim().to_ascii_lowercase();
                            egui::ScrollArea::vertical()
                                .id_salt("per_map_picker_list")
                                .max_height(240.0)
                                .show(ui, |ui| {
                                    let mut any = false;
                                    for entry in &maps {
                                        let label = entry.display_label();
                                        if !query.is_empty()
                                            && !label.to_ascii_lowercase().contains(&query)
                                            && !entry.mesh_id.to_ascii_lowercase().contains(&query)
                                        {
                                            continue;
                                        }
                                        any = true;
                                        let is_cur = self.per_map_selected_id.as_deref()
                                            == Some(entry.mesh_id.as_str());
                                        if ui.selectable_label(is_cur, &label).clicked() {
                                            newly_selected = Some(entry.mesh_id.clone());
                                            ui.close();
                                        }
                                    }
                                    if !any {
                                        ui.label(
                                            RichText::new("No maps match filter.")
                                                .italics()
                                                .color(palette.muted_text),
                                        );
                                    }
                                });
                        });
                    if let Some(id) = newly_selected {
                        self.per_map_selected_id = Some(id);
                        self.per_map_add_notice = None;
                    }
                    if maps_scanning {
                        ui.spinner();
                    }

                    ui.label(RichText::new("Type:").color(palette.secondary_text));
                    if enum_combo_width(
                        ui,
                        "per_map_block_kind",
                        96.0,
                        &mut self.per_map_block_kind,
                        &PerMapBlockKind::ALL,
                        PerMapBlockKind::label,
                    ) {
                        self.per_map_add_notice = None;
                    }

                    let can_add = !is_shipped && selected_map.is_some();
                    let add_resp = ui
                        .add_enabled(can_add, egui::Button::new("Add Block"))
                        .on_disabled_hover_text(
                            "Clone this shipped preset into a custom preset to add per-map blocks.",
                        );
                    if add_resp.clicked()
                        && let Some(entry) = selected_map.as_ref()
                    {
                        match append_map_block(
                            &self.per_map_text,
                            self.per_map_game,
                            self.per_map_block_kind,
                            entry,
                        ) {
                            AppendBlockResult::Appended(next) => {
                                self.per_map_text = next;
                                self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                                self.per_map_add_notice = Some((
                                    false,
                                    format!(
                                        "Added {} block for {}. Click Save Per-Map Options to persist.",
                                        self.per_map_block_kind.label(),
                                        entry.display_label()
                                    ),
                                ));
                            }
                            AppendBlockResult::Duplicate { header } => {
                                self.per_map_add_notice = Some((
                                    true,
                                    format!(
                                        "{header} already exists in this preset — edit the existing table below."
                                    ),
                                ));
                            }
                        }
                    }
                });

                if let Some((is_warning, msg)) = &self.per_map_add_notice {
                    ui.add_space(4.0);
                    let color = if *is_warning {
                        palette.status_warn_text
                    } else {
                        palette.status_ok_text
                    };
                    ui.label(RichText::new(msg).small().color(color));
                }
            });
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            let ballistic_m2_check = self.can_launch_ballistic(Game::Myth2).map(|_| ());
            let studio_resp = ui
                .add_enabled(
                    ballistic_m2_check.is_ok(),
                    egui::Button::new("Open Ballistic Preset Studio"),
                )
                .on_hover_text(
                    "Open Mandrake Ballistic in Myth II Studio mode for live 3D WYSIWYG editing of [lighting], [fog], and [water] *.preset.toml files",
                );
            if let Err(reason) = &ballistic_m2_check {
                studio_resp.clone().on_disabled_hover_text(reason);
            }
            if studio_resp.clicked() {
                self.launch_ballistic(Game::Myth2, None);
            }

            if ui.button("View Shipped Defaults...").clicked() {
                self.modal = Some(ModalDialog::ShippedPerMapDefaults);
            }
            if !is_shipped {
                if ui.button("Insert Shipped Defaults").clicked() {
                    if self.per_map_text.trim().is_empty() {
                        self.per_map_text = self.shipped_per_map_reference.clone();
                    } else {
                        self.per_map_text.push_str("\n\n");
                        self.per_map_text.push_str(&self.shipped_per_map_reference);
                    }
                    self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                }

                let dirty = self.per_map_is_dirty();
                let valid = self.per_map_validation.is_ok();
                if ui
                    .add_enabled(dirty && valid, egui::Button::new("Save Per-Map Options"))
                    .clicked()
                {
                    self.save_per_map_edits();
                }
                if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                    self.per_map_text = self.saved_per_map_text.clone();
                    self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                }

                ui.add_space(8.0);
                match &self.per_map_validation {
                    Ok(()) => {
                        let status = if dirty {
                            "Valid TOML (unsaved changes)"
                        } else {
                            "Valid TOML"
                        };
                        ui.label(RichText::new(status).strong().color(palette.status_ok_text));
                    }
                    Err(_) => {
                        ui.label(
                            RichText::new("Invalid TOML — cannot save")
                                .strong()
                                .color(palette.status_error_text),
                        );
                    }
                }
            }
        });

        if let Err(err) = &self.per_map_validation {
            ui.add_space(6.0);
            egui::Frame::group(ui.style())
                .fill(palette.error_banner_bg)
                .stroke(Stroke::new(1.0, palette.error_banner_border))
                .inner_margin(Margin::same(8))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(err.to_string())
                            .monospace()
                            .color(palette.error_banner_text),
                    );
                });
        }

        ui.add_space(8.0);
        let editor_height = (ui.available_height() - 12.0).max(240.0);
        egui::ScrollArea::vertical()
            .id_salt("per_map_editor_scroll")
            .max_height(editor_height)
            .show(ui, |ui| {
                let mut text = self.per_map_text.clone();
                let resp = ui.add_sized(
                    Vec2::new(ui.available_width(), editor_height),
                    egui::TextEdit::multiline(&mut text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .interactive(!is_shipped)
                        .hint_text(
                            "# Optional per-map overrides, e.g.:\n# [fog.map.cr01]\n# opacity = 0.3",
                        ),
                );
                if !is_shipped && resp.changed() {
                    self.per_map_text = text;
                    self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                    self.per_map_add_notice = None;
                }
            });
    }

    pub(super) fn render_advanced_tab(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let preview = self.launch_preview_result();
        Self::section_frame(
            ui,
            "Launch Command Preview",
            Some("Exact command and flags executed when you click Play."),
            |ui| match &preview {
                Ok(cmd) => {
                    let mut readonly = cmd.clone();
                    ui.add_sized(
                        Vec2::new(ui.available_width(), 56.0),
                        egui::TextEdit::multiline(&mut readonly)
                            .font(egui::TextStyle::Monospace)
                            .interactive(false),
                    );
                    ui.add_space(6.0);
                    if ui.button("Copy Command").clicked() {
                        ui.ctx().copy_text(cmd.clone());
                        self.status_notice = Some("Copied launch command to clipboard.".to_owned());
                    }
                }
                Err(err) => {
                    ui.label(
                        RichText::new(format!("Cannot assemble command: {err}"))
                            .color(palette.status_error_text),
                    );
                }
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Extra CLI Arguments",
            Some(
                "Optional power-user or troubleshooting flags stored in launcher.toml and appended on Play.",
            ),
            |ui| {
                let resp = ui.add_sized(
                    Vec2::new(ui.available_width(), 28.0),
                    egui::TextEdit::singleline(&mut self.state.extra_args)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("e.g. --plugin \"Patch 1.8.5 Maps\" --mesh 84fd"),
                );
                if resp.changed() {
                    self.save_launcher_state();
                }
                if let Err(err) = split_extra_args(&self.state.extra_args) {
                    ui.label(RichText::new(err).small().color(palette.status_error_text));
                }
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Metaserver Host Override",
            Some(
                "Optional custom metaserver host[:port] stored in net_profile.toml and shared across presets.",
            ),
            |ui| {
                let mut edited_game: Option<Game> = None;
                let mut cleared_game: Option<Game> = None;
                egui::Grid::new("metaserver_host_override_grid")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .min_col_width(130.0)
                    .show(ui, |ui| {
                        for (game, label, hint, button_label, has_saved, input) in [
                            (
                                Game::Myth2,
                                "Myth II:",
                                "e.g. meta.bagrada.net (blank = active metaserver plugin, or meta.bagrada.net)",
                                "Clear",
                                self.metaserver_host_saved.myth2.is_some(),
                                &mut self.metaserver_host_myth2_input,
                            ),
                            (
                                Game::Tfl,
                                "The Fallen Lords:",
                                "e.g. meta.bagrada.net (default: meta.bagrada.net)",
                                "Reset",
                                self.metaserver_host_saved.tfl.is_some(),
                                &mut self.metaserver_host_tfl_input,
                            ),
                            (
                                Game::Myth3,
                                "Myth III:",
                                "e.g. meta.bagrada.net (default: meta.bagrada.net)",
                                "Reset",
                                self.metaserver_host_saved.m3.is_some(),
                                &mut self.metaserver_host_m3_input,
                            ),
                        ] {
                            ui.label(RichText::new(label).strong().color(palette.heading_text));
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    let input_w = (ui.available_width() - 68.0).max(160.0);
                                    let resp = ui.add_sized(
                                        Vec2::new(input_w, 28.0),
                                        egui::TextEdit::singleline(input)
                                            .font(egui::TextStyle::Monospace)
                                            .hint_text(hint),
                                    );
                                    if resp.changed() {
                                        edited_game = Some(game);
                                    }
                                    let button_enabled = match game {
                                        Game::Myth2 => !input.is_empty(),
                                        Game::Tfl | Game::Myth3 => {
                                            has_saved
                                                || !input
                                                    .trim()
                                                    .eq_ignore_ascii_case(DEFAULT_METASERVER_HOST)
                                        }
                                    };
                                    if ui
                                        .add_enabled(
                                            button_enabled,
                                            egui::Button::new(button_label)
                                                .min_size(Vec2::new(56.0, 28.0)),
                                        )
                                        .clicked()
                                    {
                                        cleared_game = Some(game);
                                    }
                                });
                                if let Err(err) = validate_metaserver_host_override(input) {
                                    ui.label(
                                        RichText::new(err).small().color(palette.status_error_text),
                                    );
                                }
                            });
                            ui.end_row();
                        }
                    });
                if let Some(game) = cleared_game {
                    self.clear_metaserver_host_override(game);
                } else if let Some(game) = edited_game {
                    self.on_metaserver_host_edited(game);
                }
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Invite Deep Links (mandrake://)",
            Some(
                "Register per-user mandrake:// protocol links so desktop invite links open Mandrake directly (requires confirmation before connecting).",
            ),
            |ui| {
                let status_color = match self.uri_registration.state {
                    crate::uri_register::UriRegistrationState::Registered => palette.status_ok_text,
                    crate::uri_register::UriRegistrationState::NotRegistered => {
                        palette.secondary_text
                    }
                    crate::uri_register::UriRegistrationState::ManualSetupRequired => {
                        palette.status_warn_text
                    }
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Status:")
                            .strong()
                            .color(palette.heading_text),
                    );
                    ui.label(
                        RichText::new(&self.uri_registration.summary)
                            .strong()
                            .color(status_color),
                    );
                });
                if !self.uri_registration.detail.is_empty() {
                    ui.label(
                        RichText::new(&self.uri_registration.detail)
                            .monospace()
                            .small()
                            .color(palette.secondary_text),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let can_open_join = self.running_rx.is_none() && !self.is_update_installing();
                    if ui
                        .add_enabled(can_open_join, egui::Button::new("Join Invite..."))
                        .on_hover_text(
                            "Paste a mandrake://, https://.../join/<room>, or host:port multiplayer invite to confirm and join",
                        )
                        .clicked()
                    {
                        self.open_join_invite_modal();
                    }
                    if ui.button("Register mandrake:// Invite Links").clicked() {
                        match crate::uri_register::register_mandrake_uri_scheme(&self.mandrake_bin)
                        {
                            Ok(msg) => {
                                self.error_notice = None;
                                self.status_notice = Some(msg);
                            }
                            Err(err) => {
                                self.error_notice = Some(err);
                            }
                        }
                        self.uri_registration =
                            crate::uri_register::inspect_mandrake_uri_scheme(&self.mandrake_bin);
                    }
                    if ui.button("Recheck Status").clicked() {
                        self.uri_registration =
                            crate::uri_register::inspect_mandrake_uri_scheme(&self.mandrake_bin);
                    }
                });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Launcher Appearance",
            Some(
                "Stored in launcher.toml. Zoom with Ctrl++ / Ctrl+=, Ctrl+-, and Ctrl+0 to reset.",
            ),
            |ui| {
                egui::Grid::new("launcher_appearance_grid")
                    .num_columns(2)
                    .spacing([14.0, 10.0])
                    .min_col_width(130.0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Launcher Theme:")
                                .strong()
                                .color(palette.heading_text),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let mut picked_theme = None;
                            for theme in LauncherTheme::ALL {
                                let selected = self.active_theme == theme;
                                if ui.selectable_label(selected, theme.label()).clicked()
                                    && (!selected || self.state.theme != theme)
                                {
                                    picked_theme = Some(theme);
                                }
                            }
                            if let Some(theme) = picked_theme {
                                let ctx = ui.ctx().clone();
                                self.select_theme(&ctx, theme);
                            }
                        });
                        ui.end_row();

                        ui.label(
                            RichText::new("Launcher Scale:")
                                .strong()
                                .color(palette.heading_text),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let ctx = ui.ctx().clone();
                            if ui
                                .add_enabled(
                                    self.active_scale_pct > LAUNCHER_SCALE_MIN_PCT,
                                    egui::Button::new("-").min_size(Vec2::new(26.0, 24.0)),
                                )
                                .on_hover_text("Decrease launcher UI scale (Ctrl+-)")
                                .clicked()
                            {
                                self.step_scale(&ctx, -(LAUNCHER_SCALE_STEP_PCT as i16));
                            }
                            ui.label(
                                RichText::new(format!("{}%", self.active_scale_pct))
                                    .monospace()
                                    .strong()
                                    .color(palette.heading_text),
                            );
                            if ui
                                .add_enabled(
                                    self.active_scale_pct < LAUNCHER_SCALE_MAX_PCT,
                                    egui::Button::new("+").min_size(Vec2::new(26.0, 24.0)),
                                )
                                .on_hover_text("Increase launcher UI scale (Ctrl++ / Ctrl+=)")
                                .clicked()
                            {
                                self.step_scale(&ctx, LAUNCHER_SCALE_STEP_PCT as i16);
                            }
                            ui.separator();
                            for pct in LAUNCHER_SCALE_PRESETS_PCT {
                                let selected = self.active_scale_pct == pct;
                                if ui.selectable_label(selected, format!("{pct}%")).clicked()
                                    && (!selected || self.state.ui_scale_pct != pct)
                                {
                                    self.select_scale(&ctx, pct);
                                }
                            }
                            if ui
                                .add_enabled(
                                    self.active_scale_pct != LAUNCHER_SCALE_DEFAULT_PCT
                                        || self.state.ui_scale_pct != LAUNCHER_SCALE_DEFAULT_PCT,
                                    egui::Button::new("Reset"),
                                )
                                .on_hover_text("Reset launcher UI scale to 100% (Ctrl+0)")
                                .clicked()
                            {
                                self.select_scale(&ctx, LAUNCHER_SCALE_DEFAULT_PCT);
                            }
                        });
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Updates",
            Some("Check GitHub Releases silently in the background when the launcher opens."),
            |ui| {
                if ui
                    .checkbox(
                        &mut self.state.check_updates_on_startup,
                        "Check for updates on startup",
                    )
                    .changed()
                {
                    self.save_launcher_state();
                }
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Files & Maintenance",
            Some("Inspect or edit TOML files directly in your OS file manager or text editor."),
            |ui| {
                let active_path = self.store.preview_conf_path(&self.state.preset);
                ui.label(
                    RichText::new(format!("Config folder: {}", self.config_dir.display()))
                        .monospace()
                        .small()
                        .color(palette.secondary_text),
                );
                ui.label(
                    RichText::new(format!("Active preset file: {}", active_path.display()))
                        .monospace()
                        .small()
                        .color(palette.secondary_text),
                );
                ui.label(
                    RichText::new(format!("Mandrake binary: {}", self.mandrake_bin.display()))
                        .monospace()
                        .small()
                        .color(palette.secondary_text),
                );
                let ballistic_display = self.ballistic_bin.as_ref().map_or_else(
                    || "(not found alongside launcher or on PATH)".to_owned(),
                    |p| p.display().to_string(),
                );
                ui.label(
                    RichText::new(format!("Ballistic binary: {ballistic_display}"))
                        .monospace()
                        .small()
                        .color(palette.secondary_text),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Open Config Folder").clicked() {
                        if let Err(e) = std::fs::create_dir_all(&self.config_dir) {
                            self.error_notice = Some(format!("Cannot create config folder: {e}"));
                        } else if let Err(e) = open_in_os(&self.config_dir) {
                            self.error_notice = Some(e);
                        }
                    }
                    if ui.button("Open Active Preset TOML").clicked() {
                        match self.store.materialize_for_launch(&self.state.preset) {
                            Ok(path) => {
                                if let Err(e) = open_in_os(&path) {
                                    self.error_notice = Some(e);
                                }
                            }
                            Err(e) => {
                                self.error_notice = Some(e);
                            }
                        }
                    }
                    if ui.button("Refresh Presets").clicked() {
                        self.refresh_ballistic_binary();
                        self.store.refresh();
                        self.folders = GlobalGameFolders::load(&self.config_dir);
                        self.map_catalog.clear();
                        self.plugins_tab.invalidate_caches();
                        self.plugins_tab.reload_registry_settings(&self.config_dir);
                        self.interface_plugins_cache = (None, Vec::new());
                        for g in ALL_GAMES {
                            self.sync_folder_input(g);
                        }
                        self.experimental_m3_maps = read_experimental_m3_maps(&self.config_dir);
                        self.reload_metaserver_host_overrides();
                        self.refresh_m3_in_m2_status();
                        if !self.store.exists(&self.state.preset) {
                            self.select_preset(PresetId::default());
                        } else if !self.shipped_modified {
                            let id = self.state.preset.clone();
                            self.select_preset(id);
                        }
                        self.status_notice = Some("Refreshed presets and folders.".to_owned());
                    }
                });
            },
        );
    }
}
