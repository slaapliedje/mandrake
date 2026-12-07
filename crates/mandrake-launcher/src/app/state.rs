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
        ctx.set_theme(theme.to_egui_preference());
        self.save_launcher_state();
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
        })?;
        Ok(cmd.display_command())
    }

    pub(super) fn can_play(&self) -> Result<(), String> {
        if self.running_rx.is_some() {
            return Err("Mandrake is already running".to_owned());
        }
        if self.state.game == Game::Tfl && self.tfl_sprite_cache.is_busy() {
            return Err(
                "Wait for the TFL sprite cache operation to finish or cancel it first.".to_owned(),
            );
        }
        match self.folders.validation(self.state.game) {
            FolderValidation::Valid { .. } => {}
            FolderValidation::Unconfigured => {
                return Err(format!(
                    "Configure your {} data folder in Games & Folders before playing.",
                    game_label(self.state.game)
                ));
            }
            FolderValidation::Invalid { hint } => {
                return Err(format!(
                    "{} folder is invalid ({hint}). Fix it in Games & Folders before playing.",
                    game_short_label(self.state.game)
                ));
            }
        }
        if self.shipped_modified {
            return Err(
                "Shipped preset has unsaved edits. Save as a custom preset or discard changes first."
                    .to_owned(),
            );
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

    pub(super) fn trigger_play(&mut self, ctx: &egui::Context) {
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

    pub(super) fn poll_background_tasks(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.running_rx
            && let Ok(outcome) = rx.try_recv()
        {
            self.running_rx = None;
            let launch_ctx = self.active_launch.take();
            if launch_ctx.as_ref().is_some_and(|lc| lc.game == Game::Tfl) {
                self.tfl_sprite_cache.invalidate();
            }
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
                let summary = if let Some(err) = &outcome.spawn_error {
                    err.clone()
                } else if let Some(sig) = outcome.signal {
                    format!("Mandrake terminated unexpectedly (signal {sig}).")
                } else if let Some(code) = outcome.exit_code {
                    format!("Mandrake exited with non-zero status (exit code {code}).")
                } else {
                    "Mandrake terminated unexpectedly.".to_owned()
                };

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

        let plugins_notice = self
            .plugins_tab
            .poll_background(ctx, self.state.game, &self.folders);
        self.apply_plugins_notice(plugins_notice);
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
        self.poll_report_modal_tasks(ctx);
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

        let out_path = script.out_dir.join(target_tab.capture_filename());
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
