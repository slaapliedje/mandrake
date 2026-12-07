use super::*;

impl BallisticApp {
    pub(super) fn set_game_dir(&mut self, dir: PathBuf) {
        let normalized = normalize_myth3_dir(&dir);
        let validation = validate_myth3_dir(Some(&normalized));
        self.game_dir = Some(normalized.clone());
        self.validation = validation;
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        self.catalog_group_cache = None;
        self.bump_scene_revision();
        self.viewport.invalidate();

        if self.validation.is_valid() {
            match TagCatalog::load(&normalized) {
                Ok(catalog) => {
                    let count = catalog.total_tags();
                    let dups = catalog.find_duplicates().len();
                    self.status_message = format!(
                        "Loaded {count} Myth III tags from {} ({dups} duplicates)",
                        normalized.display()
                    );
                    if !catalog.warnings().is_empty() {
                        self.error_banner = Some(catalog.warnings().join(" | "));
                    } else {
                        self.error_banner = None;
                    }
                    self.catalog = Some(catalog);
                }
                Err(e) => {
                    self.catalog = None;
                    self.error_banner = Some(format!("Failed to load tag catalog: {e}"));
                }
            }
        } else {
            self.catalog = None;
            if let DataDirValidation::Invalid { reason } = &self.validation {
                self.error_banner = Some(format!(
                    "Invalid Myth III folder ({}): {reason}",
                    normalized.display()
                ));
            }
        }
    }

    pub(super) fn reload_catalog(&mut self, ctx: &egui::Context) {
        if let Some(dir) = self.game_dir.clone() {
            self.set_game_dir(dir);
            self.refresh_all_open_tabs(ctx);
        }
    }

    pub(super) fn open_plugin_path(&mut self, path: &Path) {
        match PluginProject::open_file(path) {
            Ok(proj) => {
                let count = proj.tags.len();
                self.status_message = format!(
                    "Opened plugin '{}' ({count} tags) from {}",
                    proj.name,
                    path.display()
                );
                self.project = proj;
                self.selected_project_tag = None;
                self.error_banner = None;
                self.bump_scene_revision();
            }
            Err(e) => {
                self.error_banner = Some(format!("Open failed: {e}"));
            }
        }
    }

    pub(super) fn request_guarded_action(&mut self, action: PendingAction, ctx: &egui::Context) {
        if self.project.dirty {
            self.modal = Some(ModalDialog::UnsavedChanges { pending: action });
        } else {
            self.execute_pending_action(action, ctx);
        }
    }

    pub(super) fn execute_pending_action(&mut self, action: PendingAction, ctx: &egui::Context) {
        match action {
            PendingAction::NewPlugin => {
                self.project = PluginProject::new_empty();
                self.selected_project_tag = None;
                self.refresh_all_open_tabs(ctx);
                self.status_message = "Created new untitled plugin project".to_owned();
            }
            PendingAction::OpenPlugin => {
                let start = self
                    .project
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf)
                    .or_else(|| self.game_dir.as_ref().map(|d| d.join("plugins")));
                self.spawn_picker(ctx, move || {
                    PickerRequest::OpenPlugin(pick_open_file(
                        "Open Myth III Plugin (.tag)",
                        start.as_deref(),
                        "Myth III Plugin",
                        "tag",
                    ))
                });
            }
            PendingAction::BuildFromLocal => {
                let Some(dir) = self.game_dir.clone() else {
                    self.error_banner =
                        Some("Select a valid Myth III data folder first".to_owned());
                    return;
                };
                match PluginProject::build_from_local(&dir) {
                    Ok(proj) => {
                        let count = proj.tags.len();
                        self.project = proj;
                        self.selected_project_tag = None;
                        self.refresh_all_open_tabs(ctx);
                        self.error_banner = None;
                        self.status_message = format!(
                            "Imported {count} loose tags from local/ into a new plugin project"
                        );
                    }
                    Err(e) => {
                        self.error_banner = Some(format!("Build from local/ failed: {e}"));
                    }
                }
            }
            PendingAction::RevertPlugin => match self.project.revert() {
                Ok(()) => {
                    self.selected_project_tag = None;
                    self.refresh_all_open_tabs(ctx);
                    self.error_banner = None;
                    self.status_message = "Reverted plugin project".to_owned();
                }
                Err(e) => {
                    self.error_banner = Some(format!("Revert failed: {e}"));
                }
            },
            PendingAction::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    pub(super) fn trigger_save(&mut self, ctx: &egui::Context, after: Option<PendingAction>) {
        if self.project.path.is_some() {
            match self.project.save() {
                Ok(path) => {
                    self.error_banner = None;
                    self.status_message = format!("Saved plugin to {}", path.display());
                    if let Some(next) = after {
                        self.execute_pending_action(next, ctx);
                    }
                }
                Err(e) => {
                    self.error_banner = Some(format!("Save failed: {e}"));
                }
            }
        } else {
            self.trigger_save_as(ctx, after);
        }
    }

    pub(super) fn trigger_save_as(&mut self, ctx: &egui::Context, after: Option<PendingAction>) {
        let start = self
            .project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.game_dir.as_ref().map(|d| d.join("plugins")));
        let default_name = self
            .project
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let stem: String = self
                    .project
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                if stem.is_empty() {
                    "custom_plugin.tag".to_owned()
                } else {
                    format!("{stem}.tag")
                }
            });
        self.spawn_picker(ctx, move || {
            let picked = pick_save_file(
                "Save Myth III Plugin (.tag)",
                start.as_deref(),
                &default_name,
                "Myth III Plugin",
                "tag",
            );
            PickerRequest::SavePlugin {
                path: picked,
                after,
            }
        });
    }

    pub(super) fn trigger_pick_folder(&mut self, ctx: &egui::Context) {
        let start = self.game_dir.clone();
        self.spawn_picker(ctx, move || {
            PickerRequest::Myth3Folder(pick_folder(
                "Select Myth III: The Wolf Age Data Folder",
                start.as_deref(),
            ))
        });
    }

    pub(super) fn spawn_picker<F>(&mut self, ctx: &egui::Context, job: F)
    where
        F: FnOnce() -> PickerRequest + Send + 'static,
    {
        if self.picker_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        self.picker_rx = Some(rx);
        std::thread::spawn(move || {
            let result = job();
            let _ = tx.send(result);
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn open_or_focus_tab(&mut self, ctx: &egui::Context, key: TagKey) {
        if let Some(idx) = self.open_tabs.iter().position(|t| t.key == key) {
            self.active_tab = Some(idx);
            self.refresh_tab(ctx, idx);
            return;
        }
        match self.build_tab(ctx, key) {
            Ok(tab) => {
                self.open_tabs.push(tab);
                self.active_tab = Some(self.open_tabs.len() - 1);
            }
            Err(e) => {
                self.error_banner = Some(format!("Cannot inspect tag {key}: {e}"));
            }
        }
    }

    pub(super) fn build_tab(&self, ctx: &egui::Context, key: TagKey) -> anyhow::Result<OpenTab> {
        let (origin, header, data) = self.project.resolve_tag(self.catalog.as_ref(), key)?;
        let inspection = inspect_tag(key.group, &data);
        let mut textures = Vec::with_capacity(inspection.previews.len());
        for (i, preview) in inspection.previews.iter().enumerate() {
            let color_image = ColorImage::from_rgba_unmultiplied(
                [preview.width as usize, preview.height as usize],
                &preview.rgba,
            );
            let handle = ctx.load_texture(
                format!("ballistic_preview_{}_{}_{i}", key.group, key.id),
                color_image,
                TextureOptions::LINEAR,
            );
            textures.push((preview.label.clone(), handle));
        }
        Ok(OpenTab {
            key,
            name: header.name_as_str().into_owned(),
            origin,
            byte_len: data.len(),
            version: header.version,
            inspection,
            textures,
        })
    }

    pub(super) fn refresh_tab(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(key) = self.open_tabs.get(idx).map(|t| t.key) else {
            return;
        };
        if let Ok(rebuilt) = self.build_tab(ctx, key) {
            self.open_tabs[idx] = rebuilt;
        }
    }

    pub(super) fn refresh_all_open_tabs(&mut self, ctx: &egui::Context) {
        self.bump_scene_revision();
        self.mesh_sessions.clear();
        self.tag_editors.clear();
        let keys: Vec<TagKey> = self.open_tabs.iter().map(|t| t.key).collect();
        let mut rebuilt = Vec::with_capacity(keys.len());
        for key in keys {
            if let Ok(tab) = self.build_tab(ctx, key) {
                rebuilt.push(tab);
            }
        }
        self.open_tabs = rebuilt;
        if let Some(active) = self.active_tab {
            if self.open_tabs.is_empty() {
                self.active_tab = None;
            } else if active >= self.open_tabs.len() {
                self.active_tab = Some(self.open_tabs.len() - 1);
            }
        }
    }

    pub(super) fn current_selected_tag(&self) -> Option<TagKey> {
        self.active_tab
            .and_then(|i| self.open_tabs.get(i))
            .map(|t| t.key)
            .or(self.selected_project_tag)
            .or(self.selected_catalog_tag)
    }

    pub(super) fn current_selected_mesh(&self) -> Option<FourCC> {
        if let Some(key) = self.current_selected_tag()
            && key.group == FourCC(*b"mesh")
        {
            return Some(key.id);
        }
        self.project
            .tags
            .iter()
            .find(|t| t.header.tag_type == FourCC(*b"mesh"))
            .map(|t| t.header.tag_id)
    }

    pub(super) fn copy_tag_to_project(&mut self, ctx: &egui::Context, key: TagKey) {
        let Some(catalog) = self.catalog.as_ref() else {
            self.error_banner = Some("No Myth III catalog loaded".to_owned());
            return;
        };
        match self.project.copy_from_catalog(catalog, key) {
            Ok(true) => {
                self.selected_project_tag = Some(key);
                self.open_or_focus_tab(ctx, key);
                self.mark_all_mesh_lints_dirty();
                self.error_banner = None;
                self.status_message = format!("Copied {key} into active plugin");
            }
            Ok(false) => {
                self.selected_project_tag = Some(key);
                self.open_or_focus_tab(ctx, key);
                self.status_message = format!("Tag {key} is already in the active plugin");
            }
            Err(e) => {
                self.error_banner = Some(format!("Copy failed: {e}"));
            }
        }
    }

    pub(super) fn open_duplicate_modal(&mut self, source: TagKey) {
        let source_name = self
            .project
            .get_tag(source)
            .map(|t| t.header.name_as_str().into_owned())
            .or_else(|| {
                self.catalog
                    .as_ref()
                    .and_then(|c| c.get(source))
                    .map(|e| e.name.clone())
            })
            .unwrap_or_else(|| source.id.to_string());
        self.modal = Some(ModalDialog::DuplicateTag {
            source,
            source_name: source_name.clone(),
            id_input: source.id.to_string(),
            name_input: format!("{source_name} Copy"),
            error: None,
        });
    }

    pub(super) fn open_tag_info_modal(&mut self, key: TagKey) {
        let Some(tag) = self.project.get_tag(key) else {
            self.error_banner = Some(
                "Tag Info only edits tags inside the active plugin. Copy the tag first.".to_owned(),
            );
            return;
        };
        self.modal = Some(ModalDialog::TagInfo {
            original: key,
            id_input: key.id.to_string(),
            name_input: tag.header.name_as_str().into_owned(),
            error: None,
        });
    }

    pub(super) fn open_plugin_properties_modal(&mut self) {
        let entries = self
            .project
            .entry_tags
            .iter()
            .map(|e| EditableEntryRow {
                tag_id: e.tag_id.to_string(),
                team_count: i32::from_be_bytes([
                    e.reserved1[0],
                    e.reserved1[1],
                    e.reserved1[2],
                    e.reserved1[3],
                ]),
                internal_name: e.internal_name_as_str().into_owned(),
                display_name: m3_entry_tag_display_name(e),
            })
            .collect();
        self.modal = Some(ModalDialog::PluginProperties {
            name_input: self.project.name.clone(),
            url_input: self.project.url.clone(),
            entries,
            error: None,
        });
    }

    pub(super) fn run_collect_dependencies(&mut self, ctx: &egui::Context) {
        let Some(catalog) = self.catalog.as_ref() else {
            self.error_banner = Some("Load a Myth III data folder first".to_owned());
            return;
        };
        match self.project.collect_dependencies(catalog, None) {
            Ok(summary) => {
                self.error_banner = None;
                self.status_message = format!(
                    "Collected {} new dependencies ({} already in plugin)",
                    summary.added.len(),
                    summary.already_present
                );
                self.refresh_all_open_tabs(ctx);
                self.modal = Some(ModalDialog::DependencySummary(summary));
            }
            Err(e) => {
                self.error_banner = Some(format!("Dependency collection failed: {e}"));
            }
        }
    }

    pub(super) fn launch_test_in_mandrake(&mut self, ctx: &egui::Context, mesh_id: Option<FourCC>) {
        if self.running.is_some() {
            return;
        }
        let Some(game_dir) = self.game_dir.clone() else {
            self.error_banner = Some("Select a valid Myth III data folder first".to_owned());
            return;
        };
        if !self.validation.is_valid() {
            self.error_banner = Some("Myth III data folder is invalid".to_owned());
            return;
        }
        let staged = match prepare_plugin_for_launch(&mut self.project, &game_dir) {
            Ok(s) => s,
            Err(e) => {
                self.error_banner = Some(format!("Failed to stage plugin for test launch: {e}"));
                return;
            }
        };
        let include_local = matches!(
            self.validation,
            DataDirValidation::Valid {
                has_local: true,
                ..
            }
        );
        let cmd = build_test_command(&TestLaunchSpec {
            binary: self.mandrake_bin.clone(),
            game_dir,
            plugin_name: staged.plugin_name,
            mesh_id,
            include_local,
        });
        let display = cmd.display_command();
        self.error_banner = None;
        self.launch_error_detail = None;
        self.status_message = format!("Launching Mandrake: {display}");

        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        self.running = Some(RunningMandrake {
            rx,
            command_display: display,
            temp_plugin: staged.temp_file,
        });

        std::thread::spawn(move || {
            let outcome = run_mandrake_blocking(&cmd);
            let _ = tx.send(outcome);
            repaint_ctx.request_repaint();
        });
    }

    pub(super) fn poll_background_tasks(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.picker_rx.take() {
            match rx.try_recv() {
                Ok(PickerRequest::Myth3Folder(Some(dir))) => {
                    self.set_game_dir(dir);
                    self.refresh_all_open_tabs(ctx);
                }
                Ok(PickerRequest::OpenPlugin(Some(path))) => {
                    self.open_plugin_path(&path);
                    self.refresh_all_open_tabs(ctx);
                }
                Ok(PickerRequest::SavePlugin {
                    path: Some(path),
                    after,
                }) => match self.project.save_as(&path) {
                    Ok(()) => {
                        self.error_banner = None;
                        self.status_message = format!("Saved plugin to {}", path.display());
                        if let Some(next) = after {
                            self.execute_pending_action(next, ctx);
                        }
                    }
                    Err(e) => {
                        self.error_banner = Some(format!("Save failed: {e}"));
                    }
                },
                Ok(PickerRequest::ImportMapActions {
                    mesh_key,
                    path: Some(path),
                }) => match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                            session.script_text = text;
                            session.script_dirty = true;
                            session.validate_script();
                            if !session.is_map_actions_open() {
                                session.open_map_actions_docked();
                            }
                            match session.apply_script_to_mesh() {
                                Ok(scope) => {
                                    session.ensure_selected_action_valid();
                                    let count = session.script_action_count;
                                    self.persist_and_sync_mesh(
                                        ctx,
                                        mesh_key,
                                        scope,
                                        format!(
                                            "Imported {count} map action(s) from {}",
                                            path.display()
                                        ),
                                    );
                                }
                                Err(err) => {
                                    self.error_banner = Some(format!(
                                        "Imported script from {} has compile errors: {err}",
                                        path.display()
                                    ));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.error_banner =
                            Some(format!("Failed to read script {}: {e}", path.display()));
                    }
                },
                Ok(PickerRequest::ExportMapActions {
                    mesh_key,
                    path: Some(path),
                }) => {
                    if let Some(session) = self.mesh_sessions.get(&mesh_key) {
                        let content = if session.script_dirty {
                            session.script_text.clone()
                        } else {
                            crate::map_script::decompile_map_actions(&session.editable.map_actions)
                        };
                        match mandrake_common::desktop::write_replacing(&path, &content) {
                            Ok(()) => {
                                self.error_banner = None;
                                self.status_message =
                                    format!("Exported map actions to {}", path.display());
                            }
                            Err(e) => {
                                self.error_banner = Some(format!(
                                    "Failed to export script {}: {e}",
                                    path.display()
                                ));
                            }
                        }
                    }
                }
                Ok(PickerRequest::ModalImage {
                    target,
                    path: Some(path),
                }) => {
                    if let Some(modal) = self.modal.as_mut() {
                        match (modal, target) {
                            (
                                ModalDialog::ImportColormap {
                                    path: slot, error, ..
                                },
                                ImageModalPickTarget::Colormap,
                            )
                            | (
                                ModalDialog::ImportDisplacement {
                                    path: slot, error, ..
                                },
                                ImageModalPickTarget::Displacement,
                            )
                            | (
                                ModalDialog::ImportTerrainType {
                                    path: slot, error, ..
                                },
                                ImageModalPickTarget::TerrainType,
                            )
                            | (
                                ModalDialog::ImportMediaMap {
                                    path: slot, error, ..
                                },
                                ImageModalPickTarget::MediaMap,
                            )
                            | (
                                ModalDialog::MergeTxstRgbAlpha {
                                    rgb_path: slot,
                                    error,
                                    ..
                                },
                                ImageModalPickTarget::MergeRgb,
                            )
                            | (
                                ModalDialog::MergeTxstRgbAlpha {
                                    alpha_path: slot,
                                    error,
                                    ..
                                },
                                ImageModalPickTarget::MergeAlpha,
                            ) => {
                                *slot = Some(path);
                                *error = None;
                            }
                            _ => {}
                        }
                    }
                }
                Ok(PickerRequest::TxstImportLayer {
                    txst_key,
                    stack_idx,
                    layer_idx,
                    path: Some(path),
                }) => match load_image_from_path(&path) {
                    Ok(img) => {
                        if let Some(TagEditorSession::Txst(state)) =
                            self.tag_editors.get_mut(&txst_key)
                            && let Some(stack) = state.txst.stacks.get_mut(stack_idx)
                            && let Some(tex) = stack.textures.get_mut(layer_idx)
                        {
                            let force_luma = matches!(
                                tex.format,
                                mandrake_tag::m3::TxstFormat::Raw8
                                    | mandrake_tag::m3::TxstFormat::Jpeg8
                            );
                            let quality = state
                                .recompress_use_jpeg
                                .then_some(state.recompress_quality);
                            match txst_encode_from_image(&img, quality, force_luma) {
                                Ok(mut encoded) => {
                                    encoded.flags = tex.flags;
                                    encoded.metadata = tex.metadata;
                                    *tex = encoded;
                                    state.dirty = true;
                                    state.bump_revision();
                                    self.error_banner = None;
                                    self.status_message = format!(
                                        "Imported {}x{} image from {} into stack {stack_idx} layer {layer_idx}",
                                        img.width,
                                        img.height,
                                        path.display()
                                    );
                                }
                                Err(e) => {
                                    self.error_banner =
                                        Some(format!("Failed to encode imported texture: {e}"));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.error_banner = Some(format!("Failed to load image: {e}"));
                    }
                },
                Ok(PickerRequest::TxstExportLayer {
                    txst_key,
                    stack_idx,
                    layer_idx,
                    path: Some(path),
                }) => {
                    if let Some(TagEditorSession::Txst(state)) = self.tag_editors.get(&txst_key)
                        && let Some(tex) = state
                            .txst
                            .stacks
                            .get(stack_idx)
                            .and_then(|s| s.textures.get(layer_idx))
                    {
                        match tex
                            .decode_rgba()
                            .map_err(anyhow::Error::from)
                            .and_then(|rgba| {
                                save_rgba_png(
                                    &path,
                                    u32::from(tex.width),
                                    u32::from(tex.height),
                                    &rgba,
                                )
                            }) {
                            Ok(()) => {
                                self.error_banner = None;
                                self.status_message =
                                    format!("Exported texture layer to {}", path.display());
                            }
                            Err(e) => {
                                self.error_banner = Some(format!("Export failed: {e}"));
                            }
                        }
                    }
                }
                Ok(PickerRequest::TxstSplitRgba {
                    txst_key,
                    stack_idx,
                    layer_idx,
                    rgb_path: Some(rgb_path),
                }) => {
                    if let Some(TagEditorSession::Txst(state)) = self.tag_editors.get(&txst_key)
                        && let Some(tex) = state
                            .txst
                            .stacks
                            .get(stack_idx)
                            .and_then(|s| s.textures.get(layer_idx))
                    {
                        let stem = rgb_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("texture");
                        let alpha_path = rgb_path.with_file_name(format!("{stem}_alpha.png"));
                        match txst_split_rgba(tex).and_then(|(rgb, alpha)| {
                            save_rgb_png(
                                &rgb_path,
                                u32::from(tex.width),
                                u32::from(tex.height),
                                &rgb,
                            )?;
                            save_luma_png(
                                &alpha_path,
                                u32::from(tex.width),
                                u32::from(tex.height),
                                &alpha,
                            )
                        }) {
                            Ok(()) => {
                                self.error_banner = None;
                                self.status_message = format!(
                                    "Split RGBA to {} and {}",
                                    rgb_path.display(),
                                    alpha_path.display()
                                );
                            }
                            Err(e) => {
                                self.error_banner = Some(format!("Split RGBA failed: {e}"));
                            }
                        }
                    }
                }
                Ok(PickerRequest::GrspPickMask {
                    grsp_key,
                    slot_idx,
                    path: Some(path),
                }) => match load_luma_from_path(&path) {
                    Ok((w, h, luma)) => {
                        let res = (|| -> anyhow::Result<()> {
                            let w16 = u16::try_from(w)
                                .map_err(|_| anyhow::anyhow!("Mask width {w} exceeds 65535"))?;
                            let h16 = u16::try_from(h)
                                .map_err(|_| anyhow::anyhow!("Mask height {h} exceeds 65535"))?;
                            let fname = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("mask.png")
                                .to_owned();
                            if let Some(TagEditorSession::Grsp(state)) =
                                self.tag_editors.get_mut(&grsp_key)
                            {
                                state.set_slot_mask_luma(slot_idx, w16, h16, &luma, fname)?;
                            }
                            Ok(())
                        })();
                        match res {
                            Ok(()) => {
                                self.error_banner = None;
                                self.status_message = format!(
                                    "Loaded {}x{} density mask into slot {}",
                                    w,
                                    h,
                                    slot_idx + 1
                                );
                            }
                            Err(e) => {
                                self.error_banner = Some(format!("Mask import failed: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        self.error_banner = Some(format!("Failed to load mask image: {e}"));
                    }
                },
                Ok(PickerRequest::ExportBakedLightmap {
                    mesh_key,
                    path: Some(path),
                }) => {
                    let baked = self
                        .mesh_sessions
                        .get(&mesh_key)
                        .and_then(|s| {
                            if s.last_baked_lightmap_options == Some(s.lightmap_options) {
                                s.last_baked_lightmap.clone()
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| "no fresh baked lightmap".to_owned())
                        .or_else(|_| self.compute_baked_lightmap(mesh_key));
                    match baked.and_then(|lm| lm.export_png(&path).map_err(|e| e.to_string())) {
                        Ok(()) => {
                            self.error_banner = None;
                            self.status_message =
                                format!("Exported baked lightmap PNG to {}", path.display());
                        }
                        Err(e) => {
                            self.error_banner = Some(format!("Failed to export lightmap PNG: {e}"));
                        }
                    }
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => {
                    self.picker_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }

        if let Some(running) = self.running.take() {
            match running.rx.try_recv() {
                Ok(outcome) => {
                    if let Some(temp) = running.temp_plugin {
                        let _ = std::fs::remove_file(temp);
                    }
                    if outcome.success {
                        self.status_message = "Mandrake exited cleanly".to_owned();
                    } else if let Some(spawn_err) = outcome.spawn_error {
                        self.error_banner = Some(spawn_err);
                        self.launch_error_detail = Some(running.command_display);
                    } else {
                        let code = outcome
                            .exit_code
                            .map_or_else(|| "signal".to_owned(), |c| c.to_string());
                        self.error_banner = Some(format!("Mandrake exited with code {code}"));
                        self.launch_error_detail = if outcome.stderr_tail.is_empty() {
                            Some(running.command_display)
                        } else {
                            Some(format!(
                                "{}\n\n{}",
                                running.command_display, outcome.stderr_tail
                            ))
                        };
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.running = Some(running);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(temp) = running.temp_plugin {
                        let _ = std::fs::remove_file(temp);
                    }
                }
            }
        }

        if let Some(job) = self.lightmap_bake.take() {
            match job.rx.try_recv() {
                Ok(outcome) => self.apply_lightmap_bake_outcome(ctx, outcome),
                Err(mpsc::TryRecvError::Empty) => {
                    self.lightmap_bake = Some(job);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error_banner =
                        Some("Lightmap bake worker stopped unexpectedly".to_owned());
                }
            }
        }
    }

    pub(super) fn delete_project_tag(&mut self, ctx: &egui::Context, key: TagKey) {
        if self.project.delete_tag(key) {
            if self.selected_project_tag == Some(key) {
                self.selected_project_tag = None;
            }
            self.status_message = format!("Deleted {key} from active plugin");
            self.refresh_all_open_tabs(ctx);
        }
    }
}
