use super::*;
use crate::server_host::{
    SERVER_GAME_TYPES, ServerHostConfig, ServerProcessState, game_type_label,
};

impl LauncherApp {
    pub(super) fn can_start_server(&self) -> Result<PathBuf, String> {
        if self.server_process.is_running() {
            return Err("Dedicated server is already running.".to_owned());
        }
        if self.is_update_installing() {
            return Err(
                "Wait for the Mandrake update to finish before starting the server.".to_owned(),
            );
        }
        if self.server_bin.is_none() {
            return Err(
                "mandrake-server was not found alongside mandrake-launcher or on PATH.".to_owned(),
            );
        }
        let game = self.server_config.game;
        let folder_valid = self.folders.validation(game).is_valid();
        let data_dir = self.folders.effective_dir(game);
        self.server_config.validate(data_dir, folder_valid)
    }

    pub(super) fn start_managed_server(&mut self, ctx: &egui::Context) {
        let data_dir = match self.can_start_server() {
            Ok(dir) => dir,
            Err(reason) => {
                self.error_notice = Some(reason);
                return;
            }
        };
        let Some(server_bin) = self.server_bin.clone() else {
            return;
        };
        let config_path = match self
            .server_config
            .save_to_config_dir(&self.config_dir, &data_dir)
        {
            Ok(path) => path,
            Err(err) => {
                self.error_notice = Some(err);
                return;
            }
        };
        let films = self.server_config.films_dir.trim();
        if !films.is_empty() {
            let _ = std::fs::create_dir_all(films);
        }
        match self.server_process.start(
            &server_bin,
            &config_path,
            self.server_config.game,
            self.server_config.port,
            self.server_config.password.clone(),
            Some(ctx),
        ) {
            Ok(()) => {
                self.error_notice = None;
                self.status_notice = Some(format!(
                    "Started {} server on port {}.",
                    game_short_label(self.server_config.game),
                    self.server_config.port
                ));
            }
            Err(err) => {
                self.error_notice = Some(err);
            }
        }
    }

    pub(super) fn stop_managed_server(&mut self) {
        self.server_process.stop();
        self.status_notice = Some("Stopped dedicated server.".to_owned());
    }

    pub(super) fn join_running_server(&mut self, ctx: &egui::Context) {
        let Some((game, port, password)) = self
            .server_process
            .running_info()
            .map(|(g, p, pw)| (g, p, pw.to_owned()))
        else {
            return;
        };
        if let Err(reason) = self.can_play_game(game) {
            self.error_notice = Some(reason);
            return;
        }
        if self.state.game != game {
            if self.state.preset.custom_name().is_some()
                && self.per_map_is_dirty()
                && !self.save_per_map_edits()
            {
                return;
            }
            self.select_game(game);
        }
        let session_args = build_join_server_session_args(port, &password);
        self.trigger_play_with_session_args(ctx, &session_args);
    }

    pub(super) fn trigger_server_films_browse(&mut self, ctx: &egui::Context) {
        if self.server_films_picker_rx.is_some() {
            return;
        }
        let trimmed = self.server_config.films_dir.trim();
        let start = if !trimmed.is_empty() {
            Some(PathBuf::from(trimmed))
        } else {
            Some(self.config_dir.clone())
        };
        let (tx, rx) = mpsc::channel();
        self.server_films_picker_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = pick_folder("Select Server Films Folder:", start.as_deref());
            let _ = tx.send(picked);
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn render_server_tab(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let ctx = ui.ctx().clone();
        let is_running = self.server_process.is_running();

        let mut start_clicked = false;
        let mut stop_clicked = false;
        let mut join_clicked = false;
        let mut goto_folders = false;
        let mut open_update = false;

        Self::section_frame(
            ui,
            "Dedicated Server",
            Some("Configure, launch, monitor, and join a local or LAN mandrake-server."),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    let (badge_text, badge_color, badge_bg, badge_border) =
                        match self.server_process.state() {
                            ServerProcessState::Stopped => (
                                "Stopped".to_owned(),
                                palette.muted_text,
                                palette.canvas_bg,
                                palette.card_border,
                            ),
                            ServerProcessState::Running {
                                pid, game, port, ..
                            } => (
                                format!(
                                    "● Running on port {port} ({}, PID {pid})",
                                    game_short_label(*game)
                                ),
                                palette.status_ok_text,
                                palette.card_selected_bg,
                                palette.status_ok_text,
                            ),
                            ServerProcessState::Exited { message, .. } => (
                                format!("Exited ({message})"),
                                palette.status_warn_text,
                                palette.warn_banner_bg,
                                palette.warn_banner_border,
                            ),
                        };

                    egui::Frame::new()
                        .fill(badge_bg)
                        .stroke(Stroke::new(1.0, badge_border))
                        .inner_margin(Margin::symmetric(10, 5))
                        .corner_radius(CornerRadius::same(12))
                        .show(ui, |ui| {
                            ui.label(RichText::new(badge_text).strong().color(badge_color));
                        });

                    ui.add_space(6.0);

                    if is_running {
                        let stop_btn = egui::Button::new(
                            RichText::new("Stop Server")
                                .strong()
                                .color(palette.danger_btn_text),
                        )
                        .fill(palette.danger_btn_bg)
                        .min_size(Vec2::new(112.0, 30.0));
                        if ui.add(stop_btn).clicked() {
                            stop_clicked = true;
                        }
                    } else {
                        let start_check = self.can_start_server();
                        let enabled = start_check.is_ok();
                        let (fill, text_color) = if enabled {
                            (palette.play_enabled_bg, palette.play_enabled_text)
                        } else {
                            (palette.play_disabled_bg, palette.play_disabled_text)
                        };
                        let start_btn = egui::Button::new(
                            RichText::new("Start Server").strong().color(text_color),
                        )
                        .fill(fill)
                        .min_size(Vec2::new(112.0, 30.0));
                        let resp = ui.add_enabled(enabled, start_btn);
                        if let Err(reason) = &start_check {
                            resp.clone().on_disabled_hover_text(reason);
                        }
                        if resp.clicked() {
                            start_clicked = true;
                        }
                    }

                    let join_check = match self.server_process.running_info() {
                        Some((game, _, _)) => self.can_play_game(game),
                        None => Err("Start the server first to join it.".to_owned()),
                    };
                    let join_enabled = join_check.is_ok();
                    let (join_fill, join_text) = if join_enabled {
                        (palette.selected_badge_bg, palette.selected_badge_text)
                    } else {
                        (palette.play_disabled_bg, palette.play_disabled_text)
                    };
                    let join_btn = egui::Button::new(
                        RichText::new("Join Server").strong().color(join_text),
                    )
                    .fill(join_fill)
                    .min_size(Vec2::new(108.0, 30.0));
                    let join_resp = ui.add_enabled(join_enabled, join_btn);
                    if let Err(reason) = &join_check {
                        join_resp.clone().on_disabled_hover_text(reason);
                    } else {
                        join_resp.clone().on_hover_text(
                            "Launch Mandrake directly into this local server (--join-lobby 127.0.0.1:<port>)",
                        );
                    }
                    if join_resp.clicked() {
                        join_clicked = true;
                    }
                });

                if self.server_bin.is_none() {
                    ui.add_space(6.0);
                    egui::Frame::group(ui.style())
                        .fill(palette.warn_banner_bg)
                        .stroke(Stroke::new(1.0, palette.warn_banner_border))
                        .inner_margin(Margin::same(8))
                        .corner_radius(CornerRadius::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(
                                        "mandrake-server binary was not found alongside mandrake-launcher or on PATH.",
                                    )
                                    .color(palette.warn_banner_text),
                                );
                                if ui.button("Check / Repair Install").clicked() {
                                    open_update = true;
                                }
                            });
                        });
                } else if !self.folders.validation(self.server_config.game).is_valid() {
                    ui.add_space(6.0);
                    egui::Frame::group(ui.style())
                        .fill(palette.warn_banner_bg)
                        .stroke(Stroke::new(1.0, palette.warn_banner_border))
                        .inner_margin(Margin::same(8))
                        .corner_radius(CornerRadius::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} data folder is not configured or invalid.",
                                        game_label(self.server_config.game)
                                    ))
                                    .color(palette.warn_banner_text),
                                );
                                if ui.button("Games & Folders...").clicked() {
                                    goto_folders = true;
                                }
                            });
                        });
                }

                ui.add_space(6.0);
                egui::Frame::group(ui.style())
                    .fill(palette.info_banner_bg)
                    .stroke(Stroke::new(1.0, palette.info_banner_border))
                    .inner_margin(Margin::same(8))
                    .corner_radius(CornerRadius::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(
                                "Tip: In Myth II lobbies (Body Count, Last Man on the Hill, King of the Hill), type .bot 3 in lobby chat to add AI bots, or .bot 0 to clear them.",
                            )
                            .small()
                            .color(palette.info_banner_text),
                        );
                    });
            },
        );

        if start_clicked {
            self.start_managed_server(&ctx);
        } else if stop_clicked {
            self.stop_managed_server();
        } else if join_clicked {
            self.join_running_server(&ctx);
        } else if goto_folders {
            self.active_tab = LauncherTab::GamesAndFolders;
        } else if open_update {
            self.open_update_modal(Some(&ctx));
        }

        ui.add_space(10.0);

        let mut browse_films = false;
        let mut open_films = false;

        Self::section_frame(
            ui,
            "Server Configuration",
            Some("Persisted to server.toml in the launcher config folder when started."),
            |ui| {
                ui.add_enabled_ui(!is_running, |ui| {
                    egui::Grid::new("server_config_grid")
                        .num_columns(2)
                        .spacing([14.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Game:").color(palette.secondary_text));
                            ui.horizontal_wrapped(|ui| {
                                for game in ALL_GAMES {
                                    let selected = self.server_config.game == game;
                                    let valid = self.folders.validation(game).is_valid();
                                    let label = if valid {
                                        game_label(game).to_owned()
                                    } else {
                                        format!("{} !", game_label(game))
                                    };
                                    let resp = ui.selectable_label(selected, label);
                                    if !valid {
                                        resp.clone()
                                            .on_hover_text("Data folder not configured or invalid");
                                    }
                                    if resp.clicked() && !selected {
                                        self.server_config.on_game_changed(game);
                                        self.server_map_search.clear();
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("Server Name:").color(palette.secondary_text));
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    Vec2::new(260.0, 24.0),
                                    egui::TextEdit::singleline(&mut self.server_config.name)
                                        .hint_text("Myth II Server"),
                                );
                                ui.add_space(10.0);
                                ui.label(RichText::new("TCP Port:").color(palette.secondary_text));
                                ui.add(
                                    egui::DragValue::new(&mut self.server_config.port)
                                        .range(1..=65535)
                                        .speed(1),
                                );
                            });
                            ui.end_row();

                            ui.label(RichText::new("Initial Map:").color(palette.secondary_text));
                            ui.horizontal_wrapped(|ui| {
                                let per_map_game = match self.server_config.game {
                                    Game::Myth2 => Some(PerMapGame::Myth2),
                                    Game::Tfl => Some(PerMapGame::Tfl),
                                    Game::Myth3 => None,
                                };
                                if let Some(pm_game) = per_map_game {
                                    let game_dir = self
                                        .folders
                                        .effective_dir(pm_game.game())
                                        .map(Path::to_path_buf);
                                    let (maps_slice, maps_scanning) = self.map_catalog.ensure_maps(
                                        pm_game,
                                        game_dir.as_deref(),
                                        Some(ui.ctx()),
                                    );
                                    let maps: Vec<MapEntry> = maps_slice.to_vec();
                                    let current_label = maps
                                        .iter()
                                        .find(|m| m.mesh_id == self.server_config.map)
                                        .map_or_else(
                                            || {
                                                if self.server_config.map.is_empty() {
                                                    "(Select map)".to_owned()
                                                } else {
                                                    format!("Custom ({})", self.server_config.map)
                                                }
                                            },
                                            MapEntry::display_label,
                                        );
                                    let mut newly_selected: Option<String> = None;
                                    egui::ComboBox::from_id_salt("server_map_picker_combo")
                                        .width(250.0)
                                        .close_behavior(
                                            egui::PopupCloseBehavior::CloseOnClickOutside,
                                        )
                                        .selected_text(current_label)
                                        .show_ui(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.add_sized(
                                                    Vec2::new(185.0, 24.0),
                                                    egui::TextEdit::singleline(
                                                        &mut self.server_map_search,
                                                    )
                                                    .hint_text("Search name or ID..."),
                                                );
                                                if ui
                                                    .add_enabled(
                                                        !self.server_map_search.is_empty(),
                                                        egui::Button::new("Clear"),
                                                    )
                                                    .clicked()
                                                {
                                                    self.server_map_search.clear();
                                                }
                                            });
                                            ui.separator();
                                            let query =
                                                self.server_map_search.trim().to_ascii_lowercase();
                                            egui::ScrollArea::vertical()
                                                .id_salt("server_map_picker_list")
                                                .max_height(220.0)
                                                .show(ui, |ui| {
                                                    let mut any = false;
                                                    for entry in &maps {
                                                        let label = entry.display_label();
                                                        if !query.is_empty()
                                                            && !label
                                                                .to_ascii_lowercase()
                                                                .contains(&query)
                                                            && !entry
                                                                .mesh_id
                                                                .to_ascii_lowercase()
                                                                .contains(&query)
                                                        {
                                                            continue;
                                                        }
                                                        any = true;
                                                        let is_cur =
                                                            self.server_config.map == entry.mesh_id;
                                                        if ui
                                                            .selectable_label(is_cur, &label)
                                                            .clicked()
                                                        {
                                                            newly_selected =
                                                                Some(entry.mesh_id.clone());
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
                                        self.server_config.map = id;
                                    }
                                    if maps_scanning {
                                        ui.spinner();
                                    }
                                    ui.add_space(4.0);
                                }

                                ui.label(RichText::new("Mesh ID:").color(palette.secondary_text));
                                ui.add_sized(
                                    Vec2::new(66.0, 24.0),
                                    egui::TextEdit::singleline(&mut self.server_config.map)
                                        .char_limit(4)
                                        .font(egui::TextStyle::Monospace),
                                )
                                .on_hover_text("4-character ASCII mesh tag ID (e.g. 85gi)");
                            });
                            ui.end_row();

                            ui.label(RichText::new("Game Type:").color(palette.secondary_text));
                            ui.horizontal_wrapped(|ui| {
                                egui::ComboBox::from_id_salt("server_game_type_combo")
                                    .width(190.0)
                                    .selected_text(game_type_label(self.server_config.game_type))
                                    .show_ui(ui, |ui| {
                                        for &(id, name) in &SERVER_GAME_TYPES {
                                            ui.selectable_value(
                                                &mut self.server_config.game_type,
                                                id,
                                                name,
                                            );
                                        }
                                    });
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("Time Limit (min):")
                                        .color(palette.secondary_text),
                                );
                                ui.add(
                                    egui::DragValue::new(
                                        &mut self.server_config.time_limit_minutes,
                                    )
                                    .range(0..=1440)
                                    .speed(1),
                                );
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("Max Players:").color(palette.secondary_text),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut self.server_config.max_players)
                                        .range(2..=16)
                                        .speed(1),
                                );
                                ui.add_space(8.0);
                                ui.checkbox(&mut self.server_config.cooperative, "Cooperative");
                            });
                            ui.end_row();

                            ui.label(RichText::new("Password:").color(palette.secondary_text));
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    Vec2::new(220.0, 24.0),
                                    egui::TextEdit::singleline(&mut self.server_config.password)
                                        .password(!self.server_show_password)
                                        .hint_text("Optional (leave blank for open lobby)"),
                                );
                                let toggle_label = if self.server_show_password {
                                    "Hide"
                                } else {
                                    "Show"
                                };
                                if ui.button(toggle_label).clicked() {
                                    self.server_show_password = !self.server_show_password;
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("Films Folder:").color(palette.secondary_text));
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    Vec2::new(340.0, 24.0),
                                    egui::TextEdit::singleline(&mut self.server_config.films_dir),
                                );
                                if ui
                                    .add_enabled(
                                        self.server_films_picker_rx.is_none(),
                                        egui::Button::new("Browse..."),
                                    )
                                    .clicked()
                                {
                                    browse_films = true;
                                }
                                if ui.button("Open").clicked() {
                                    open_films = true;
                                }
                            });
                            ui.end_row();
                        });
                });
            },
        );

        if browse_films {
            self.trigger_server_films_browse(&ctx);
        }
        if open_films {
            let trimmed = self.server_config.films_dir.trim();
            let dir = if trimmed.is_empty() {
                ServerHostConfig::default_films_dir(&self.config_dir)
            } else {
                PathBuf::from(trimmed)
            };
            if let Err(e) = std::fs::create_dir_all(&dir) {
                self.error_notice = Some(format!(
                    "Failed to create films folder {}: {e}",
                    dir.display()
                ));
            } else if let Err(e) = open_in_os(&dir) {
                self.error_notice = Some(format!("Failed to open films folder: {e}"));
            }
        }

        ui.add_space(10.0);

        let mut open_config_folder = false;
        let mut open_server_toml = false;
        let server_toml_path = ServerHostConfig::server_toml_path(&self.config_dir);

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::same(14))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::CollapsingHeader::new(
                    RichText::new("Plugins & Metaserver")
                        .size(14.5)
                        .strong()
                        .color(palette.heading_text),
                )
                .id_salt("server_plugins_metaserver_header")
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.add_enabled_ui(!is_running, |ui| {
                        ui.checkbox(
                            &mut self.server_config.allow_downloads,
                            "Allow plugin HTTP downloads (allow_downloads)",
                        );
                        ui.checkbox(
                            &mut self.server_config.allow_peer_uploads,
                            "Allow peer plugin uploads (allow_peer_uploads)",
                        );

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);

                        let meta_supported = self.server_config.game != Game::Tfl;
                        let meta_resp = ui.add_enabled(
                            meta_supported,
                            egui::Checkbox::new(
                                &mut self.server_config.metaserver.enabled,
                                "Auto-register on metaserver ([metaserver])",
                            ),
                        );
                        if !meta_supported {
                            meta_resp.on_disabled_hover_text(
                                "Metaserver registration is only supported for Myth II and Myth III.",
                            );
                        }

                        if self.server_config.metaserver.enabled && meta_supported {
                            ui.add_space(6.0);
                            egui::Grid::new("server_metaserver_grid")
                                .num_columns(2)
                                .spacing([14.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Host:").color(palette.secondary_text));
                                    ui.add_sized(
                                        Vec2::new(260.0, 24.0),
                                        egui::TextEdit::singleline(
                                            &mut self.server_config.metaserver.host,
                                        )
                                        .hint_text("metaserver.example.com:6321"),
                                    );
                                    ui.end_row();

                                    ui.label(RichText::new("Login:").color(palette.secondary_text));
                                    ui.add_sized(
                                        Vec2::new(220.0, 24.0),
                                        egui::TextEdit::singleline(
                                            &mut self.server_config.metaserver.login,
                                        ),
                                    );
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Password:").color(palette.secondary_text),
                                    );
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            Vec2::new(220.0, 24.0),
                                            egui::TextEdit::singleline(
                                                &mut self.server_config.metaserver.password,
                                            )
                                            .password(!self.server_show_meta_password),
                                        );
                                        let label = if self.server_show_meta_password {
                                            "Hide"
                                        } else {
                                            "Show"
                                        };
                                        if ui.button(label).clicked() {
                                            self.server_show_meta_password =
                                                !self.server_show_meta_password;
                                        }
                                    });
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Room ID:").color(palette.secondary_text),
                                    );
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.server_config.metaserver.room_id,
                                        )
                                        .range(0..=i16::MAX)
                                        .speed(1),
                                    );
                                    ui.end_row();
                                });
                        }
                    });

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        let toml_exists = server_toml_path.is_file();
                        let open_toml_resp = ui.add_enabled(
                            toml_exists,
                            egui::Button::new("Open server.toml"),
                        );
                        if !toml_exists {
                            open_toml_resp.clone().on_disabled_hover_text(
                                "server.toml is created when you start the server.",
                            );
                        }
                        if open_toml_resp.clicked() {
                            open_server_toml = true;
                        }
                        if ui.button("Open Config Folder").clicked() {
                            open_config_folder = true;
                        }
                    });
                });
            });

        if open_server_toml {
            if let Err(e) = open_in_os(&server_toml_path) {
                self.error_notice = Some(format!("Failed to open server.toml: {e}"));
            }
        } else if open_config_folder {
            let _ = std::fs::create_dir_all(&self.config_dir);
            if let Err(e) = open_in_os(&self.config_dir) {
                self.error_notice = Some(format!("Failed to open config folder: {e}"));
            }
        }

        ui.add_space(10.0);

        let log_lines = self.server_process.log_lines();
        let current_rev = self.server_process.log_rev();
        let _new_lines = current_rev != self.server_log_last_rev;
        self.server_log_last_rev = current_rev;

        let mut clear_log = false;
        let mut copy_log = false;

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::same(14))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Live Server Log")
                            .size(15.0)
                            .strong()
                            .color(palette.heading_text),
                    );
                    if !log_lines.is_empty() {
                        ui.label(
                            RichText::new(format!("({} lines)", log_lines.len()))
                                .small()
                                .color(palette.muted_text),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!log_lines.is_empty(), egui::Button::new("Clear"))
                            .clicked()
                        {
                            clear_log = true;
                        }
                        if ui
                            .add_enabled(!log_lines.is_empty(), egui::Button::new("Copy"))
                            .clicked()
                        {
                            copy_log = true;
                        }
                    });
                });
                ui.add_space(6.0);

                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .inner_margin(Margin::same(8))
                    .corner_radius(CornerRadius::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("server_log_scroll")
                            .min_scrolled_height(140.0)
                            .max_height(220.0)
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if log_lines.is_empty() {
                                    ui.label(
                                        RichText::new(
                                            "Server output will appear here when started.",
                                        )
                                        .italics()
                                        .color(palette.muted_text),
                                    );
                                } else {
                                    let joined = log_lines.join("\n");
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(joined)
                                                .monospace()
                                                .size(12.0)
                                                .color(palette.body_text),
                                        )
                                        .selectable(true),
                                    );
                                }
                            });
                    });
            });

        if clear_log {
            self.server_process.clear_logs();
        } else if copy_log {
            ui.ctx().copy_text(log_lines.join("\n"));
            self.status_notice = Some("Copied server log to clipboard.".to_owned());
        }
    }
}
