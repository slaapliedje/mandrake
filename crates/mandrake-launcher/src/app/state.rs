use super::*;

impl LauncherApp {
    pub(super) fn game_index(game: Game) -> usize {
        match game {
            Game::Myth2 => 0,
            Game::Tfl => 1,
            Game::Myth3 => 2,
        }
    }

    pub(super) fn sync_folder_input(&mut self, game: Game) {
        let idx = Self::game_index(game);
        self.folder_inputs[idx] = self
            .folders
            .effective_dir(game)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
    }

    pub(super) fn save_launcher_state(&mut self) {
        if let Err(e) = self.state.save(&self.config_dir) {
            self.error_notice = Some(format!("Failed to save launcher.toml: {e}"));
        }
    }

    pub(super) fn select_theme(&mut self, ctx: &egui::Context, theme: LauncherTheme) {
        self.active_theme = theme;
        self.state.theme = theme;
        self.theme_changed_in_session = true;
        ctx.set_theme(theme.to_egui_preference());
        self.save_launcher_state();
    }

    pub(super) fn select_scale(&mut self, ctx: &egui::Context, pct: u16) {
        let clamped = clamp_launcher_scale_pct(pct);
        self.active_scale_pct = clamped;
        self.state.ui_scale_pct = clamped;
        self.scale_changed_in_session = true;
        self.apply_active_scale(ctx);
        self.save_launcher_state();
    }

    pub(super) fn step_scale(&mut self, ctx: &egui::Context, delta: i16) {
        let next = step_launcher_scale_pct(self.active_scale_pct, delta);
        if next != self.active_scale_pct || self.state.ui_scale_pct != next {
            self.select_scale(ctx, next);
        }
    }

    pub(super) fn handle_scale_shortcuts(&mut self, ctx: &egui::Context) {
        if self.key_capture.is_some() {
            return;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&egui::gui_zoom::kb_shortcuts::ZOOM_RESET)) {
            self.select_scale(ctx, LAUNCHER_SCALE_DEFAULT_PCT);
            return;
        }
        let zoom_in = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::gui_zoom::kb_shortcuts::ZOOM_IN)
                || i.consume_shortcut(&egui::gui_zoom::kb_shortcuts::ZOOM_IN_SECONDARY)
        });
        if zoom_in {
            self.step_scale(ctx, LAUNCHER_SCALE_STEP_PCT as i16);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&egui::gui_zoom::kb_shortcuts::ZOOM_OUT)) {
            self.step_scale(ctx, -(LAUNCHER_SCALE_STEP_PCT as i16));
        }
    }

    pub(super) fn resolved_default_preset(&self, game: Game) -> PresetId {
        let candidate = self.state.default_preset_for(game);
        if self.store.exists(&candidate) {
            candidate
        } else {
            PresetId::default()
        }
    }

    pub(super) fn set_game_default_preset(&mut self, game: Game, preset: PresetId) {
        self.state.set_default_preset(game, preset.clone());
        let label = preset.display_name();
        if self.state.game == game && (self.state.preset != preset || self.shipped_modified) {
            self.select_preset(preset);
        } else {
            self.save_launcher_state();
        }
        self.status_notice = Some(format!(
            "Set `{label}` as default preset for {}",
            game_short_label(game)
        ));
    }

    pub(super) fn select_game(&mut self, game: Game) {
        if self.state.game != game {
            self.state.game = game;
            self.controls_profile = ControlsProfile::for_game(game);
            if matches!(game, Game::Myth2 | Game::Tfl) {
                let next_pm = PerMapGame::for_game(game);
                if self.per_map_game != next_pm {
                    self.per_map_game = next_pm;
                    self.per_map_selected_id = None;
                    self.per_map_search.clear();
                    self.per_map_add_notice = None;
                }
            }
            self.key_capture = None;
            self.launch_error = None;
            self.plugins_tab.on_game_changed();
            let default_preset = self.resolved_default_preset(game);
            if default_preset != self.state.preset || self.shipped_modified {
                self.select_preset(default_preset);
            } else {
                self.save_launcher_state();
            }
        }
    }

    pub(super) fn select_preset(&mut self, id: PresetId) {
        match self.store.load(&id) {
            Ok(loaded) => {
                self.state.preset = id;
                self.prefs = loaded.preferences;
                self.controls = loaded.controls;
                self.key_capture = None;
                self.shipped_modified = false;
                self.per_map_text = loaded.per_map_toml.clone();
                self.saved_per_map_text = loaded.per_map_toml;
                self.per_map_validation = validate_per_map_toml(&self.per_map_text);
                self.per_map_add_notice = None;
                self.error_notice = None;
                self.save_launcher_state();
            }
            Err(e) => {
                self.error_notice = Some(format!("Could not load preset: {e}"));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn adjust_night_brightness(&mut self, delta: i16) -> bool {
        let next = step_night_brightness(self.prefs.night_brightness, delta);
        if next == self.prefs.night_brightness {
            return false;
        }
        self.prefs.night_brightness = next;
        self.on_preferences_edited();
        true
    }

    #[cfg(test)]
    pub(super) fn reset_night_brightness(&mut self) -> bool {
        if self.prefs.night_brightness == NIGHT_BRIGHTNESS_DEFAULT {
            return false;
        }
        self.prefs.night_brightness = NIGHT_BRIGHTNESS_DEFAULT;
        self.on_preferences_edited();
        true
    }

    pub(super) fn on_preferences_edited(&mut self) {
        self.status_notice = None;
        self.error_notice = None;
        match &self.state.preset {
            PresetId::Shipped(_) => {
                self.shipped_modified = true;
            }
            PresetId::Custom(name) => {
                let name = name.clone();
                match self.store.save_custom_preferences(&name, &self.prefs) {
                    Ok(_) => {
                        self.status_notice = Some(format!("Saved changes to `{name}`"));
                    }
                    Err(e) => {
                        self.error_notice = Some(format!("Failed to save `{name}`: {e}"));
                    }
                }
            }
        }
    }

    pub(super) fn on_controls_edited(&mut self, profile: ControlsProfile) {
        self.status_notice = None;
        self.error_notice = None;
        match &self.state.preset {
            PresetId::Shipped(_) => {
                self.shipped_modified = true;
            }
            PresetId::Custom(name) => {
                let name = name.clone();
                let cfg = self.controls.profile(profile).clone();
                match self.store.save_custom_controls(&name, &cfg) {
                    Ok(_) => {
                        self.status_notice = Some(format!("Saved controls to `{name}`"));
                    }
                    Err(e) => {
                        self.error_notice = Some(format!("Failed to save `{name}`: {e}"));
                    }
                }
            }
        }
    }

    pub(super) fn open_import_myth2_controls_modal(&mut self) {
        let target_profile = self.controls_profile;
        let myth2_dir = self.folders.effective_dir(Game::Myth2);
        let source_path = find_myth2_input_prefs_path(myth2_dir);
        let parsed = match &source_path {
            Some(path) => load_myth2_input_prefs_file(path),
            None => match myth2_dir {
                Some(dir) => Err(format!(
                    "No preferences/input file found in {}. Click Browse… to select a Myth II input preferences file.",
                    dir.display()
                )),
                None => Err(
                    "Myth II data folder is not configured. Configure it in Games & Folders, or click Browse… to select a preferences/input file."
                        .to_owned(),
                ),
            },
        };
        let selected_set = parsed.as_ref().map_or(0, |p| p.active_set);
        self.modal = Some(ModalDialog::ImportMyth2Controls {
            target_profile,
            source_path,
            parsed,
            selected_set,
        });
    }

    pub(super) fn load_myth2_controls_import_file(&mut self, path: PathBuf) {
        let parsed = load_myth2_input_prefs_file(&path);
        let selected_set = parsed.as_ref().map_or(0, |p| p.active_set);
        if let Some(ModalDialog::ImportMyth2Controls {
            source_path,
            parsed: modal_parsed,
            selected_set: modal_selected,
            ..
        }) = self.modal.as_mut()
        {
            *source_path = Some(path);
            *modal_parsed = parsed;
            *modal_selected = selected_set;
        }
    }

    pub(super) fn trigger_myth2_controls_import_browse(
        &mut self,
        ctx: &egui::Context,
        current_source: Option<&Path>,
    ) {
        if self.controls_import_picker_rx.is_some() {
            return;
        }
        let start = current_source
            .and_then(Path::parent)
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| find_myth2_preferences_dir(self.folders.effective_dir(Game::Myth2)))
            .or_else(|| {
                self.folders
                    .effective_dir(Game::Myth2)
                    .map(Path::to_path_buf)
            });
        let (tx, rx) = mpsc::channel();
        self.controls_import_picker_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = pick_open_files(
                "Select Myth II preferences/input File",
                start.as_deref(),
                "Myth II Input Preferences",
                &[],
            )
            .into_iter()
            .next();
            let _ = tx.send(picked);
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn apply_myth2_controls_import(
        &mut self,
        target_profile: ControlsProfile,
        set: &Myth2InputSet,
    ) {
        set.apply_to(self.controls.profile_mut(target_profile));
        self.on_controls_edited(target_profile);
        if self.error_notice.is_none() {
            self.status_notice = Some(match &self.state.preset {
                PresetId::Custom(name) => format!(
                    "Imported Myth II controls \"{}\" into {} and saved to `{name}`.",
                    set.name,
                    target_profile.table_name()
                ),
                PresetId::Shipped(_) => format!(
                    "Imported Myth II controls \"{}\" into {}. Save as a custom preset to keep changes.",
                    set.name,
                    target_profile.table_name()
                ),
            });
        }
        self.modal = None;
    }

    pub(super) fn per_map_is_dirty(&self) -> bool {
        self.per_map_text != self.saved_per_map_text
    }

    pub(super) fn save_per_map_edits(&mut self) -> bool {
        let Some(name) = self.state.preset.custom_name().map(str::to_owned) else {
            return false;
        };
        self.per_map_validation = validate_per_map_toml(&self.per_map_text);
        if self.per_map_validation.is_err() {
            return false;
        }
        match self.store.save_custom_per_map(&name, &self.per_map_text) {
            Ok(_) => {
                self.saved_per_map_text = self.per_map_text.clone();
                self.status_notice = Some(format!("Saved per-map options to `{name}`"));
                self.error_notice = None;
                true
            }
            Err(err) => {
                self.per_map_validation = Err(err);
                false
            }
        }
    }

    pub(super) fn launch_preview_result(&self) -> Result<String, String> {
        let conf_path = self.store.preview_conf_path(&self.state.preset);
        let placeholder_dir = PathBuf::from("<game-data-folder>");
        let game_dir = self
            .folders
            .effective_dir(self.state.game)
            .unwrap_or(placeholder_dir.as_path());
        let plugin_args = self.plugins_tab.active_cli_args(self.state.game);
        let cmd = build_launch_command(&LaunchSpec {
            binary: &self.mandrake_bin,
            game: self.state.game,
            game_dir,
            conf_path: &conf_path,
            plugin_args: &plugin_args,
            extra_args: &self.state.extra_args,
            session_args: &[],
            experimental_m3_maps: self.experimental_m3_maps,
            myth2_dir: self.folders.effective_dir(Game::Myth2),
            myth3_dir: self.folders.effective_dir(Game::Myth3),
        })?;
        Ok(cmd.display_command())
    }

    pub(super) fn can_play_game_ignoring_shipped_modified(&self, game: Game) -> Result<(), String> {
        if self.running_rx.is_some() {
            return Err("Mandrake is already running".to_owned());
        }
        if self.is_update_installing() {
            return Err("Wait for the Mandrake update to finish before launching.".to_owned());
        }
        if game == Game::Tfl && self.tfl_sprite_cache.is_busy() {
            return Err(
                "Wait for the TFL sprite cache operation to finish or cancel it first.".to_owned(),
            );
        }
        if game == Game::Myth2 && self.m3_import_rx.is_some() {
            return Err(
                "Wait for the Myth III MP asset import to finish before launching Myth II."
                    .to_owned(),
            );
        }
        match self.folders.validation(game) {
            FolderValidation::Valid { .. } => {}
            FolderValidation::Unconfigured => {
                return Err(format!(
                    "Configure your {} data folder in Games & Folders before playing.",
                    game_label(game)
                ));
            }
            FolderValidation::Invalid { hint } => {
                return Err(format!(
                    "{} folder is invalid ({hint}). Fix it in Games & Folders before playing.",
                    game_short_label(game)
                ));
            }
        }
        if self.state.preset.custom_name().is_some()
            && self.per_map_is_dirty()
            && self.per_map_validation.is_err()
        {
            return Err("Fix the TOML error in Per-Map Options before launching.".to_owned());
        }
        split_extra_args(&self.state.extra_args)?;
        Ok(())
    }

    pub(super) fn can_play_ignoring_shipped_modified(&self) -> Result<(), String> {
        self.can_play_game_ignoring_shipped_modified(self.state.game)
    }

    pub(super) fn can_play_game(&self, game: Game) -> Result<(), String> {
        self.can_play_game_ignoring_shipped_modified(game)?;
        if self.shipped_modified {
            return Err(
                "Shipped preset has unsaved edits. Save as a custom preset or discard changes first."
                    .to_owned(),
            );
        }
        Ok(())
    }

    pub(super) fn can_play(&self) -> Result<(), String> {
        self.can_play_game(self.state.game)
    }

    pub(super) fn submit_clone_preset_modal(
        &mut self,
        ctx: &egui::Context,
        name_input: String,
        save_pending_edits: bool,
        play_after_save: bool,
    ) {
        let override_prefs = save_pending_edits.then_some(&self.prefs);
        let override_controls = save_pending_edits.then_some(&self.controls);
        let override_per_map = (self.state.preset.custom_name().is_some()
            && self.per_map_is_dirty()
            && self.per_map_validation.is_ok())
        .then_some(self.per_map_text.as_str());
        match self.store.clone_preset(
            &self.state.preset,
            &name_input,
            override_prefs,
            override_controls,
            override_per_map,
        ) {
            Ok(new_id) => {
                let label = new_id.display_name();
                self.select_preset(new_id);
                self.status_notice = Some(format!("Created custom preset `{label}`"));
                self.modal = None;
                if play_after_save {
                    self.trigger_play(ctx);
                }
            }
            Err(e) => {
                self.error_notice = Some(e);
                self.modal = Some(ModalDialog::ClonePreset {
                    name_input,
                    save_pending_edits,
                    play_after_save,
                });
            }
        }
    }

    pub(super) fn trigger_play(&mut self, ctx: &egui::Context) {
        self.trigger_play_with_session_args(ctx, &[]);
    }

    pub(super) fn trigger_play_with_session_args(
        &mut self,
        ctx: &egui::Context,
        session_args: &[OsString],
    ) {
        if let Err(reason) = self.can_play() {
            self.error_notice = Some(reason);
            return;
        }
        if self.state.preset.custom_name().is_some()
            && self.per_map_is_dirty()
            && !self.save_per_map_edits()
        {
            return;
        }
        let conf_path = match self.store.materialize_for_launch(&self.state.preset) {
            Ok(p) => p,
            Err(e) => {
                self.error_notice = Some(format!("Cannot prepare preset file: {e}"));
                return;
            }
        };
        let Some(game_dir) = self.folders.effective_dir(self.state.game) else {
            return;
        };
        let plugin_args = self.plugins_tab.active_cli_args(self.state.game);
        let cmd = match build_launch_command(&LaunchSpec {
            binary: &self.mandrake_bin,
            game: self.state.game,
            game_dir,
            conf_path: &conf_path,
            plugin_args: &plugin_args,
            extra_args: &self.state.extra_args,
            session_args,
            experimental_m3_maps: self.experimental_m3_maps,
            myth2_dir: self.folders.effective_dir(Game::Myth2),
            myth3_dir: self.folders.effective_dir(Game::Myth3),
        }) {
            Ok(cmd) => cmd,
            Err(e) => {
                self.error_notice = Some(e);
                return;
            }
        };

        self.launch_error = None;
        self.error_notice = None;
        self.status_notice = Some(format!("Running {}...", game_short_label(self.state.game)));
        self.save_launcher_state();

        let cli_args = cmd
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        self.active_launch = Some(ActiveLaunchContext {
            started_at: SystemTime::now(),
            game: self.state.game,
            preset_label: self.state.preset.display_name(),
            conf_path,
            cli_args,
        });

        let (tx, rx) = mpsc::channel();
        self.running_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let outcome = run_mandrake_from_launcher(&cmd);
            let _ = tx.send(outcome);
            repaint_ctx.request_repaint();
        });

        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    pub(super) fn refresh_ballistic_binary(&mut self) {
        self.ballistic_bin = resolve_ballistic_binary();
    }

    pub(super) fn valid_game_dir(&self, game: Game) -> Option<&Path> {
        self.folders
            .validation(game)
            .is_valid()
            .then(|| self.folders.effective_dir(game))
            .flatten()
    }

    pub(super) fn can_launch_ballistic(&self, game: Game) -> Result<&Path, String> {
        if game == Game::Tfl {
            return Err(
                "Mandrake Ballistic supports Myth II Studio and Myth III Editor.".to_owned(),
            );
        }
        if self.is_update_installing() {
            return Err(
                "Wait for the Mandrake update to finish before opening Ballistic.".to_owned(),
            );
        }
        let Some(bin) = self.ballistic_bin.as_deref() else {
            return Err(
                "mandrake-ballistic was not found alongside mandrake-launcher or on PATH."
                    .to_owned(),
            );
        };
        match self.folders.validation(game) {
            FolderValidation::Valid { .. } => Ok(bin),
            FolderValidation::Unconfigured => Err(format!(
                "Configure your {} data folder in Games & Folders before opening Ballistic.",
                game_label(game)
            )),
            FolderValidation::Invalid { hint } => Err(format!(
                "{} folder is invalid ({hint}). Fix it in Games & Folders first.",
                game_short_label(game)
            )),
        }
    }

    pub(super) fn launch_ballistic(&mut self, game: Game, plugin_path: Option<&Path>) {
        let binary = match self.can_launch_ballistic(game) {
            Ok(bin) => bin.to_path_buf(),
            Err(reason) => {
                self.error_notice = Some(reason);
                return;
            }
        };
        let cmd = match build_ballistic_command(&BallisticLaunchSpec {
            binary: &binary,
            game,
            myth2_dir: self.valid_game_dir(Game::Myth2),
            myth3_dir: self.valid_game_dir(Game::Myth3),
            theme: self.active_theme,
            plugin_path,
        }) {
            Ok(cmd) => cmd,
            Err(err) => {
                self.error_notice = Some(err);
                return;
            }
        };
        match spawn_detached_command(&cmd) {
            Ok(()) => {
                self.error_notice = None;
                let mode_label = match game {
                    Game::Myth2 => "Ballistic Studio (Myth II)",
                    Game::Myth3 => "Ballistic Editor (Myth III)",
                    Game::Tfl => "Mandrake Ballistic",
                };
                self.status_notice = Some(match plugin_path.and_then(|p| p.file_name()) {
                    Some(name) => format!("Opened `{}` in {mode_label}.", name.to_string_lossy()),
                    None => format!("Opened {mode_label}."),
                });
            }
            Err(err) => {
                self.error_notice = Some(err);
            }
        }
    }

    pub(super) fn trigger_replay_film_browse(&mut self, ctx: &egui::Context) {
        if self.film_replay_picker_rx.is_some() {
            return;
        }
        if let Err(reason) = self.can_play() {
            self.error_notice = Some(reason);
            return;
        }
        let game = self.state.game;
        let Some(game_dir) = self.folders.effective_dir(game) else {
            return;
        };
        let start_dir = default_recordings_start_dir(game, game_dir, &self.config_dir);
        let prompt = format!("Select {} Saved Film to Replay:", game_short_label(game));
        let (tx, rx) = mpsc::channel();
        self.film_replay_picker_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = pick_open_files(&prompt, Some(&start_dir), "Saved Films", &[])
                .into_iter()
                .next();
            let _ = tx.send((game, picked));
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn launch_replay_film(&mut self, ctx: &egui::Context, game: Game, film_path: &Path) {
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
        let Some(game_dir) = self.folders.effective_dir(game) else {
            return;
        };
        let session_args = build_replay_session_args(game, game_dir, film_path);
        self.trigger_play_with_session_args(ctx, &session_args);
    }

    pub(super) fn open_join_invite_modal(&mut self) {
        self.invite_resolve_rx = None;
        self.modal = Some(ModalDialog::JoinInvite {
            input: String::new(),
            direct_game: self.state.game,
            error: None,
        });
    }

    pub(super) fn set_join_invite_error(&mut self, msg: String) {
        if let Some(ModalDialog::JoinInvite { error, .. }) = self.modal.as_mut() {
            *error = Some(msg);
        } else {
            self.error_notice = Some(msg);
        }
    }

    pub(super) fn start_invite_join(
        &mut self,
        ctx: &egui::Context,
        target: mandrake_conf::InviteTarget,
        direct_game: Game,
    ) {
        let target_game = match &target {
            mandrake_conf::InviteTarget::Room { .. } => Game::Myth2,
            mandrake_conf::InviteTarget::DirectTcp { .. } => direct_game,
        };
        if let Err(reason) = self.can_play_game(target_game) {
            self.set_join_invite_error(reason);
            return;
        }
        match target {
            mandrake_conf::InviteTarget::DirectTcp { host, port } => {
                let addr = mandrake_conf::format_host_port(&host, port);
                self.complete_invite_join(ctx, direct_game, &addr);
            }
            room_target @ mandrake_conf::InviteTarget::Room { .. } => {
                if self.invite_resolve_rx.is_some() {
                    return;
                }
                if let Some(ModalDialog::JoinInvite { error, .. }) = self.modal.as_mut() {
                    *error = None;
                }
                let (tx, rx) = mpsc::channel();
                self.invite_resolve_rx = Some(rx);
                let repaint_ctx = ctx.clone();
                std::thread::spawn(move || {
                    let res = resolve_invite_target(&room_target, false);
                    let _ = tx.send(res);
                    repaint_ctx.request_repaint();
                });
            }
        }
    }

    pub(super) fn complete_invite_join(
        &mut self,
        ctx: &egui::Context,
        target_game: Game,
        resolved_addr: &str,
    ) {
        if let Err(reason) = self.can_play_game(target_game) {
            self.set_join_invite_error(reason);
            return;
        }
        if self.state.game != target_game {
            if self.state.preset.custom_name().is_some()
                && self.per_map_is_dirty()
                && !self.save_per_map_edits()
            {
                return;
            }
            self.select_game(target_game);
        }
        self.invite_resolve_rx = None;
        self.modal = None;
        let session_args = [
            OsString::from("--join-lobby"),
            OsString::from(resolved_addr),
        ];
        self.trigger_play_with_session_args(ctx, &session_args);
    }

    pub(super) fn trigger_folder_browse(&mut self, ctx: &egui::Context, game: Game) {
        if self.picker_rx.is_some() {
            return;
        }
        let prompt = format!(
            "Select your {} data folder (containing tags/):",
            game_label(game)
        );
        let start = self.folders.effective_dir(game).map(Path::to_path_buf);
        let (tx, rx) = mpsc::channel();
        self.picker_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = pick_folder(&prompt, start.as_deref());
            let _ = tx.send((game, picked));
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn apply_folder_path(&mut self, game: Game, raw: &str) {
        if game == Game::Myth2 {
            self.interface_plugins_cache = (None, Vec::new());
        }
        if game == Game::Tfl {
            self.tfl_sprite_cache.invalidate();
        }
        self.plugins_tab.invalidate_caches();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if let Err(e) = self.folders.clear_dir(&self.config_dir, game) {
                self.error_notice = Some(format!("Failed to clear folder: {e}"));
            } else {
                self.sync_folder_input(game);
                self.refresh_m3_in_m2_status();
                self.status_notice = Some(format!(
                    "Cleared configured {} folder",
                    game_short_label(game)
                ));
            }
            return;
        }
        let path = PathBuf::from(trimmed);
        match self.folders.set_dir(&self.config_dir, game, &path) {
            Ok(normalized) => {
                self.sync_folder_input(game);
                self.refresh_m3_in_m2_status();
                self.error_notice = None;
                self.status_notice = Some(format!(
                    "Saved {} folder: {}",
                    game_short_label(game),
                    normalized.display()
                ));
            }
            Err(e) => {
                self.error_notice = Some(format!("Failed to save folder: {e}"));
            }
        }
    }

    pub(super) fn refresh_m3_in_m2_status(&mut self) {
        self.m3_in_m2_status =
            M3InM2AssetStatus::inspect(&self.config_dir, self.folders.effective_dir(Game::Myth3));
    }

    pub(super) fn set_experimental_m3_maps(&mut self, enabled: bool) {
        match write_experimental_m3_maps(&self.config_dir, enabled) {
            Ok(()) => {
                self.experimental_m3_maps = enabled;
                self.error_notice = None;
                self.status_notice = Some(if enabled {
                    "Enabled Myth III multiplayer maps in Myth II (mandrake.toml).".to_owned()
                } else {
                    "Disabled Myth III multiplayer maps in Myth II (mandrake.toml).".to_owned()
                });
            }
            Err(e) => {
                self.error_notice = Some(format!("Failed to save [experimental] setting: {e}"));
            }
        }
    }

    pub(super) fn reload_metaserver_host_overrides(&mut self) {
        self.metaserver_host_saved = read_metaserver_host_overrides_from_dir(&self.config_dir);
        self.metaserver_host_myth2_input =
            self.metaserver_host_saved.myth2.clone().unwrap_or_default();
        self.metaserver_host_tfl_input = self
            .metaserver_host_saved
            .tfl
            .clone()
            .unwrap_or_else(|| DEFAULT_METASERVER_HOST.to_owned());
        self.metaserver_host_m3_input = self
            .metaserver_host_saved
            .m3
            .clone()
            .unwrap_or_else(|| DEFAULT_METASERVER_HOST.to_owned());
    }

    pub(super) fn on_metaserver_host_edited(&mut self, game: Game) {
        let raw = match game {
            Game::Myth2 => self.metaserver_host_myth2_input.as_str(),
            Game::Tfl => self.metaserver_host_tfl_input.as_str(),
            Game::Myth3 => self.metaserver_host_m3_input.as_str(),
        };
        let Ok(parsed) = validate_metaserver_host_override(raw) else {
            return;
        };
        let parsed = match game {
            Game::Tfl | Game::Myth3 => {
                parsed.filter(|host| !host.eq_ignore_ascii_case(DEFAULT_METASERVER_HOST))
            }
            Game::Myth2 => parsed,
        };
        let mut next = self.metaserver_host_saved.clone();
        match game {
            Game::Myth2 => next.myth2 = parsed,
            Game::Tfl => next.tfl = parsed,
            Game::Myth3 => next.m3 = parsed,
        }
        let path = self.config_dir.join(NET_PROFILE_NAME);
        match write_metaserver_host_overrides_file(&path, &next) {
            Ok(()) => {
                self.metaserver_host_saved = next;
                self.error_notice = None;
            }
            Err(e) => {
                self.error_notice = Some(format!("Failed to save {NET_PROFILE_NAME}: {e}"));
            }
        }
    }

    pub(super) fn clear_metaserver_host_override(&mut self, game: Game) {
        match game {
            Game::Myth2 => self.metaserver_host_myth2_input.clear(),
            Game::Tfl => self.metaserver_host_tfl_input = DEFAULT_METASERVER_HOST.to_owned(),
            Game::Myth3 => self.metaserver_host_m3_input = DEFAULT_METASERVER_HOST.to_owned(),
        }
        self.on_metaserver_host_edited(game);
    }

    pub(super) fn trigger_m3_mp_asset_import(&mut self, ctx: &egui::Context) {
        if self.m3_import_picker_rx.is_some() || self.m3_import_rx.is_some() {
            return;
        }
        let start = self
            .folders
            .effective_dir(Game::Myth3)
            .map(Path::to_path_buf);
        let (tx, rx) = mpsc::channel();
        self.m3_import_picker_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = pick_folder(
                "Select your Myth III folder, CD, or extracted ISO (containing tags/small.tag):",
                start.as_deref(),
            );
            let _ = tx.send(picked);
            repaint_ctx.request_repaint();
        });
    }

    fn start_m3_mp_asset_import(&mut self, ctx: &egui::Context, source_dir: PathBuf) {
        let mandrake_dir = self.config_dir.clone();
        let (tx, rx) = mpsc::channel();
        self.m3_import_rx = Some(rx);
        self.error_notice = None;
        self.status_notice = Some(format!(
            "Importing Myth III MP assets from {}...",
            source_dir.display()
        ));
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = import_m3_mp_assets_to_dir(&source_dir, &mandrake_dir);
            let _ = tx.send(result);
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn installed_interface_plugins(&mut self) -> Vec<String> {
        let current_dir = self
            .folders
            .effective_dir(Game::Myth2)
            .map(Path::to_path_buf);
        if self.interface_plugins_cache.0 != current_dir {
            let found = current_dir
                .as_deref()
                .map(mandrake_tag::tag_files::interface_plugins)
                .unwrap_or_default();
            self.interface_plugins_cache = (current_dir, found);
        }
        self.interface_plugins_cache.1.clone()
    }

    pub(super) fn apply_plugins_notice(&mut self, notice: crate::plugins_tab::PluginsTabNotice) {
        if let Some(status) = notice.status {
            self.status_notice = Some(status);
        }
        if let Some(err) = notice.error {
            self.error_notice = Some(err);
        }
        if notice.catalog_changed {
            self.interface_plugins_cache = (None, Vec::new());
            self.map_catalog.clear();
        }
        if let Some((game, plugin_path)) = notice.open_in_ballistic {
            self.launch_ballistic(game, Some(&plugin_path));
        }
    }

    pub(super) fn valid_tfl_dir(&self) -> Option<PathBuf> {
        if self.folders.validation(Game::Tfl).is_valid() {
            self.folders.effective_dir(Game::Tfl).map(Path::to_path_buf)
        } else {
            None
        }
    }

    pub(super) fn apply_tfl_cache_notice(&mut self, notice: Option<TflCacheNotice>) {
        if let Some(notice) = notice {
            if let Some(status) = notice.status {
                self.status_notice = Some(status);
                if notice.error.is_none() {
                    self.error_notice = None;
                }
            }
            if let Some(err) = notice.error {
                self.error_notice = Some(err);
            }
        }
    }

    pub(super) fn start_tfl_cache_build(&mut self, ctx: &egui::Context) {
        if self.running_rx.is_some() {
            self.error_notice =
                Some("Close the running game before building the TFL sprite cache.".to_owned());
            return;
        }
        let Some(tfl_dir) = self.valid_tfl_dir() else {
            self.error_notice = Some(
                "Configure a valid TFL data folder before building the sprite cache.".to_owned(),
            );
            return;
        };
        self.error_notice = None;
        self.tfl_sprite_cache
            .start_build(&self.mandrake_bin, &tfl_dir, Some(ctx));
    }

    pub(super) fn start_tfl_cache_rebuild(&mut self, ctx: &egui::Context) {
        if self.running_rx.is_some() {
            self.error_notice =
                Some("Close the running game before rebuilding the TFL sprite cache.".to_owned());
            return;
        }
        let Some(tfl_dir) = self.valid_tfl_dir() else {
            self.error_notice = Some(
                "Configure a valid TFL data folder before rebuilding the sprite cache.".to_owned(),
            );
            return;
        };
        self.error_notice = None;
        self.tfl_sprite_cache
            .start_rebuild(&self.mandrake_bin, &tfl_dir, Some(ctx));
    }

    pub(super) fn start_tfl_cache_clear(&mut self, ctx: &egui::Context) {
        if self.running_rx.is_some() {
            self.error_notice =
                Some("Close the running game before clearing the TFL sprite cache.".to_owned());
            return;
        }
        let Some(tfl_dir) = self.valid_tfl_dir() else {
            return;
        };
        self.error_notice = None;
        self.tfl_sprite_cache
            .start_clear(&self.mandrake_bin, &tfl_dir, Some(ctx));
    }

    pub(super) fn cancel_tfl_cache_job(&mut self, ctx: &egui::Context) {
        let tfl_dir = self.valid_tfl_dir();
        let notice =
            self.tfl_sprite_cache
                .cancel(&self.mandrake_bin, tfl_dir.as_deref(), Some(ctx));
        self.apply_tfl_cache_notice(notice);
    }

    pub(super) fn refresh_tfl_cache_status(&mut self, ctx: &egui::Context) {
        let tfl_dir = self.valid_tfl_dir();
        self.tfl_sprite_cache
            .refresh_status(&self.mandrake_bin, tfl_dir.as_deref(), Some(ctx));
    }

    pub(super) fn open_tfl_cache_folder(&mut self, cache_dir: &Path) {
        if let Err(e) = std::fs::create_dir_all(cache_dir) {
            self.error_notice = Some(format!(
                "Failed to create TFL sprite cache folder {}: {e}",
                cache_dir.display()
            ));
            return;
        }
        if let Err(e) = open_in_os(cache_dir) {
            self.error_notice = Some(format!("Failed to open TFL sprite cache folder: {e}"));
        }
    }

    pub fn check_updates_on_startup(&self) -> bool {
        self.state.check_updates_on_startup
    }

    pub fn start_silent_update_check(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some() || self.update_modal.is_some() {
            return;
        }
        self.spawn_update_check_worker(ReleaseTarget::current(), Some(ctx));
    }

    pub(super) fn is_update_installing(&self) -> bool {
        self.update_modal
            .as_ref()
            .is_some_and(|m| m.phase.is_in_flight_install())
    }

    pub(super) fn is_update_installed(&self) -> bool {
        self.update_modal
            .as_ref()
            .is_some_and(|m| matches!(m.phase, UpdatePhase::Installed { .. }))
    }

    pub(super) fn dismiss_update_banner(&mut self) {
        if let Some(outcome) = &self.available_update {
            self.state.dismissed_update_tag = Some(outcome.release.tag_name.clone());
            self.save_launcher_state();
        }
    }

    pub(super) fn visible_update_banner_release(&self) -> Option<&ReleaseInfo> {
        let outcome = self.available_update.as_ref()?;
        if !outcome.is_newer || self.is_update_installing() || self.is_update_installed() {
            return None;
        }
        if self.state.dismissed_update_tag.as_deref() == Some(outcome.release.tag_name.as_str()) {
            return None;
        }
        Some(&outcome.release)
    }

    pub(super) fn open_update_modal(&mut self, ctx: Option<&egui::Context>) {
        if let Some(modal) = self.update_modal.as_mut()
            && (modal.phase.is_in_flight_install()
                || matches!(modal.phase, UpdatePhase::Installed { .. })
                || (matches!(modal.phase, UpdatePhase::Checking) && self.update_rx.is_some()))
        {
            modal.open = true;
            return;
        }
        if self.update_rx.is_some() && self.update_modal.is_none() {
            self.update_modal = Some(UpdateModalState {
                phase: UpdatePhase::Checking,
                target: ReleaseTarget::current(),
                open: true,
            });
            return;
        }
        if let Some(outcome) = self.available_update.as_mut().filter(|o| o.is_newer) {
            let install_check = match &outcome.install_check {
                Some(Ok(loc)) => Ok(loc.clone()),
                Some(Err(_)) | None => {
                    let fresh = check_can_self_update_current();
                    outcome.install_check = Some(fresh.clone());
                    fresh
                }
            };
            self.update_modal = Some(UpdateModalState {
                phase: UpdatePhase::Available {
                    release: outcome.release.clone(),
                    install_check,
                },
                target: ReleaseTarget::current(),
                open: true,
            });
            return;
        }
        self.start_update_check(ctx);
    }

    pub(super) fn start_update_check(&mut self, ctx: Option<&egui::Context>) {
        let target = ReleaseTarget::current();
        self.update_modal = Some(UpdateModalState {
            phase: UpdatePhase::Checking,
            target,
            open: true,
        });
        self.spawn_update_check_worker(target, ctx);
    }

    pub(super) fn build_update_check_outcome(
        release: ReleaseInfo,
        current_version: &str,
        check_install: impl FnOnce() -> Result<InstallLocation, String>,
    ) -> UpdateCheckOutcome {
        let is_newer = is_newer_version(current_version, &release.tag_name).unwrap_or(false);
        let install_check = is_newer.then(check_install);
        UpdateCheckOutcome {
            release,
            is_newer,
            install_check,
        }
    }

    fn spawn_update_check_worker(&mut self, target: ReleaseTarget, ctx: Option<&egui::Context>) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let repaint_ctx = ctx.cloned();
        std::thread::spawn(move || {
            let result = fetch_latest_release(target).map(|release| {
                Box::new(Self::build_update_check_outcome(
                    release,
                    CURRENT_VERSION,
                    check_can_self_update_current,
                ))
            });
            let _ = tx.send(UpdateWorkerEvent::CheckCompleted(result));
            if let Some(c) = repaint_ctx {
                c.request_repaint();
            }
        });
    }

    pub(super) fn missing_bundled_binaries(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.server_bin.is_none() {
            missing.push("mandrake-server");
        }
        if self.ballistic_bin.is_none() {
            missing.push("mandrake-ballistic");
        }
        missing
    }

    pub(super) fn start_update_install(&mut self, ctx: Option<&egui::Context>) {
        if self.running_rx.is_some() {
            return;
        }
        let Some(modal) = self.update_modal.as_mut() else {
            return;
        };
        let target = modal.target;
        let (release, location) = match &modal.phase {
            UpdatePhase::Available {
                release,
                install_check: Ok(loc),
            }
            | UpdatePhase::UpToDate {
                release,
                install_check: Ok(loc),
            } if release.asset.is_some() && release.checksums_asset.is_some() => {
                (release.clone(), loc.clone())
            }
            _ => return,
        };
        let total = release
            .asset
            .as_ref()
            .and_then(|a| (a.size > 0).then_some(a.size));
        modal.phase = UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 0,
            total,
        };

        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let repaint_ctx = ctx.cloned();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let ctx_prog = repaint_ctx.clone();
            let tx_stage = tx.clone();
            let ctx_stage = repaint_ctx.clone();
            let res = download_verify_and_install(
                &release,
                &location,
                target,
                move |downloaded, total| {
                    let _ = tx_prog.send(UpdateWorkerEvent::DownloadProgress { downloaded, total });
                    if let Some(c) = &ctx_prog {
                        c.request_repaint();
                    }
                },
                move |stage| {
                    let ev = match stage {
                        "verifying" => Some(UpdateWorkerEvent::Verifying),
                        "installing" => Some(UpdateWorkerEvent::Installing),
                        _ => None,
                    };
                    if let Some(ev) = ev {
                        let _ = tx_stage.send(ev);
                        if let Some(c) = &ctx_stage {
                            c.request_repaint();
                        }
                    }
                },
            );
            let _ = tx.send(UpdateWorkerEvent::InstallCompleted(res));
            if let Some(c) = repaint_ctx {
                c.request_repaint();
            }
        });
    }

    pub(super) fn trigger_relaunch_after_update(&mut self, ctx: &egui::Context) {
        let Some((launcher_exe, is_macos_bundle)) = self.update_modal.as_ref().and_then(|m| {
            if let UpdatePhase::Installed { outcome, .. } = &m.phase {
                Some((outcome.launcher_exe.clone(), outcome.is_macos_bundle))
            } else {
                None
            }
        }) else {
            return;
        };

        match relaunch_launcher_with_overrides(
            &launcher_exe,
            is_macos_bundle,
            !self.theme_changed_in_session,
            !self.scale_changed_in_session,
        ) {
            Ok(()) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => {
                self.error_notice = Some(err);
            }
        }
    }

    pub(super) fn apply_update_event(&mut self, event: UpdateWorkerEvent) {
        let Some(modal) = self.update_modal.as_mut() else {
            match event {
                UpdateWorkerEvent::CheckCompleted(Ok(outcome)) => {
                    self.available_update = if outcome.is_newer {
                        Some(*outcome)
                    } else {
                        None
                    };
                    self.update_rx = None;
                }
                UpdateWorkerEvent::CheckCompleted(Err(_))
                | UpdateWorkerEvent::InstallCompleted(_) => {
                    self.update_rx = None;
                }
                UpdateWorkerEvent::DownloadProgress { .. }
                | UpdateWorkerEvent::Verifying
                | UpdateWorkerEvent::Installing => {}
            }
            return;
        };

        let mut installed_ok = false;
        match event {
            UpdateWorkerEvent::CheckCompleted(Ok(mut outcome)) => {
                let install_check = outcome
                    .install_check
                    .clone()
                    .unwrap_or_else(check_can_self_update_current);
                if outcome.is_newer {
                    outcome.install_check = Some(install_check.clone());
                    self.available_update = Some((*outcome).clone());
                    modal.phase = UpdatePhase::Available {
                        release: outcome.release,
                        install_check,
                    };
                } else {
                    self.available_update = None;
                    modal.phase = UpdatePhase::UpToDate {
                        release: outcome.release,
                        install_check,
                    };
                }
                self.update_rx = None;
            }
            UpdateWorkerEvent::CheckCompleted(Err(message)) => {
                modal.phase = UpdatePhase::Error {
                    message,
                    release: None,
                };
                self.update_rx = None;
            }
            UpdateWorkerEvent::DownloadProgress { downloaded, total } => {
                if let Some(release) = modal.phase.release().cloned() {
                    modal.phase = UpdatePhase::Downloading {
                        release,
                        downloaded,
                        total,
                    };
                }
            }
            UpdateWorkerEvent::Verifying => {
                if let Some(release) = modal.phase.release().cloned() {
                    modal.phase = UpdatePhase::Verifying { release };
                }
            }
            UpdateWorkerEvent::Installing => {
                if let Some(release) = modal.phase.release().cloned() {
                    modal.phase = UpdatePhase::Installing { release };
                }
            }
            UpdateWorkerEvent::InstallCompleted(Ok(outcome)) => {
                self.available_update = None;
                if let Some(release) = modal.phase.release().cloned() {
                    self.status_notice = Some(format!(
                        "Updated Mandrake to {} — restart launcher to finish.",
                        release.tag_name
                    ));
                    modal.phase = UpdatePhase::Installed { release, outcome };
                }
                self.update_rx = None;
                installed_ok = true;
            }
            UpdateWorkerEvent::InstallCompleted(Err(message)) => {
                let release = modal.phase.release().cloned();
                modal.phase = UpdatePhase::Error { message, release };
                self.update_rx = None;
            }
        }
        if installed_ok {
            self.server_bin = resolve_server_binary();
            self.refresh_ballistic_binary();
        }
    }

    pub(super) fn poll_update_events(&mut self) {
        let mut drained = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => drained.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for ev in drained {
            self.apply_update_event(ev);
        }
        if disconnected && self.update_rx.is_some() {
            self.update_rx = None;
            if let Some(modal) = self.update_modal.as_mut()
                && matches!(
                    modal.phase,
                    UpdatePhase::Checking
                        | UpdatePhase::Downloading { .. }
                        | UpdatePhase::Verifying { .. }
                        | UpdatePhase::Installing { .. }
                )
            {
                let release = modal.phase.release().cloned();
                modal.phase = UpdatePhase::Error {
                    message: "Update worker stopped unexpectedly.".to_owned(),
                    release,
                };
            }
        }
    }

    pub(super) fn reload_after_game_exit(&mut self) {
        self.refresh_ballistic_binary();
        self.server_bin = resolve_server_binary();
        self.store.refresh();
        self.plugins_tab.invalidate_caches();
        self.plugins_tab.reload_registry_settings(&self.config_dir);
        self.map_catalog.clear();
        self.interface_plugins_cache = (None, Vec::new());
        self.reload_metaserver_host_overrides();
        self.experimental_m3_maps = read_experimental_m3_maps(&self.config_dir);
        if !self.shipped_modified
            && !self.per_map_is_dirty()
            && self.store.exists(&self.state.preset)
            && let Ok(loaded) = self.store.load(&self.state.preset)
        {
            self.prefs = loaded.preferences;
            self.controls = loaded.controls;
            self.per_map_text = loaded.per_map_toml.clone();
            self.saved_per_map_text = loaded.per_map_toml;
            self.per_map_validation = validate_per_map_toml(&self.per_map_text);
        }
    }

    pub(super) fn poll_background_tasks(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.running_rx
            && let Ok(outcome) = rx.try_recv()
        {
            self.running_rx = None;
            let launch_ctx = self.active_launch.take();
            if launch_ctx.as_ref().is_some_and(|lc| lc.game == Game::Tfl) {
                self.tfl_sprite_cache.invalidate();
            }
            self.reload_after_game_exit();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if outcome.success {
                let recent_note = launch_ctx.as_ref().and_then(|lc| {
                    crate::bug_report::find_recent_pending_report(&self.config_dir, lc.started_at)
                        .map(|(_, r)| r.kind)
                });
                self.status_notice = Some(match recent_note {
                    Some(mandrake_common::report::ReportKind::Manual) => {
                        "Bug bundle captured during session — click Report a Bug to review and send."
                            .to_owned()
                    }
                    Some(mandrake_common::report::ReportKind::SimStop) => {
                        "Game stop recorded during session — click Report a Bug to review and send."
                            .to_owned()
                    }
                    _ => format!("{} exited cleanly.", game_short_label(self.state.game)),
                });
                self.launch_error = None;
            } else {
                let summary = crate::bug_report::format_abnormal_exit_summary(&outcome);

                let redaction_ctx = RedactionContext::from_env();
                let launched_game = launch_ctx.as_ref().map_or(self.state.game, |lc| lc.game);
                let preset_label = launch_ctx
                    .as_ref()
                    .map(|lc| lc.preset_label.clone())
                    .unwrap_or_else(|| self.state.preset.display_name());
                let active_toml = launch_ctx
                    .as_ref()
                    .and_then(|lc| std::fs::read_to_string(&lc.conf_path).ok())
                    .or_else(|| self.store.read_raw_toml(&self.state.preset).ok());
                let cli_args = launch_ctx
                    .as_ref()
                    .map(|lc| lc.cli_args.as_slice())
                    .unwrap_or(&[]);
                let started_at = launch_ctx.as_ref().map(|lc| lc.started_at);

                let (source_pending_path, pending_report) = if let Some(since) = started_at
                    && let Some((path, report)) =
                        crate::bug_report::find_recent_pending_report(&self.config_dir, since)
                {
                    let lock = crate::bug_report::running_lock_path(&self.config_dir);
                    if lock.is_file() {
                        let _ = std::fs::remove_file(lock);
                    }
                    (Some(path), report)
                } else {
                    (
                        None,
                        crate::bug_report::synthesize_abnormal_exit_report(
                            &crate::bug_report::AbnormalExitInput {
                                config_dir: &self.config_dir,
                                game: launched_game,
                                preset_label: &preset_label,
                                active_config_toml: active_toml.as_deref(),
                                cli_args,
                                outcome: &outcome,
                                folders: &self.folders,
                                launched_at: started_at,
                            },
                            &redaction_ctx,
                        ),
                    )
                };

                self.launch_error = Some(LaunchErrorBanner {
                    summary,
                    stderr_tail: outcome.stderr_tail,
                    pending_report,
                    source_pending_path,
                });
                self.status_notice = None;
            }
        }

        if let Some(rx) = &self.picker_rx
            && let Ok((game, picked)) = rx.try_recv()
        {
            self.picker_rx = None;
            if let Some(path) = picked {
                let raw = path.to_string_lossy().into_owned();
                self.apply_folder_path(game, &raw);
            }
        }

        if let Some(rx) = &self.controls_import_picker_rx {
            match rx.try_recv() {
                Ok(picked) => {
                    self.controls_import_picker_rx = None;
                    if let Some(path) = picked {
                        self.load_myth2_controls_import_file(path);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.controls_import_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = &self.m3_import_picker_rx {
            match rx.try_recv() {
                Ok(picked) => {
                    self.m3_import_picker_rx = None;
                    if let Some(source_dir) = picked {
                        self.start_m3_mp_asset_import(ctx, source_dir);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.m3_import_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = &self.m3_import_rx {
            match rx.try_recv() {
                Ok(Ok(report)) => {
                    self.m3_import_rx = None;
                    self.refresh_m3_in_m2_status();
                    let mib = report.output_bytes as f64 / (1024.0 * 1024.0);
                    self.error_notice = None;
                    self.status_notice = Some(format!(
                        "Imported Myth III MP assets to {} ({} maps, {:.1} MiB).",
                        report.out_path.display(),
                        report.mesh_count,
                        mib
                    ));
                }
                Ok(Err(err)) => {
                    self.m3_import_rx = None;
                    self.error_notice = Some(err);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.m3_import_rx = None;
                    self.error_notice =
                        Some("Myth III MP asset import worker stopped unexpectedly.".to_owned());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = &self.film_replay_picker_rx {
            match rx.try_recv() {
                Ok((game, picked)) => {
                    self.film_replay_picker_rx = None;
                    if let Some(film_path) = picked {
                        self.launch_replay_film(ctx, game, &film_path);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.film_replay_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = &self.invite_resolve_rx {
            match rx.try_recv() {
                Ok(Ok(resolved_addr)) => {
                    self.invite_resolve_rx = None;
                    self.complete_invite_join(ctx, Game::Myth2, &resolved_addr);
                }
                Ok(Err(err)) => {
                    self.invite_resolve_rx = None;
                    self.set_join_invite_error(err);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.invite_resolve_rx = None;
                    self.set_join_invite_error(
                        "Invite resolution worker stopped unexpectedly.".to_owned(),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let plugins_notice = self
            .plugins_tab
            .poll_background(ctx, self.state.game, &self.folders);
        self.apply_plugins_notice(plugins_notice);
        self.map_catalog.poll(Some(ctx));
        let tfl_dir = self.valid_tfl_dir();
        self.tfl_sprite_cache.ensure_status_checked(
            &self.mandrake_bin,
            tfl_dir.as_deref(),
            Some(ctx),
        );
        let cache_notice =
            self.tfl_sprite_cache
                .poll(&self.mandrake_bin, tfl_dir.as_deref(), Some(ctx));
        self.apply_tfl_cache_notice(cache_notice);
        self.poll_bagrada_events();
        self.poll_update_events();
        self.poll_report_modal_tasks(ctx);
        self.server_process.poll();
        if let Some(rx) = &self.server_films_picker_rx {
            match rx.try_recv() {
                Ok(picked) => {
                    self.server_films_picker_rx = None;
                    if let Some(path) = picked {
                        self.server_config.films_dir = path.to_string_lossy().into_owned();
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.server_films_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    pub(super) fn step_capture_script(&mut self, ctx: &egui::Context) {
        let Some(script) = self.capture.as_mut() else {
            return;
        };

        if let Some(modal) = self.report_modal.as_mut() {
            if let Some(slot) = &script.pending_save {
                let done = slot.lock().ok().and_then(|mut g| g.take());
                if let Some(result) = done {
                    script.pending_save = None;
                    if let Err(e) = result {
                        eprintln!("capture error: {e}");
                    }
                    script.modal_stage += 1;
                    if script.modal_stage >= 2 {
                        self.capture = None;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                    modal.inspect_expanded = true;
                    script.settle_frames = 3;
                }
                ctx.request_repaint();
                return;
            }

            if script.settle_frames > 0 {
                script.settle_frames -= 1;
                ctx.request_repaint();
                return;
            }

            let filename = if script.modal_stage == 0 {
                "report_modal.png"
            } else {
                "report_modal_inspect.png"
            };
            let out_path = script.out_dir.join(filename);
            let slot: CaptureSlot = Arc::new(Mutex::new(None));
            let slot_cb = Arc::clone(&slot);
            let repaint_ctx = ctx.clone();
            let cb = egui::ScreenshotCallback::new(move |image: Arc<egui::ColorImage>| {
                let width = image.resolution()[0] as u32;
                let height = image.resolution()[1] as u32;
                let mut rgba = Vec::with_capacity(image.pixels().len() * 4);
                for p in image.pixels() {
                    rgba.extend_from_slice(&p.to_array());
                }
                let res = write_rgba_png(&out_path, width, height, &rgba);
                if let Ok(mut guard) = slot_cb.lock() {
                    *guard = Some(res);
                }
                repaint_ctx.request_repaint();
            });
            script.pending_save = Some(slot);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            ctx.request_repaint();
            return;
        }

        if let Some(slot) = &script.pending_save {
            let done = slot.lock().ok().and_then(|mut g| g.take());
            if let Some(result) = done {
                script.pending_save = None;
                if let Err(e) = result {
                    eprintln!("capture error: {e}");
                }
                if LauncherTab::ALL[script.tab_index] == LauncherTab::Controls
                    && script.modal_stage == 0
                {
                    script.modal_stage = 1;
                    script.settle_frames = 3;
                    self.open_import_myth2_controls_modal();
                    ctx.request_repaint();
                    return;
                }
                if script.modal_stage == 1 {
                    self.modal = None;
                    script.modal_stage = 0;
                }
                script.tab_index += 1;
                if script.tab_index >= LauncherTab::ALL.len() {
                    self.capture = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                self.active_tab = LauncherTab::ALL[script.tab_index];
                script.settle_frames = 3;
            }
            ctx.request_repaint();
            return;
        }

        let target_tab = LauncherTab::ALL[script.tab_index];
        if self.active_tab != target_tab {
            self.active_tab = target_tab;
            script.settle_frames = 3;
            ctx.request_repaint();
            return;
        }

        if script.settle_frames > 0 {
            script.settle_frames -= 1;
            ctx.request_repaint();
            return;
        }

        let filename = if target_tab == LauncherTab::Controls && script.modal_stage == 1 {
            "06_controls_import_modal.png"
        } else {
            target_tab.capture_filename()
        };
        let out_path = script.out_dir.join(filename);
        let slot: CaptureSlot = Arc::new(Mutex::new(None));
        let slot_cb = Arc::clone(&slot);
        let repaint_ctx = ctx.clone();
        let cb = egui::ScreenshotCallback::new(move |image: Arc<egui::ColorImage>| {
            let width = image.resolution()[0] as u32;
            let height = image.resolution()[1] as u32;
            let mut rgba = Vec::with_capacity(image.pixels().len() * 4);
            for p in image.pixels() {
                rgba.extend_from_slice(&p.to_array());
            }
            let res = write_rgba_png(&out_path, width, height, &rgba);
            if let Ok(mut guard) = slot_cb.lock() {
                *guard = Some(res);
            }
            repaint_ctx.request_repaint();
        });
        script.pending_save = Some(slot);
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
        ctx.request_repaint();
    }
}
