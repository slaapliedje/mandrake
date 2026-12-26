use super::*;

impl LauncherApp {
    pub(super) fn render_games_tab(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(
                    "Click a game card to choose which game to play. Data folders are stored once globally in mandrake.toml ([game]) and shared across all presets.",
                )
                .color(palette.secondary_text),
            );
            if ui.button("Rescan Folders").clicked() {
                self.refresh_ballistic_binary();
                self.folders.refresh_auto_detect();
                self.interface_plugins_cache = (None, Vec::new());
                self.tfl_sprite_cache.invalidate();
                for g in ALL_GAMES {
                    self.sync_folder_input(g);
                }
                self.refresh_m3_in_m2_status();
                self.status_notice = Some("Rescanned game folders.".to_owned());
            }
        });
        ui.add_space(8.0);

        for game in ALL_GAMES {
            let idx = Self::game_index(game);
            let validation = self.folders.validation(game).clone();
            let auto_detected = self.folders.is_auto_detected(game);
            let is_selected = self.state.game == game;
            let current_default = self.resolved_default_preset(game);
            let custom_names = self.store.custom_names().to_vec();
            let ballistic_check = self.can_launch_ballistic(game).map(Path::to_path_buf);
            let mut apply_now = false;
            let mut browse_now = false;
            let mut clear_now = false;
            let mut chosen_default: Option<PresetId> = None;
            let mut open_ballistic = false;
            let mut start_tfl_cache_build = false;
            let mut cancel_tfl_cache = false;
            let mut switch_to_display = false;
            let mut inner_interacted = false;

            let card = ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(("game_card", idx))
                    .sense(egui::Sense::click()),
                |ui| {
                    let card_resp = ui.response();
                    let hovered = card_resp.hovered();
                    if !is_selected && hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let (fill, stroke) = if is_selected {
                        (
                            palette.card_selected_bg,
                            Stroke::new(1.5, palette.card_selected_border),
                        )
                    } else if hovered {
                        (
                            palette.card_hover_bg,
                            Stroke::new(1.0, palette.card_hover_border),
                        )
                    } else {
                        (palette.card_bg, Stroke::new(1.0, palette.card_border))
                    };

                    egui::Frame::group(ui.style())
                        .fill(fill)
                        .stroke(stroke)
                        .inner_margin(Margin::symmetric(11, 9))
                        .corner_radius(CornerRadius::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.style_mut().interaction.selectable_labels = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(game_label(game)).size(15.0).strong().color(
                                        if is_selected {
                                            palette.title_text
                                        } else {
                                            palette.heading_text
                                        },
                                    ),
                                );
                                if is_selected {
                                    egui::Frame::new()
                                        .fill(palette.selected_badge_bg)
                                        .stroke(Stroke::new(1.0, palette.selected_badge_border))
                                        .inner_margin(Margin::symmetric(7, 2))
                                        .corner_radius(CornerRadius::same(10))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new("Selected")
                                                    .small()
                                                    .strong()
                                                    .color(palette.selected_badge_text),
                                            );
                                        });
                                } else if hovered {
                                    ui.label(
                                        RichText::new("Click to select")
                                            .small()
                                            .color(palette.accent_text),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| match &validation {
                                        FolderValidation::Valid { label } => {
                                            let text = if auto_detected {
                                                format!("OK: {label} (auto-detected)")
                                            } else {
                                                format!("OK: {label}")
                                            };
                                            ui.label(
                                                RichText::new(text)
                                                    .small()
                                                    .strong()
                                                    .color(palette.status_ok_text),
                                            );
                                        }
                                        FolderValidation::Unconfigured => {
                                            ui.label(
                                                RichText::new("Not configured")
                                                    .small()
                                                    .strong()
                                                    .color(palette.status_warn_text),
                                            );
                                        }
                                        FolderValidation::Invalid { hint } => {
                                            ui.label(
                                                RichText::new(format!("Invalid: {hint}"))
                                                    .small()
                                                    .strong()
                                                    .color(palette.status_error_text),
                                            );
                                        }
                                    },
                                );
                            });

                            ui.add_space(5.0);
                            let resp = ui.add_sized(
                                Vec2::new(ui.available_width(), 26.0),
                                egui::TextEdit::singleline(&mut self.folder_inputs[idx])
                                    .hint_text("Path to game folder containing tags/"),
                            );
                            if resp.clicked() || resp.has_focus() {
                                inner_interacted = true;
                            }
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                apply_now = true;
                            }
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                let browse_btn = ui.add_enabled(
                                    self.picker_rx.is_none(),
                                    egui::Button::new("Browse..."),
                                );
                                if browse_btn.clicked() {
                                    browse_now = true;
                                    inner_interacted = true;
                                }
                                let apply_btn = ui.button("Apply Path");
                                if apply_btn.clicked() {
                                    apply_now = true;
                                    inner_interacted = true;
                                }
                                let clear_btn = ui.button("Clear / Auto-Detect");
                                if clear_btn.clicked() {
                                    clear_now = true;
                                    inner_interacted = true;
                                }

                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("Default Preset:")
                                        .small()
                                        .color(palette.secondary_text),
                                );
                                let combo =
                                    egui::ComboBox::from_id_salt(("game_default_preset", idx))
                                        .width(145.0)
                                        .selected_text(current_default.display_name())
                                        .show_ui(ui, |ui| {
                                            ui.label(
                                                RichText::new("Shipped Presets")
                                                    .small()
                                                    .color(palette.muted_text),
                                            );
                                            for shipped in ShippedPreset::ALL {
                                                let id = PresetId::Shipped(shipped);
                                                if ui
                                                    .selectable_label(
                                                        current_default == id,
                                                        shipped.label(),
                                                    )
                                                    .clicked()
                                                {
                                                    chosen_default = Some(id);
                                                }
                                            }
                                            if !custom_names.is_empty() {
                                                ui.separator();
                                                ui.label(
                                                    RichText::new("Custom Presets")
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                                for name in &custom_names {
                                                    let id = PresetId::Custom(name.clone());
                                                    if ui
                                                        .selectable_label(
                                                            current_default == id,
                                                            name,
                                                        )
                                                        .clicked()
                                                    {
                                                        chosen_default = Some(id);
                                                    }
                                                }
                                            }
                                        });
                                if combo.response.clicked()
                                    || combo.response.hovered()
                                    || combo.inner.is_some()
                                {
                                    inner_interacted = true;
                                }

                                if let Some((btn_label, hover_tip)) = match game {
                                    Game::Myth2 => Some((
                                        "Open Ballistic Studio",
                                        "Open Mandrake Ballistic in Myth II Studio mode (map browser, tag editors, and 3D WYSIWYG preset studio)",
                                    )),
                                    Game::Myth3 => Some((
                                        "Open Ballistic Editor",
                                        "Open Mandrake Ballistic in Myth III Editor mode (3D terrain, markers, map actions, and .tag plugins)",
                                    )),
                                    Game::Tfl => None,
                                } {
                                    ui.add_space(4.0);
                                    let resp = ui
                                        .add_enabled(
                                            ballistic_check.is_ok(),
                                            egui::Button::new(btn_label),
                                        )
                                        .on_hover_text(hover_tip);
                                    if let Err(reason) = &ballistic_check {
                                        resp.clone().on_disabled_hover_text(reason);
                                    }
                                    if resp.clicked() {
                                        open_ballistic = true;
                                        inner_interacted = true;
                                    } else if resp.hovered() {
                                        inner_interacted = true;
                                    }
                                }
                            });

                            if game == Game::Tfl
                                && validation.is_valid()
                                && self.prefs.tfl_sprite_interpolation
                            {
                                if self.tfl_sprite_cache.is_building() {
                                    let progress = self.tfl_sprite_cache.active_progress();
                                    let fraction = progress.map_or(0.0, |p| p.fraction);
                                    let label = match progress {
                                        Some(p) if p.phase == "building" && p.total > 0 => {
                                            format!(
                                                "Building TFL sprite cache ({}/{})...",
                                                p.done, p.total
                                            )
                                        }
                                        Some(p) if !p.message.is_empty() => p.message.clone(),
                                        _ => "Building TFL sprite cache...".to_owned(),
                                    };
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.add(
                                            egui::ProgressBar::new(fraction)
                                                .desired_width(130.0)
                                                .show_percentage(),
                                        );
                                        ui.label(
                                            RichText::new(label)
                                                .small()
                                                .color(palette.secondary_text),
                                        );
                                        if ui.small_button("View").clicked() {
                                            switch_to_display = true;
                                            inner_interacted = true;
                                        }
                                        if ui.small_button("Cancel").clicked() {
                                            cancel_tfl_cache = true;
                                            inner_interacted = true;
                                        }
                                    });
                                } else if let Some(status) = self.tfl_sprite_cache.status()
                                    && status.total > 0
                                    && status.missing > 0
                                {
                                    let build_label = if status.cached > 0 {
                                        "Resume Build"
                                    } else {
                                        "Build Cache"
                                    };
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Sprite cache: {}/{} built",
                                                status.cached, status.total
                                            ))
                                            .small()
                                            .color(palette.status_warn_text),
                                        );
                                        let can_start = self.running_rx.is_none()
                                            && !self.tfl_sprite_cache.is_busy();
                                        let build_clicked = ui
                                            .add_enabled_ui(can_start, |ui| {
                                                ui.small_button(build_label).clicked()
                                            })
                                            .inner;
                                        if build_clicked {
                                            start_tfl_cache_build = true;
                                            inner_interacted = true;
                                        }
                                        if ui.small_button("Display Settings").clicked() {
                                            switch_to_display = true;
                                            inner_interacted = true;
                                        }
                                    });
                                }
                            }
                        });
                },
            );

            if let Some(new_default) = chosen_default {
                if new_default != current_default {
                    self.set_game_default_preset(game, new_default);
                }
            } else if card.response.clicked() && !inner_interacted && !is_selected {
                self.select_game(game);
            }
            if apply_now {
                let raw = self.folder_inputs[idx].clone();
                self.apply_folder_path(game, &raw);
            }
            if browse_now {
                let ctx = ui.ctx().clone();
                self.trigger_folder_browse(&ctx, game);
            }
            if clear_now {
                if let Err(e) = self.folders.clear_dir(&self.config_dir, game) {
                    self.error_notice = Some(format!("Failed to clear folder: {e}"));
                } else {
                    self.sync_folder_input(game);
                    if game == Game::Tfl {
                        self.tfl_sprite_cache.invalidate();
                    }
                    self.refresh_m3_in_m2_status();
                    self.status_notice = Some(format!(
                        "Reset {} folder to auto-detection",
                        game_short_label(game)
                    ));
                }
            }
            if start_tfl_cache_build {
                let ctx = ui.ctx().clone();
                self.start_tfl_cache_build(&ctx);
            }
            if cancel_tfl_cache {
                let ctx = ui.ctx().clone();
                self.cancel_tfl_cache_job(&ctx);
            }
            if switch_to_display {
                self.active_tab = LauncherTab::Display;
            }
            if open_ballistic {
                self.launch_ballistic(game, None);
            }
            ui.add_space(6.0);
        }

        ui.add_space(4.0);
        let mut toggle_experimental = self.experimental_m3_maps;
        let mut import_m3_clicked = false;
        let mut configure_m3_clicked = false;
        let mut rescan_m3_clicked = false;
        let importing = self.m3_import_rx.is_some();
        let picking_import = self.m3_import_picker_rx.is_some();
        let (status_sev, status_text) = self.m3_in_m2_status.summary_line();
        let has_base = self.m3_in_m2_status.has_base();
        let picker_busy = self.picker_rx.is_some();

        Self::section_frame(
            ui,
            "Experimental",
            Some("Opt-in experimental features stored globally in mandrake.toml ([experimental])."),
            |ui| {
                ui.checkbox(
                    &mut toggle_experimental,
                    "Myth III multiplayer maps in Myth II (Experimental)",
                );
                ui.add_space(4.0);
                let status_color = match status_sev {
                    M3InM2StatusSeverity::Ready => palette.status_ok_text,
                    M3InM2StatusSeverity::Partial => palette.status_warn_text,
                    M3InM2StatusSeverity::Missing => palette.status_warn_text,
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Myth III assets:")
                            .small()
                            .color(palette.secondary_text),
                    );
                    ui.label(
                        RichText::new(&status_text)
                            .small()
                            .strong()
                            .color(status_color),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let import_btn = ui
                        .add_enabled(
                            !importing && !picking_import,
                            egui::Button::new("Import Myth III MP Assets..."),
                        )
                        .on_disabled_hover_text("Import already in progress.");
                    if import_btn.clicked() {
                        import_m3_clicked = true;
                    }
                    if !has_base
                        && ui
                            .add_enabled(
                                !picker_busy,
                                egui::Button::new("Configure Myth III Folder..."),
                            )
                            .clicked()
                    {
                        configure_m3_clicked = true;
                    }
                    if ui
                        .add_enabled(!importing, egui::Button::new("Rescan M3 Assets"))
                        .clicked()
                    {
                        rescan_m3_clicked = true;
                    }
                    if importing {
                        ui.spinner();
                        ui.label(
                            RichText::new(
                                "Importing Myth III MP assets into m3_maps/myth3_mp_base.tag...",
                            )
                            .small()
                            .color(palette.secondary_text),
                        );
                    }
                });
            },
        );

        if toggle_experimental != self.experimental_m3_maps {
            self.set_experimental_m3_maps(toggle_experimental);
        }
        if import_m3_clicked {
            let ctx = ui.ctx().clone();
            self.trigger_m3_mp_asset_import(&ctx);
        }
        if configure_m3_clicked {
            let ctx = ui.ctx().clone();
            self.trigger_folder_browse(&ctx, Game::Myth3);
        }
        if rescan_m3_clicked {
            self.refresh_m3_in_m2_status();
            self.status_notice = Some("Rescanned Myth III assets for Myth II.".to_owned());
        }
    }

    pub(super) fn render_display_tab(&mut self, ui: &mut egui::Ui) {
        enum TflCacheUiAction {
            Build,
            Rebuild,
            Clear,
            Cancel,
            Refresh,
            OpenFolder(PathBuf),
        }

        let mut changed = false;
        let mut tfl_cache_action: Option<TflCacheUiAction> = None;

        Self::section_frame(
            ui,
            "Shared Display Settings",
            Some("Applies across Myth II: Soulblighter, The Fallen Lords, and Myth III."),
            |ui| {
                egui::Grid::new("display_shared_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Fullscreen");
                        if ui
                            .checkbox(&mut self.prefs.fullscreen, "Borderless fullscreen window")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("UI Scale");
                        changed |= enum_combo(
                            ui,
                            "ui_scale",
                            &mut self.prefs.ui_scale,
                            &[
                                UiScalePref::Native,
                                UiScalePref::Pct100,
                                UiScalePref::Pct125,
                                UiScalePref::Pct150,
                                UiScalePref::Pct175,
                                UiScalePref::Pct200,
                                UiScalePref::Pct250,
                                UiScalePref::Pct300,
                                UiScalePref::Pct400,
                                UiScalePref::Fit768p,
                            ],
                            UiScalePref::label,
                        );
                        ui.end_row();

                        let scale_tip = "Renders the 3D scene at this percentage of native resolution while HUD and menus stay crisp at native resolution. Below 100% downscales for higher performance; above 100% supersamples (SSAA) for sharper 3D.";
                        ui.label("3D Resolution Scale").on_hover_text(scale_tip);
                        ui.vertical(|ui| {
                            let slider = egui::Slider::new(
                                &mut self.prefs.resolution_scale_pct,
                                RESOLUTION_SCALE_MIN..=RESOLUTION_SCALE_MAX,
                            )
                            .suffix("%");
                            if ui.add(slider).on_hover_text(scale_tip).changed() {
                                changed = true;
                            }
                            ui.horizontal_wrapped(|ui| {
                                for (pct, label) in [
                                    (50u16, "50%"),
                                    (75, "75%"),
                                    (100, "100% Native"),
                                    (150, "150%"),
                                    (200, "200%"),
                                ] {
                                    let active = self.prefs.resolution_scale_pct == pct;
                                    if ui
                                        .selectable_label(active, label)
                                        .on_hover_text(scale_tip)
                                        .clicked()
                                        && !active
                                    {
                                        self.prefs.resolution_scale_pct = pct;
                                        changed = true;
                                    }
                                }
                            });
                        });
                        ui.end_row();

                        ui.label("UI Filter");
                        changed |= enum_combo(
                            ui,
                            "ui_filter",
                            &mut self.prefs.ui_filter,
                            &[
                                UiFilterPref::Lanczos2,
                                UiFilterPref::Sharp,
                                UiFilterPref::Linear,
                                UiFilterPref::Nearest,
                            ],
                            UiFilterPref::label,
                        );
                        ui.end_row();

                        ui.label("Sprite Filter");
                        changed |= enum_combo(
                            ui,
                            "sprite_filter",
                            &mut self.prefs.sprite_filter,
                            &[
                                SpriteFilterPref::Sharp,
                                SpriteFilterPref::Linear,
                                SpriteFilterPref::Lanczos2,
                                SpriteFilterPref::Nearest,
                            ],
                            SpriteFilterPref::label,
                        );
                        ui.end_row();

                        ui.label("Landscape Sampling");
                        changed |= enum_combo(
                            ui,
                            "sampling",
                            &mut self.prefs.sampling,
                            &[
                                SamplingPref::Software,
                                SamplingPref::Linear,
                                SamplingPref::Bicubic,
                                SamplingPref::Sharp,
                            ],
                            SamplingPref::label,
                        );
                        ui.end_row();

                        let lighting_tip = "Toggle per-map real-time lighting, dynamic point-light shadows, and contact-hardening PCSS directional sun shadows across Myth II, TFL, and Myth III.";
                        ui.label("Real-Time Lighting").on_hover_text(lighting_tip);
                        if ui
                            .checkbox(
                                &mut self.prefs.lighting,
                                "Enable real-time lighting and dynamic light shadows",
                            )
                            .on_hover_text(lighting_tip)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        let night_tip = "Adjust night-map ambient visibility for non-OLED monitors while keeping real-time lights and shadows active (in-game hotkeys: [ and ]).";
                        ui.label("Night Brightness").on_hover_text(night_tip);
                        ui.add_enabled_ui(self.prefs.lighting, |ui| {
                            ui.horizontal(|ui| {
                                let pct = clamp_night_brightness(self.prefs.night_brightness);
                                if ui
                                    .add_enabled(
                                        pct > NIGHT_BRIGHTNESS_MIN,
                                        egui::Button::new("- Darken"),
                                    )
                                    .on_hover_text(night_tip)
                                    .clicked()
                                {
                                    self.prefs.night_brightness =
                                        step_night_brightness(pct, -NIGHT_BRIGHTNESS_STEP);
                                    changed = true;
                                }
                                ui.add_sized(
                                    [92.0, 20.0],
                                    egui::Label::new(format_night_brightness_label(pct)),
                                )
                                .on_hover_text(night_tip);
                                if ui
                                    .add_enabled(
                                        pct < NIGHT_BRIGHTNESS_MAX,
                                        egui::Button::new("Brighten +"),
                                    )
                                    .on_hover_text(night_tip)
                                    .clicked()
                                {
                                    self.prefs.night_brightness =
                                        step_night_brightness(pct, NIGHT_BRIGHTNESS_STEP);
                                    changed = true;
                                }
                                if ui
                                    .add_enabled(
                                        pct != NIGHT_BRIGHTNESS_DEFAULT,
                                        egui::Button::new("Reset"),
                                    )
                                    .on_hover_text("Reset night brightness to 0% (Default)")
                                    .clicked()
                                {
                                    self.prefs.night_brightness = NIGHT_BRIGHTNESS_DEFAULT;
                                    changed = true;
                                }
                            });
                        });
                        ui.end_row();

                        ui.label("Height Fog");
                        changed |= enum_combo(
                            ui,
                            "fog",
                            &mut self.prefs.fog,
                            &[FogPref::On, FogPref::Engine, FogPref::Off],
                            FogPref::label,
                        );
                        ui.end_row();

                        let ao_tip = "Half-resolution screen-space ground-truth ambient occlusion (GTAO) on terrain and opaque 3D models (--ao: off, low, or high).";
                        ui.label("Ambient Occlusion (GTAO)").on_hover_text(ao_tip);
                        if self.prefs.sampling == SamplingPref::Linear {
                            let mut disabled_ao = AoPref::Off;
                            ui.add_enabled_ui(false, |ui| {
                                let _ = enum_combo(
                                    ui,
                                    "ambient_occlusion",
                                    &mut disabled_ao,
                                    &[AoPref::Off, AoPref::Low, AoPref::High],
                                    AoPref::label,
                                );
                            })
                            .response
                            .on_disabled_hover_text(
                                "GTAO is disabled when Landscape Sampling is set to Linear (Original OpenGL mode).",
                            );
                        } else {
                            changed |= enum_combo_with_tooltip(
                                ui,
                                "ambient_occlusion",
                                200.0,
                                &mut self.prefs.ao,
                                &[AoPref::Off, AoPref::Low, AoPref::High],
                                AoPref::label,
                                ao_tip,
                            );
                        }
                        ui.end_row();

                        let water_tip = "See-through water tier (--water: off, low, or enhanced). Low provides lightweight see-through water and reflections without offscreen FFT/SSR/ripple passes for integrated GPUs and older PCs; Enhanced enables full 3D waves, wakes, SSR, caustics, and foam (on configured maps or all maps).";
                        ui.label("Enhanced Water").on_hover_text(water_tip);
                        changed |= enum_combo_with_tooltip(
                            ui,
                            "enhanced_water",
                            200.0,
                            &mut self.prefs.enhanced_water,
                            &[
                                EnhancedWaterPref::Off,
                                EnhancedWaterPref::LowDemoMaps,
                                EnhancedWaterPref::LowAllMaps,
                                EnhancedWaterPref::DemoMaps,
                                EnhancedWaterPref::AllMaps,
                            ],
                            enhanced_water_label,
                            water_tip,
                        );
                        ui.end_row();

                        let fire_tip = "Sprite-first HDR fire and explosion shader enhancement (--fire: enhanced or off).";
                        ui.label("Enhanced Fire").on_hover_text(fire_tip);
                        changed |= enum_combo_with_tooltip(
                            ui,
                            "enhanced_fire",
                            200.0,
                            &mut self.prefs.fire,
                            &[FirePref::Off, FirePref::Enhanced],
                            FirePref::label,
                            fire_tip,
                        );
                        ui.end_row();

                        let detail_tip = "Blend high-frequency plugin detail textures across Myth II, The Fallen Lords terrain, and submerged water beds (--detail-textures).";
                        ui.label("Detail Textures").on_hover_text(detail_tip);
                        if ui
                            .checkbox(
                                &mut self.prefs.detail_textures,
                                "Enable plugin detail textures",
                            )
                            .on_hover_text(detail_tip)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        let hd_tip = "Substitute high-resolution plugin sprite collections and 3D model textures (d256 tags) when installed (--hd-sprites).";
                        ui.label("HD Sprites").on_hover_text(hd_tip);
                        if ui
                            .checkbox(
                                &mut self.prefs.hd_sprites,
                                "Enable plugin high-res sprites and 3D model textures (d256)",
                            )
                            .on_hover_text(hd_tip)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        let async_tip = "Decode detail textures, HD sprites, and Myth III textures in background worker threads with budgeted per-frame GPU uploads (--async-streaming: on or off).";
                        ui.label("Async Asset Streaming").on_hover_text(async_tip);
                        if ui
                            .checkbox(
                                &mut self.prefs.async_streaming,
                                "Stream detail textures, HD sprites, and Myth III textures asynchronously",
                            )
                            .on_hover_text(async_tip)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        let budget_tip = "Per-frame GPU upload budget in MiB for async asset streaming (--stream-budget-mb: 0.5..=64.0, default 4.0).";
                        ui.label("Streaming Upload Budget").on_hover_text(budget_tip);
                        ui.add_enabled_ui(self.prefs.async_streaming, |ui| {
                            ui.vertical(|ui| {
                                let clamped_tenths = self
                                    .prefs
                                    .stream_budget_mb_tenths
                                    .clamp(STREAM_BUDGET_TENTHS_MIN, STREAM_BUDGET_TENTHS_MAX);
                                let mut budget_mb = f32::from(clamped_tenths) / 10.0;
                                let slider = egui::Slider::new(
                                    &mut budget_mb,
                                    (f32::from(STREAM_BUDGET_TENTHS_MIN) / 10.0)
                                        ..=(f32::from(STREAM_BUDGET_TENTHS_MAX) / 10.0),
                                )
                                .step_by(0.5)
                                .fixed_decimals(1)
                                .suffix(" MiB");
                                if ui.add(slider).on_hover_text(budget_tip).changed() {
                                    let next_tenths = ((budget_mb * 10.0).round() as u16)
                                        .clamp(STREAM_BUDGET_TENTHS_MIN, STREAM_BUDGET_TENTHS_MAX);
                                    if next_tenths != self.prefs.stream_budget_mb_tenths {
                                        self.prefs.stream_budget_mb_tenths = next_tenths;
                                        changed = true;
                                    }
                                }
                                ui.horizontal_wrapped(|ui| {
                                    for (tenths, label) in [
                                        (20u16, "2 MB"),
                                        (STREAM_BUDGET_TENTHS_DEFAULT, "4 MB Default"),
                                        (80, "8 MB"),
                                        (160, "16 MB"),
                                    ] {
                                        let active = self.prefs.stream_budget_mb_tenths == tenths;
                                        if ui
                                            .selectable_label(active, label)
                                            .on_hover_text(budget_tip)
                                            .clicked()
                                            && !active
                                        {
                                            self.prefs.stream_budget_mb_tenths = tenths;
                                            changed = true;
                                        }
                                    }
                                });
                            });
                        })
                        .response
                        .on_disabled_hover_text(
                            "Enable Async Asset Streaming to adjust the per-frame GPU upload budget.",
                        );
                        ui.end_row();

                        ui.label("VSync");
                        if ui
                            .checkbox(&mut self.prefs.vsync, "Wait for display vertical refresh")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("FPS Cap");
                        changed |= enum_combo(
                            ui,
                            "fps_cap",
                            &mut self.prefs.fps_cap,
                            &[
                                FpsCapPref::Auto,
                                FpsCapPref::Fps60,
                                FpsCapPref::Fps120,
                                FpsCapPref::Fps144,
                                FpsCapPref::Fps240,
                                FpsCapPref::Off,
                            ],
                            FpsCapPref::label,
                        );
                        ui.end_row();

                        ui.label("10-bit Surface");
                        if ui
                            .checkbox(
                                &mut self.prefs.ten_bit,
                                "Use 10-bit color output when available",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("HDR Output");
                        changed |= enum_combo(
                            ui,
                            "hdr",
                            &mut self.prefs.hdr,
                            &[HdrPref::Auto, HdrPref::On, HdrPref::Off],
                            HdrPref::label,
                        );
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "The Fallen Lords — Display",
            Some("Game-specific options used when launching Myth: The Fallen Lords."),
            |ui| {
                egui::Grid::new("display_tfl_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Detail Shadows");
                        if ui
                            .checkbox(
                                &mut self.prefs.detail_shadows,
                                "Use Myth II detail shadows under units",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("Movement Smoothing");
                        if ui
                            .checkbox(
                                &mut self.prefs.tfl_smoothing,
                                "Interpolate camera and objects between 30 Hz ticks",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("Sprite Interpolation");
                        if ui
                            .checkbox(
                                &mut self.prefs.tfl_sprite_interpolation,
                                "Draw cached in-between unit animation frames",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("Sprite Cache");
                        ui.vertical(|ui| {
                            let palette = LauncherPalette::for_ui(ui);
                            let tfl_valid = self.folders.validation(Game::Tfl).is_valid();
                            let game_running = self.running_rx.is_some();

                            if let Some(job_kind) = self.tfl_sprite_cache.active_job_kind() {
                                match job_kind {
                                    TflCacheJobKind::Clear => {
                                        ui.label(
                                            RichText::new("Clearing TFL sprite cache...")
                                                .small()
                                                .color(palette.muted_text),
                                        );
                                    }
                                    TflCacheJobKind::Build | TflCacheJobKind::Rebuild => {
                                        let progress = self.tfl_sprite_cache.active_progress();
                                        let fraction = progress.map_or(0.0, |p| p.fraction);
                                        let message = progress
                                            .map(|p| p.message.as_str())
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("Starting TFL sprite cache build...");

                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::ProgressBar::new(fraction)
                                                    .desired_width(320.0)
                                                    .show_percentage(),
                                            );
                                            if ui.button("Cancel").clicked() {
                                                tfl_cache_action = Some(TflCacheUiAction::Cancel);
                                            }
                                        });
                                        ui.label(
                                            RichText::new(message).small().color(palette.body_text),
                                        );
                                        if let Some(p) = progress {
                                            let gpu_note = match (&p.adapter, p.integrated_or_cpu) {
                                                (Some(adapter), true) => Some(format!(
                                                    "GPU: {adapter} (paced for desktop responsiveness)"
                                                )),
                                                (Some(adapter), false) => {
                                                    Some(format!("GPU: {adapter}"))
                                                }
                                                (None, true) => Some(
                                                    "Paced for integrated GPU / CPU desktop responsiveness"
                                                        .to_owned(),
                                                ),
                                                (None, false) => None,
                                            };
                                            if let Some(note) = gpu_note {
                                                ui.label(
                                                    RichText::new(note)
                                                        .small()
                                                        .color(palette.muted_text),
                                                );
                                            }
                                        }
                                    }
                                }
                            } else if !tfl_valid {
                                ui.label(
                                    RichText::new(
                                        "Configure the TFL folder in Games & Folders to manage the sprite cache.",
                                    )
                                    .small()
                                    .color(palette.muted_text),
                                );
                            } else {
                                match self.tfl_sprite_cache.state() {
                                    TflCacheState::Unconfigured | TflCacheState::Checking => {
                                        ui.label(
                                            RichText::new("Checking TFL sprite cache...")
                                                .small()
                                                .color(palette.muted_text),
                                        );
                                    }
                                    TflCacheState::Ready(status) => {
                                        let summary = format_status_summary(status);
                                        let summary_color = if status.total == 0 {
                                            palette.muted_text
                                        } else if status.is_complete() {
                                            palette.status_ok_text
                                        } else {
                                            palette.status_warn_text
                                        };
                                        ui.label(
                                            RichText::new(summary).strong().color(summary_color),
                                        );

                                        ui.horizontal_wrapped(|ui| {
                                            let can_run = !game_running && status.total > 0;
                                            if status.is_complete() {
                                                let resp = ui.add_enabled(
                                                    can_run,
                                                    egui::Button::new("Rebuild Cache"),
                                                );
                                                if game_running {
                                                    resp.clone().on_disabled_hover_text(
                                                        "Close the running game before managing the sprite cache.",
                                                    );
                                                }
                                                if resp.clicked() {
                                                    tfl_cache_action =
                                                        Some(TflCacheUiAction::Rebuild);
                                                }
                                            } else {
                                                let primary_label = if status.is_partial() {
                                                    "Resume Build"
                                                } else {
                                                    "Build Cache"
                                                };
                                                let btn = if can_run {
                                                    egui::Button::new(
                                                        RichText::new(primary_label)
                                                            .strong()
                                                            .color(palette.selected_badge_text),
                                                    )
                                                    .fill(palette.selected_badge_bg)
                                                } else {
                                                    egui::Button::new(primary_label)
                                                };
                                                let resp = ui.add_enabled(can_run, btn);
                                                if game_running {
                                                    resp.clone().on_disabled_hover_text(
                                                        "Close the running game before managing the sprite cache.",
                                                    );
                                                }
                                                if resp.clicked() {
                                                    tfl_cache_action =
                                                        Some(TflCacheUiAction::Build);
                                                }
                                            }

                                            let can_clear =
                                                !game_running && status.has_cached_files();
                                            let clear_resp = ui
                                                .add_enabled(
                                                    can_clear,
                                                    egui::Button::new("Clear Cache"),
                                                )
                                                .on_hover_text(
                                                    "Delete cached .m2si sprite files (preserves downloaded RIFE weights)",
                                                );
                                            if clear_resp.clicked() {
                                                tfl_cache_action = Some(TflCacheUiAction::Clear);
                                            }

                                            let has_cache_dir =
                                                !status.cache_dir.as_os_str().is_empty();
                                            if ui
                                                .add_enabled(
                                                    has_cache_dir,
                                                    egui::Button::new("Open Cache Folder"),
                                                )
                                                .clicked()
                                            {
                                                tfl_cache_action =
                                                    Some(TflCacheUiAction::OpenFolder(
                                                        status.cache_dir.clone(),
                                                    ));
                                            }

                                            if ui
                                                .add_enabled(
                                                    !self.tfl_sprite_cache.is_checking(),
                                                    egui::Button::new("Refresh"),
                                                )
                                                .clicked()
                                            {
                                                tfl_cache_action =
                                                    Some(TflCacheUiAction::Refresh);
                                            }
                                        });
                                    }
                                    TflCacheState::Error(err) => {
                                        ui.label(
                                            RichText::new(err)
                                                .small()
                                                .color(palette.status_error_text),
                                        );
                                        ui.horizontal_wrapped(|ui| {
                                            if ui.button("Retry").clicked() {
                                                tfl_cache_action =
                                                    Some(TflCacheUiAction::Refresh);
                                            }
                                        });
                                    }
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Hover Frames");
                        if ui
                            .checkbox(
                                &mut self.prefs.tfl_hover_frames,
                                "Highlight the unit under the cursor (Myth II style)",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "Myth III — Display",
            Some("Game-specific options used when launching Myth III: The Wolf Age."),
            |ui| {
                egui::Grid::new("display_m3_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        let ragdoll_tip = "Client-side 6-DOF articulated ragdoll deaths, detached tumbling weapons and shields, and blast physics on corpses. Off by default and in Original; does not affect simulation, replays, or multiplayer.";
                        ui.label("Ragdoll Death Physics").on_hover_text(ragdoll_tip);
                        ui.vertical(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.prefs.m3_ragdolls,
                                    "6-DOF ragdoll deaths, detached gear, and blast physics",
                                )
                                .on_hover_text(ragdoll_tip)
                                .changed()
                            {
                                changed = true;
                            }
                            let palette = LauncherPalette::for_ui(ui);
                            ui.label(
                                RichText::new(
                                    "Client-side only; off by default and in Original.",
                                )
                                .small()
                                .color(palette.muted_text),
                            );
                        });
                        ui.end_row();
                    });
            },
        );

        if let Some(action) = tfl_cache_action {
            let ctx = ui.ctx().clone();
            match action {
                TflCacheUiAction::Build => self.start_tfl_cache_build(&ctx),
                TflCacheUiAction::Rebuild => self.start_tfl_cache_rebuild(&ctx),
                TflCacheUiAction::Clear => self.start_tfl_cache_clear(&ctx),
                TflCacheUiAction::Cancel => self.cancel_tfl_cache_job(&ctx),
                TflCacheUiAction::Refresh => self.refresh_tfl_cache_status(&ctx),
                TflCacheUiAction::OpenFolder(dir) => self.open_tfl_cache_folder(&dir),
            }
        }

        if changed {
            self.on_preferences_edited();
        }
    }

    pub(super) fn render_audio_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;

        Self::section_frame(
            ui,
            "Shared Audio Settings",
            Some("Master output volume, 3D panning, and EAX reverb stored in [sound]."),
            |ui| {
                egui::Grid::new("audio_shared_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Master Volume");
                        ui.horizontal_wrapped(|ui| {
                            let slider =
                                egui::Slider::new(&mut self.prefs.master_volume_pct, 0..=150)
                                    .suffix("%");
                            if ui.add(slider).changed() {
                                changed = true;
                            }
                            if ui.button("Reset").clicked() && self.prefs.master_volume_pct != 100 {
                                self.prefs.master_volume_pct = 100;
                                changed = true;
                            }
                        });
                        ui.end_row();

                        ui.label("3D Sound");
                        if ui
                            .checkbox(
                                &mut self.prefs.sound_3d,
                                "Enable 3D spatial panning and Doppler (Myth II, TFL, Myth III)",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        let hrtf_tip = "Measured MIT KEMAR HRIR binaural headphone spatialization with inter-aural time delay, head shadowing, and elevation/front-back pinna cues. Requires 3D Sound.";
                        ui.label("HRTF Binaural").on_hover_text(hrtf_tip);
                        ui.add_enabled_ui(self.prefs.sound_3d, |ui| {
                            if ui
                                .checkbox(
                                    &mut self.prefs.hrtf,
                                    "Enable HRTF binaural 3D audio for headphones (Myth II, TFL, Myth III)",
                                )
                                .on_hover_text(hrtf_tip)
                                .changed()
                            {
                                changed = true;
                            }
                        });
                        ui.end_row();

                        ui.label("Reverb");
                        ui.add_enabled_ui(self.prefs.sound_3d, |ui| {
                            changed |= enum_combo_with_tooltip(
                                ui,
                                "sound_reverb",
                                220.0,
                                &mut self.prefs.reverb,
                                &[ReverbPref::Auto, ReverbPref::On, ReverbPref::Off],
                                ReverbPref::label,
                                "Auto enables EAX reverb only for indoor/enclosed presets (1..=14, 21), keeping open/outdoor maps dry. On enables full engine EAX reverb (including outdoor presets 15..=20). Off disables reverb while keeping 3D panning. Requires 3D Sound.",
                            );
                        });
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "The Fallen Lords — Audio",
            Some("Controls whether TFL mixes using Myth II 1.8.5 or TFL 1.5 sound rules."),
            |ui| {
                egui::Grid::new("audio_tfl_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Sound Rules");
                        changed |= enum_combo(
                            ui,
                            "tfl_sound_rules",
                            &mut self.prefs.tfl_sound_rules,
                            &[TflSoundRulesPref::Myth2, TflSoundRulesPref::Tfl],
                            TflSoundRulesPref::label,
                        );
                        ui.end_row();
                    });
            },
        );

        if changed {
            self.on_preferences_edited();
        }
    }

    pub(super) fn render_interface_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;

        Self::section_frame(
            ui,
            "Shared Interface Settings",
            Some("Windowed HUD and cutscene scaling options in [interface]."),
            |ui| {
                egui::Grid::new("iface_shared_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Status Bar");
                        if ui
                            .checkbox(
                                &mut self.prefs.status_bar_visible,
                                "Show top status bar in game",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("Control Bar");
                        if ui
                            .checkbox(
                                &mut self.prefs.control_bar,
                                "Show bottom control bar in game",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();

                        ui.label("Cutscene Filter");
                        changed |= enum_combo(
                            ui,
                            "cutscene_filter",
                            &mut self.prefs.cutscene_filter,
                            &[
                                CutsceneFilterPref::Fsr1,
                                CutsceneFilterPref::Sharp,
                                CutsceneFilterPref::Lanczos2,
                                CutsceneFilterPref::Linear,
                                CutsceneFilterPref::Nearest,
                            ],
                            CutsceneFilterPref::label,
                        );
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        let menu_art_choices = {
            let installed = self.installed_interface_plugins();
            menu_art_options(&installed, &self.prefs.menu_art)
        };
        Self::section_frame(
            ui,
            "Myth II: Soulblighter — Interface",
            Some("Menu artwork and HD cutscene playback options for Myth II."),
            |ui| {
                egui::Grid::new("iface_m2_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Menu Art");
                        egui::ComboBox::from_id_salt("menu_art")
                            .width(240.0)
                            .selected_text(self.prefs.menu_art.label())
                            .show_ui(ui, |ui| {
                                for option in &menu_art_choices {
                                    if ui
                                        .selectable_value(
                                            &mut self.prefs.menu_art,
                                            option.clone(),
                                            option.label(),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label("HD Cutscenes");
                        if ui
                            .checkbox(
                                &mut self.prefs.cutscene_hd,
                                "Play upscaled HD cutscenes when installed",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.end_row();
                    });
            },
        );

        ui.add_space(12.0);
        Self::section_frame(
            ui,
            "The Fallen Lords — Interface",
            Some("Status bar layout and unit selection rules for Myth: The Fallen Lords."),
            |ui| {
                egui::Grid::new("iface_tfl_grid")
                    .num_columns(2)
                    .spacing([20.0, 8.0])
                    .min_col_width(165.0)
                    .show(ui, |ui| {
                        ui.label("Status Bar");
                        changed |= enum_combo(
                            ui,
                            "tfl_status_bar",
                            &mut self.prefs.tfl_status_bar,
                            &[TflStatusBarPref::Original, TflStatusBarPref::FitWidth],
                            TflStatusBarPref::label,
                        );
                        ui.end_row();

                        ui.label("Selection Rules");
                        changed |= enum_combo(
                            ui,
                            "tfl_selection",
                            &mut self.prefs.tfl_selection,
                            &[TflSelectionPref::Myth2, TflSelectionPref::Tfl],
                            TflSelectionPref::label,
                        );
                        ui.end_row();
                    });
            },
        );

        if changed {
            self.on_preferences_edited();
        }
    }
}
