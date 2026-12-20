use super::*;

impl BallisticApp {
    pub(super) fn active_mesh_tab_info(&self) -> Option<(TagKey, bool)> {
        let tab = self.active_tab.and_then(|i| self.open_tabs.get(i))?;
        if tab.key.group != FourCC(*b"mesh") {
            return None;
        }
        Some((tab.key, tab.origin.is_read_only()))
    }

    pub(super) fn active_tag_editor_tab_info(&self) -> Option<(TagKey, bool)> {
        let tab = self.active_tab.and_then(|i| self.open_tabs.get(i))?;
        if tab.key.group == FourCC(*b"mesh") || !self.tag_editors.contains_key(&tab.key) {
            return None;
        }
        Some((tab.key, tab.origin.is_read_only()))
    }

    pub fn tag_editor(&self, key: TagKey) -> Option<&TagEditorSession> {
        self.tag_editors.get(&key)
    }

    pub fn tag_editor_mut(&mut self, key: TagKey) -> Option<&mut TagEditorSession> {
        self.tag_editors.get_mut(&key)
    }

    pub fn apply_tag_editor(&mut self, ctx: &egui::Context, key: TagKey) -> bool {
        let Some(editor) = self.tag_editors.get(&key) else {
            return false;
        };
        let bytes = match editor.serialize_bytes() {
            Ok(bytes) => bytes,
            Err(e) => {
                self.error_banner = Some(format!("Failed to serialize {key}: {e}"));
                return false;
            }
        };
        self.process_tag_editor_actions(
            ctx,
            key,
            vec![TagEditorAction::Apply {
                bytes,
                status: format!("Saved {} {key}", key.group),
            }],
        );
        self.error_banner.is_none()
    }

    pub(super) fn ensure_mesh_session(&mut self, key: TagKey) -> bool {
        if self.mesh_sessions.contains_key(&key) {
            return true;
        }
        match self.project.resolve_tag(self.catalog.as_ref(), key) {
            Ok((_, _, bytes)) => match MeshEditorSession::from_bytes(&bytes) {
                Ok(session) => {
                    self.mesh_sessions.insert(key, session);
                    true
                }
                Err(e) => {
                    self.error_banner = Some(format!("Failed to parse editable mesh {key}: {e}"));
                    false
                }
            },
            Err(e) => {
                self.error_banner = Some(format!("Failed to resolve mesh {key}: {e}"));
                false
            }
        }
    }

    pub(super) fn ensure_tag_editor(&mut self, key: TagKey) -> bool {
        if self.tag_editors.contains_key(&key) {
            return true;
        }
        if !TagEditorSession::supports_group(key.group) {
            return false;
        }
        match self.project.resolve_tag(self.catalog.as_ref(), key) {
            Ok((_, _, bytes)) => match TagEditorSession::from_bytes(key.group, &bytes) {
                Ok(Some(editor)) => {
                    self.tag_editors.insert(key, editor);
                    true
                }
                Ok(None) => false,
                Err(e) => {
                    self.error_banner = Some(format!("Failed to parse {key} for editing: {e}"));
                    false
                }
            },
            Err(e) => {
                self.error_banner = Some(format!("Failed to resolve {key}: {e}"));
                false
            }
        }
    }

    pub(super) fn process_tag_editor_actions(
        &mut self,
        ctx: &egui::Context,
        key: TagKey,
        actions: Vec<TagEditorAction>,
    ) {
        for action in actions {
            match action {
                TagEditorAction::CopyToPlugin => {
                    self.copy_tag_to_project(ctx, key);
                }
                TagEditorAction::Revert => {
                    self.tag_editors.remove(&key);
                    self.ensure_tag_editor(key);
                    self.status_message = format!("Reverted edits to {key}");
                }
                TagEditorAction::Apply { bytes, status } => {
                    let byte_len = bytes.len();
                    if !self.project.replace_tag_data(key, bytes.clone()) {
                        self.error_banner = Some(
                            "Tag is not in the active plugin. Copy it to the active plugin first."
                                .to_owned(),
                        );
                        continue;
                    }
                    if let Some(editor) = self.tag_editors.get_mut(&key) {
                        editor.mark_clean();
                    }
                    if let Some(tab_idx) = self.open_tabs.iter().position(|t| t.key == key)
                        && let Some(tag) = self.project.get_tag(key)
                    {
                        self.open_tabs[tab_idx].byte_len = byte_len;
                        self.open_tabs[tab_idx].inspection = inspect_tag(key.group, &tag.data);
                    }
                    self.bump_scene_revision();
                    self.mark_all_mesh_lints_dirty();
                    if key.group == FourCC(*b"txst") {
                        self.invalidate_colormap_caches_for_txst(key.id);
                    }
                    if matches!(&key.group.0, b"glli" | b"loli" | b"scen" | b"skmd") {
                        for session in self.mesh_sessions.values_mut() {
                            session.invalidate_baked_lightmap();
                        }
                    }
                    let project = &self.project;
                    let catalog = self.catalog.as_ref();
                    let _ = self.viewport.sync_live_tag_edit(
                        key,
                        &bytes,
                        || project.effective_archive(catalog),
                        self.game_dir.as_deref(),
                    );
                    self.error_banner = None;
                    self.status_message = status;
                    ctx.request_repaint();
                }
                TagEditorAction::GrspPickMask { slot_idx } => {
                    let start = self
                        .project
                        .path
                        .as_deref()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf);
                    self.spawn_picker(ctx, move || PickerRequest::GrspPickMask {
                        grsp_key: key,
                        slot_idx,
                        path: pick_open_image_file(
                            "Select Ground Sprite Density Mask",
                            start.as_deref(),
                        ),
                    });
                }
                TagEditorAction::Txst(tx_act) => match tx_act {
                    TxstUiAction::ImportReplaceLayer {
                        stack_idx,
                        layer_idx,
                    } => {
                        let start = self
                            .project
                            .path
                            .as_deref()
                            .and_then(Path::parent)
                            .map(Path::to_path_buf);
                        self.spawn_picker(ctx, move || PickerRequest::TxstImportLayer {
                            txst_key: key,
                            stack_idx,
                            layer_idx,
                            path: pick_open_image_file(
                                "Import Texture Layer (PNG/JPEG)",
                                start.as_deref(),
                            ),
                        });
                    }
                    TxstUiAction::ExportLayerPng {
                        stack_idx,
                        layer_idx,
                    } => {
                        let start = self
                            .project
                            .path
                            .as_deref()
                            .and_then(Path::parent)
                            .map(Path::to_path_buf);
                        let default_name = format!("{}_{}_{}.png", key.id, stack_idx, layer_idx);
                        self.spawn_picker(ctx, move || PickerRequest::TxstExportLayer {
                            txst_key: key,
                            stack_idx,
                            layer_idx,
                            path: pick_save_file(
                                "Export Texture Layer as PNG",
                                start.as_deref(),
                                &default_name,
                                "PNG Image",
                                "png",
                            ),
                        });
                    }
                    TxstUiAction::SplitRgbaPng {
                        stack_idx,
                        layer_idx,
                    } => {
                        let start = self
                            .project
                            .path
                            .as_deref()
                            .and_then(Path::parent)
                            .map(Path::to_path_buf);
                        let default_name =
                            format!("{}_{}_{}_rgb.png", key.id, stack_idx, layer_idx);
                        self.spawn_picker(ctx, move || PickerRequest::TxstSplitRgba {
                            txst_key: key,
                            stack_idx,
                            layer_idx,
                            rgb_path: pick_save_file(
                                "Save Split RGB PNG (Alpha saved alongside)",
                                start.as_deref(),
                                &default_name,
                                "PNG Image",
                                "png",
                            ),
                        });
                    }
                    TxstUiAction::MergeRgbAlpha {
                        stack_idx,
                        layer_idx,
                    } => {
                        self.modal = Some(ModalDialog::MergeTxstRgbAlpha {
                            txst_key: key,
                            stack_idx,
                            layer_idx,
                            rgb_path: None,
                            alpha_path: None,
                            use_jpeg: true,
                            quality: 85,
                            error: None,
                        });
                    }
                    TxstUiAction::OpenCollapseDetailDialog => {
                        self.open_collapse_detail_modal(Some(key.id));
                    }
                    TxstUiAction::Apply { .. }
                    | TxstUiAction::Revert
                    | TxstUiAction::CopyToPlugin
                    | TxstUiAction::Error(_) => {}
                },
                TagEditorAction::Error(err) => {
                    self.error_banner = Some(err);
                }
            }
        }
    }

    pub(super) fn open_mesh_header_modal(&mut self, mesh_key: TagKey) {
        if self.ensure_mesh_session(mesh_key)
            && let Some(session) = self.mesh_sessions.get(&mesh_key)
        {
            self.modal = Some(ModalDialog::MeshHeader(Box::new(
                MeshHeaderModalState::new(mesh_key, &session.editable),
            )));
        }
    }

    pub(super) fn open_collapse_detail_modal(&mut self, default_terrain: Option<FourCC>) {
        let active_mesh_tags = self.active_mesh_tab_info().and_then(|(key, _)| {
            self.mesh_sessions.get(&key).map(|s| {
                (
                    s.editable.header.terrain_txst,
                    s.editable.header.detail_txst,
                )
            })
        });
        let terrain_id = default_terrain.or_else(|| active_mesh_tags.and_then(|(t, _)| t));
        let detail_id = active_mesh_tags.and_then(|(_, d)| d);
        let output_id = terrain_id
            .map(|id| {
                let mut arr = id.0;
                arr[0] = b'c';
                FourCC(arr).to_string()
            })
            .unwrap_or_else(|| "cdet".to_owned());
        self.modal = Some(ModalDialog::CollapseTerrainDetail {
            terrain_id,
            detail_id,
            output_id,
            output_name: "Collapsed Terrain Detail".to_owned(),
            quality: 85,
            error: None,
        });
    }

    pub(super) fn trigger_modal_image_pick(
        &mut self,
        ctx: &egui::Context,
        target: ImageModalPickTarget,
        title: &'static str,
    ) {
        let start = self
            .project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        self.spawn_picker(ctx, move || PickerRequest::ModalImage {
            target,
            path: pick_open_image_file(title, start.as_deref()),
        });
    }

    pub(super) fn persist_and_sync_mesh(
        &mut self,
        ctx: &egui::Context,
        key: TagKey,
        scope: MeshSyncScope,
        status: String,
    ) {
        let serialized = match self.mesh_sessions.get(&key) {
            Some(session) => match session.editable.to_bytes() {
                Ok(b) => b,
                Err(e) => {
                    self.error_banner = Some(format!("Failed to serialize mesh {key}: {e}"));
                    return;
                }
            },
            None => return,
        };
        let byte_len = serialized.len();
        if !self.project.replace_tag_data(key, serialized) {
            self.error_banner = Some(
                "Mesh is not in the active plugin. Click 'Copy Mesh to Active Plugin to Edit' first."
                    .to_owned(),
            );
            return;
        }
        if let Some(session) = self.mesh_sessions.get_mut(&key) {
            session.mark_lint_dirty();
            if scope.terrain || scope.markers || scope.lightmap {
                session.invalidate_baked_lightmap();
            }
            let project = &self.project;
            let catalog = self.catalog.as_ref();
            self.viewport.sync_editable_mesh(
                scope,
                &session.editable,
                || project.effective_archive(catalog),
                self.game_dir.as_deref(),
            );
            self.viewport
                .mark_active_revision(key, self.catalog_revision);
        }
        if scope.markers {
            self.invalidate_m2_palette_sidebar_cache();
        }
        if scope.markers && self.m2_target_mode {
            self.m2_sprites_synced_key = None;
            self.sync_viewport_m2_sprites(key);
        }
        if let Some(tab_idx) = self.open_tabs.iter().position(|t| t.key == key)
            && let Some(tag) = self.project.get_tag(key)
        {
            self.open_tabs[tab_idx].byte_len = byte_len;
            self.open_tabs[tab_idx].inspection = inspect_tag(key.group, &tag.data);
        }
        self.error_banner = None;
        self.status_message = status;
        ctx.request_repaint();
    }

    pub(super) fn colormap_access_for_mesh(&self, mesh_key: TagKey) -> ColormapAccess {
        let Some(txst_id) = self
            .mesh_sessions
            .get(&mesh_key)
            .and_then(|s| s.editable.header.terrain_txst)
        else {
            return ColormapAccess::MissingTag;
        };
        let txst_key = TagKey::new(FourCC(*b"txst"), txst_id);
        if self.project.contains(txst_key) {
            ColormapAccess::Editable(txst_key)
        } else {
            ColormapAccess::ReadOnly(txst_key)
        }
    }

    pub(super) fn mark_all_mesh_lints_dirty(&mut self) {
        for session in self.mesh_sessions.values_mut() {
            session.mark_lint_dirty();
        }
    }

    pub(super) fn invalidate_colormap_caches_for_txst(&mut self, txst_id: FourCC) {
        for session in self.mesh_sessions.values_mut() {
            if session.editable.header.terrain_txst == Some(txst_id) {
                session.invalidate_colormap_cache();
            }
        }
    }

    pub fn ensure_colormap_canvas(&mut self, mesh_key: TagKey) -> bool {
        if !self.ensure_mesh_session(mesh_key) {
            return false;
        }
        let Some(session) = self.mesh_sessions.get_mut(&mesh_key) else {
            return false;
        };
        load_colormap_canvas_for_session(session, &self.project, self.catalog.as_ref())
    }

    pub fn copy_colormap_editable_to_plugin(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        if !self.project.contains(mesh_key) {
            self.copy_tag_to_project(ctx, mesh_key);
        }
        let Some(txst_id) = self
            .mesh_sessions
            .get(&mesh_key)
            .and_then(|s| s.editable.header.terrain_txst)
        else {
            return;
        };
        let txst_key = TagKey::new(FourCC(*b"txst"), txst_id);
        if self.project.contains(txst_key) {
            return;
        }
        let Some(catalog) = self.catalog.as_ref() else {
            self.error_banner = Some("No Myth III catalog loaded".to_owned());
            return;
        };
        match self.project.copy_from_catalog(catalog, txst_key) {
            Ok(_) => {
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    session.colormap_error = None;
                }
                self.mark_all_mesh_lints_dirty();
                self.error_banner = None;
                self.status_message =
                    format!("Copied terrain colormap {txst_key} into active plugin");
                ctx.request_repaint();
            }
            Err(e) => {
                self.error_banner = Some(format!("Failed to copy {txst_key} to plugin: {e}"));
            }
        }
    }

    pub(super) fn sync_open_txst_editor_after_external_write(
        &mut self,
        txst_key: TagKey,
        byte_len: usize,
        source_label: &str,
    ) -> Option<String> {
        if let Some(tab_idx) = self.open_tabs.iter().position(|t| t.key == txst_key)
            && let Some(tag) = self.project.get_tag(txst_key)
        {
            self.open_tabs[tab_idx].byte_len = byte_len;
            self.open_tabs[tab_idx].inspection = inspect_tag(txst_key.group, &tag.data);
        }
        if self
            .tag_editors
            .get(&txst_key)
            .is_some_and(TagEditorSession::is_dirty)
        {
            return Some(format!(
                "Open {txst_key} editor has unsaved changes; kept open tab edits instead of reloading from {source_label}."
            ));
        }
        if self.tag_editors.remove(&txst_key).is_some()
            && self.open_tabs.iter().any(|t| t.key == txst_key)
        {
            self.ensure_tag_editor(txst_key);
        }
        None
    }

    pub fn commit_colormap_tiles(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        status: String,
    ) -> Result<usize, String> {
        let (txst_id, quality) = match self.mesh_sessions.get(&mesh_key) {
            Some(session) => match session.editable.header.terrain_txst {
                Some(id) => (id, session.colormap_quality),
                None => {
                    let msg = "Mesh header has no terrain colormap (terrain_txst) tag".to_owned();
                    self.error_banner = Some(msg.clone());
                    return Err(msg);
                }
            },
            None => return Err("Mesh session not open".to_owned()),
        };
        let txst_key = TagKey::new(FourCC(*b"txst"), txst_id);
        let raw_txst = match self.project.get_tag(txst_key) {
            Some(tag) => tag.data.clone(),
            None => {
                let msg = format!(
                    "Terrain colormap {txst_key} is not in the active plugin. Copy it to the active plugin first."
                );
                self.error_banner = Some(msg.clone());
                return Err(msg);
            }
        };
        let mut txst = TxstTag::from_bytes(&raw_txst).map_err(|e| {
            let msg = format!("Failed to parse terrain {txst_key}: {e}");
            self.error_banner = Some(msg.clone());
            msg
        })?;
        let committed = {
            let Some(session) = self.mesh_sessions.get(&mesh_key) else {
                return Err("Mesh session not open".to_owned());
            };
            let Some(canvas) = session.colormap_canvas.as_ref() else {
                return Err("Colormap canvas not loaded".to_owned());
            };
            canvas
                .apply_dirty_tiles_to_txst(&mut txst, quality)
                .map_err(|e| {
                    let msg = format!("Failed to re-encode dirty colormap tiles: {e}");
                    self.error_banner = Some(msg.clone());
                    msg
                })?
        };
        let encoded = txst.to_bytes().map_err(|e| {
            let msg = format!("Failed to serialize {txst_key}: {e}");
            self.error_banner = Some(msg.clone());
            msg
        })?;
        let byte_len = encoded.len();
        if !self.project.replace_tag_data(txst_key, encoded) {
            let msg = format!("Failed to update {txst_key} in active plugin");
            self.error_banner = Some(msg.clone());
            return Err(msg);
        }
        if let Some(canvas) = self
            .mesh_sessions
            .get_mut(&mesh_key)
            .and_then(|s| s.colormap_canvas.as_mut())
        {
            canvas.clear_dirty_tiles();
        }
        for (&other_key, session) in &mut self.mesh_sessions {
            if other_key != mesh_key && session.editable.header.terrain_txst == Some(txst_id) {
                session.invalidate_colormap_cache();
            }
        }
        self.bump_scene_revision();
        self.viewport
            .mark_active_revision(mesh_key, self.catalog_revision);
        let tab_warning =
            self.sync_open_txst_editor_after_external_write(txst_key, byte_len, "colormap paint");
        self.error_banner = tab_warning;
        self.status_message = status;
        ctx.request_repaint();
        Ok(committed)
    }

    pub fn undo_mesh(&mut self, ctx: &egui::Context, mesh_key: TagKey) -> bool {
        if let Some(s) = self.mesh_sessions.get_mut(&mesh_key) {
            s.flush_pending_map_actions_edit_to_undo();
        }
        if self
            .mesh_sessions
            .get(&mesh_key)
            .is_some_and(|s| s.undo.next_undo_is_colormap() && s.colormap_canvas.is_none())
        {
            self.ensure_colormap_canvas(mesh_key);
        }
        let mut actions = Vec::new();
        let did = if let Some(s) = self.mesh_sessions.get_mut(&mesh_key) {
            let had_undo = s.undo.can_undo();
            s.run_undo(&mut actions);
            had_undo && !actions.is_empty()
        } else {
            false
        };
        if !actions.is_empty() {
            self.process_mesh_actions(ctx, mesh_key, actions);
        }
        did
    }

    pub fn redo_mesh(&mut self, ctx: &egui::Context, mesh_key: TagKey) -> bool {
        if let Some(s) = self.mesh_sessions.get_mut(&mesh_key) {
            s.flush_pending_map_actions_edit_to_undo();
        }
        if self
            .mesh_sessions
            .get(&mesh_key)
            .is_some_and(|s| s.undo.next_redo_is_colormap() && s.colormap_canvas.is_none())
        {
            self.ensure_colormap_canvas(mesh_key);
        }
        let mut actions = Vec::new();
        let did = if let Some(s) = self.mesh_sessions.get_mut(&mesh_key) {
            let had_redo = s.undo.can_redo();
            s.run_redo(&mut actions);
            had_redo && !actions.is_empty()
        } else {
            false
        };
        if !actions.is_empty() {
            self.process_mesh_actions(ctx, mesh_key, actions);
        }
        did
    }

    pub fn open_bake_lightmap_modal(&mut self, mesh_key: TagKey) {
        if self.ensure_mesh_session(mesh_key) {
            self.modal = Some(ModalDialog::BakeLightmap {
                mesh_key,
                error: None,
            });
        }
    }

    pub fn is_lightmap_bake_running(&self) -> bool {
        self.lightmap_bake.is_some()
    }

    pub(super) fn lightmap_bake_status_for(&self, mesh_key: TagKey) -> Option<&'static str> {
        self.lightmap_bake
            .as_ref()
            .filter(|job| job.mesh_key == mesh_key)
            .map(|job| job.label)
    }

    fn prepare_lightmap_bake_job_inputs(
        &self,
        mesh_key: TagKey,
    ) -> Result<LightmapBakeJobInputs, String> {
        let Some(session) = self.mesh_sessions.get(&mesh_key) else {
            return Err("Mesh session not open".to_owned());
        };
        let glli = session.editable.header.global_lighting_tag.and_then(|id| {
            let key = TagKey::new(FourCC(*b"glli"), id);
            let (_, _, raw) = self.project.resolve_tag(self.catalog.as_ref(), key).ok()?;
            GlliTag::from_bytes(&raw).ok()
        });
        let archive = self.project.effective_archive(self.catalog.as_ref()).ok();
        let options = session.lightmap_options;
        let (light, local_lights, scenery_casters) = GlliLightmapBaker::prepare_inputs_with_archive(
            &session.editable.mesh,
            glli.as_ref(),
            archive.as_ref(),
            &options,
        );
        Ok(LightmapBakeJobInputs {
            mesh: session.editable.mesh.clone(),
            light,
            options,
            local_lights,
            scenery_casters,
        })
    }

    pub fn start_preview_baked_lightmap_async(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
    ) -> Result<(), String> {
        if self.lightmap_bake.is_some() {
            return Err("A lightmap bake is already running".to_owned());
        }
        if !self.ensure_mesh_session(mesh_key) {
            return Err("Mesh session not open".to_owned());
        }
        let inputs = self.prepare_lightmap_bake_job_inputs(mesh_key)?;
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        self.lightmap_bake = Some(RunningLightmapBake {
            mesh_key,
            label: "Baking lightmap preview...",
            rx,
        });
        self.status_message = "Baking lightmap preview...".to_owned();
        std::thread::spawn(move || {
            let baked = GlliLightmapBaker::bake(
                &inputs.mesh,
                &inputs.light,
                &inputs.options,
                &inputs.local_lights,
                &inputs.scenery_casters,
            );
            let _ = tx.send(LightmapBakeJobOutcome::Preview {
                mesh_key,
                options: inputs.options,
                baked,
            });
            repaint_ctx.request_repaint();
        });
        ctx.request_repaint();
        Ok(())
    }

    pub fn start_bake_lightmap_to_colormap_async(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
    ) -> Result<(), String> {
        if self.lightmap_bake.is_some() {
            return Err("A lightmap bake is already running".to_owned());
        }
        if !self.ensure_mesh_session(mesh_key) {
            return Err("Mesh session not open".to_owned());
        }
        if !self.project.contains(mesh_key) {
            return Err("Mesh is read-only. Copy it to the active plugin first.".to_owned());
        }
        let txst_key = match self.colormap_access_for_mesh(mesh_key) {
            ColormapAccess::Editable(key) => key,
            _ => {
                return Err(
                    "Terrain colormap (terrain_txst) is missing or read-only. Copy it to the active plugin first."
                        .to_owned(),
                );
            }
        };
        if !self.ensure_colormap_canvas(mesh_key) {
            let err = self
                .mesh_sessions
                .get(&mesh_key)
                .and_then(|s| s.colormap_error.clone())
                .unwrap_or_else(|| "Failed to load colormap canvas".to_owned());
            return Err(err);
        }
        let raw_txst = self
            .project
            .get_tag(txst_key)
            .map(|tag| tag.data.clone())
            .ok_or_else(|| {
                format!(
                    "Terrain colormap {txst_key} is not in the active plugin. Copy it to the active plugin first."
                )
            })?;
        let inputs = self.prepare_lightmap_bake_job_inputs(mesh_key)?;
        let (mut canvas, quality) = {
            let Some(session) = self.mesh_sessions.get_mut(&mesh_key) else {
                return Err("Mesh session not open".to_owned());
            };
            let Some(canvas) = session.colormap_canvas.take() else {
                return Err("Colormap canvas not loaded".to_owned());
            };
            (canvas, session.colormap_quality)
        };

        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        self.lightmap_bake = Some(RunningLightmapBake {
            mesh_key,
            label: "Baking lightmap & encoding colormap tiles...",
            rx,
        });
        self.status_message = "Baking lightmap & encoding colormap tiles...".to_owned();
        std::thread::spawn(move || {
            let baked = GlliLightmapBaker::bake(
                &inputs.mesh,
                &inputs.light,
                &inputs.options,
                &inputs.local_lights,
                &inputs.scenery_casters,
            );
            let patches =
                baked.bake_onto_colormap(&mut canvas, inputs.options.bake_to_colormap_blend);
            if patches.is_empty() {
                let _ = tx.send(LightmapBakeJobOutcome::BakeToColormap {
                    mesh_key,
                    txst_key,
                    options: inputs.options,
                    baked,
                    patches,
                    canvas,
                    encoded_txst: None,
                });
                repaint_ctx.request_repaint();
                return;
            }
            let encoded = (|| -> Result<Vec<u8>, String> {
                let mut txst = TxstTag::from_bytes(&raw_txst)
                    .map_err(|e| format!("Failed to parse terrain {txst_key}: {e}"))?;
                canvas
                    .apply_dirty_tiles_to_txst(&mut txst, quality)
                    .map_err(|e| format!("Failed to re-encode dirty colormap tiles: {e}"))?;
                let bytes = txst
                    .to_bytes()
                    .map_err(|e| format!("Failed to serialize {txst_key}: {e}"))?;
                Ok(bytes)
            })();
            match encoded {
                Ok(bytes) => {
                    canvas.clear_dirty_tiles();
                    let _ = tx.send(LightmapBakeJobOutcome::BakeToColormap {
                        mesh_key,
                        txst_key,
                        options: inputs.options,
                        baked,
                        patches,
                        canvas,
                        encoded_txst: Some(bytes),
                    });
                }
                Err(message) => {
                    let _ = tx.send(LightmapBakeJobOutcome::Error {
                        mesh_key,
                        canvas: Some(canvas),
                        message,
                    });
                }
            }
            repaint_ctx.request_repaint();
        });
        ctx.request_repaint();
        Ok(())
    }

    pub(super) fn apply_lightmap_bake_outcome(
        &mut self,
        ctx: &egui::Context,
        outcome: LightmapBakeJobOutcome,
    ) {
        match outcome {
            LightmapBakeJobOutcome::Preview {
                mesh_key,
                options,
                baked,
            } => {
                let (w, h) = (baked.width, baked.height);
                self.viewport
                    .set_custom_lightmap(baked.width, baked.height, &baked.rgba);
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    session.last_baked_lightmap = Some(baked);
                    session.last_baked_lightmap_options = Some(options);
                    session.lightmap_preview_active = true;
                }
                if let Some(ModalDialog::BakeLightmap {
                    mesh_key: modal_key,
                    error,
                }) = self.modal.as_mut()
                    && *modal_key == mesh_key
                {
                    *error = None;
                }
                self.error_banner = None;
                self.status_message = format!("Previewing baked {w}x{h} lightmap");
                ctx.request_repaint();
            }
            LightmapBakeJobOutcome::BakeToColormap {
                mesh_key,
                txst_key,
                options,
                baked,
                patches,
                canvas,
                encoded_txst,
            } => {
                let patches_count = patches.len();
                let viewport = &mut self.viewport;
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    if !patches.is_empty() {
                        session.undo.push(MeshEditCommand::ColormapTiles {
                            label: "Bake Lightmap to Colormap".to_owned(),
                            tiles: patches,
                        });
                    }
                    session.last_baked_lightmap = Some(baked);
                    session.last_baked_lightmap_options = Some(options);
                    session.lightmap_preview_active = false;
                    if patches_count > 0 {
                        viewport.replace_landscape_rgba(
                            canvas.width(),
                            canvas.height(),
                            canvas.rgba(),
                        );
                        viewport.restore_glli_lightmap();
                    }
                    session.colormap_canvas = Some(canvas);
                }
                if patches_count == 0 {
                    self.status_message = "Bake to Colormap produced no pixel changes".to_owned();
                    ctx.request_repaint();
                    return;
                }
                if let Some(encoded) = encoded_txst {
                    let byte_len = encoded.len();
                    if self.project.replace_tag_data(txst_key, encoded) {
                        for (&other_key, session) in &mut self.mesh_sessions {
                            if other_key != mesh_key
                                && session.editable.header.terrain_txst == Some(txst_key.id)
                            {
                                session.invalidate_colormap_cache();
                            }
                        }
                        self.bump_scene_revision();
                        self.viewport
                            .mark_active_revision(mesh_key, self.catalog_revision);
                        let tab_warning = self.sync_open_txst_editor_after_external_write(
                            txst_key,
                            byte_len,
                            "colormap paint",
                        );
                        self.error_banner = tab_warning;
                        self.status_message =
                            format!("Baked lightmap onto colormap ({patches_count} tile(s))");
                        if let Some(ModalDialog::BakeLightmap {
                            mesh_key: modal_key,
                            error,
                        }) = self.modal.as_mut()
                            && *modal_key == mesh_key
                        {
                            *error = None;
                        }
                    } else {
                        let msg = format!("Failed to update {txst_key} in active plugin");
                        self.error_banner = Some(msg.clone());
                        if let Some(ModalDialog::BakeLightmap {
                            mesh_key: modal_key,
                            error,
                        }) = self.modal.as_mut()
                            && *modal_key == mesh_key
                        {
                            *error = Some(msg);
                        }
                    }
                }
                ctx.request_repaint();
            }
            LightmapBakeJobOutcome::Error {
                mesh_key,
                canvas,
                message,
            } => {
                if let Some(canvas) = canvas
                    && let Some(session) = self.mesh_sessions.get_mut(&mesh_key)
                {
                    session.colormap_canvas = Some(canvas);
                }
                self.error_banner = Some(message.clone());
                if let Some(ModalDialog::BakeLightmap {
                    mesh_key: modal_key,
                    error,
                }) = self.modal.as_mut()
                    && *modal_key == mesh_key
                {
                    *error = Some(message);
                }
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn compute_baked_lightmap(
        &self,
        mesh_key: TagKey,
    ) -> Result<crate::lightmap_bake::BakedLightmap, String> {
        let Some(session) = self.mesh_sessions.get(&mesh_key) else {
            return Err("Mesh session not open".to_owned());
        };
        let glli = session.editable.header.global_lighting_tag.and_then(|id| {
            let key = TagKey::new(FourCC(*b"glli"), id);
            let (_, _, raw) = self.project.resolve_tag(self.catalog.as_ref(), key).ok()?;
            GlliTag::from_bytes(&raw).ok()
        });
        let archive = self.project.effective_archive(self.catalog.as_ref()).ok();
        Ok(GlliLightmapBaker::bake_with_archive(
            &session.editable.mesh,
            glli.as_ref(),
            archive.as_ref(),
            &session.lightmap_options,
        ))
    }

    pub fn preview_baked_lightmap(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
    ) -> Result<(), String> {
        if !self.ensure_mesh_session(mesh_key) {
            return Err("Mesh session not open".to_owned());
        }
        let baked = self.compute_baked_lightmap(mesh_key)?;
        self.viewport
            .set_custom_lightmap(baked.width, baked.height, &baked.rgba);
        let (w, h) = (baked.width, baked.height);
        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
            session.last_baked_lightmap = Some(baked);
            session.last_baked_lightmap_options = Some(session.lightmap_options);
            session.lightmap_preview_active = true;
        }
        self.error_banner = None;
        self.status_message = format!("Previewing baked {w}x{h} lightmap");
        ctx.request_repaint();
        Ok(())
    }

    pub fn reset_lightmap_preview(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        self.viewport.restore_glli_lightmap();
        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
            session.lightmap_preview_active = false;
        }
        self.status_message = "Restored live glli lightmap".to_owned();
        ctx.request_repaint();
    }

    pub fn bake_lightmap_to_colormap(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
    ) -> Result<usize, String> {
        if !self.ensure_mesh_session(mesh_key) {
            return Err("Mesh session not open".to_owned());
        }
        if !self.project.contains(mesh_key) {
            return Err("Mesh is read-only. Copy it to the active plugin first.".to_owned());
        }
        if !matches!(
            self.colormap_access_for_mesh(mesh_key),
            ColormapAccess::Editable(_)
        ) {
            return Err(
                "Terrain colormap (terrain_txst) is missing or read-only. Copy it to the active plugin first."
                    .to_owned(),
            );
        }
        if !self.ensure_colormap_canvas(mesh_key) {
            let err = self
                .mesh_sessions
                .get(&mesh_key)
                .and_then(|s| s.colormap_error.clone())
                .unwrap_or_else(|| "Failed to load colormap canvas".to_owned());
            return Err(err);
        }
        let baked = self.compute_baked_lightmap(mesh_key)?;
        let patches_count = {
            let viewport = &mut self.viewport;
            let Some(session) = self.mesh_sessions.get_mut(&mesh_key) else {
                return Err("Mesh session not open".to_owned());
            };
            let blend = session.lightmap_options.bake_to_colormap_blend;
            let Some(canvas) = session.colormap_canvas.as_mut() else {
                return Err("Colormap canvas not loaded".to_owned());
            };
            let patches = baked.bake_onto_colormap(canvas, blend);
            let count = patches.len();
            if !patches.is_empty() {
                session.undo.push(MeshEditCommand::ColormapTiles {
                    label: "Bake Lightmap to Colormap".to_owned(),
                    tiles: patches,
                });
            }
            session.last_baked_lightmap = Some(baked);
            session.last_baked_lightmap_options = Some(session.lightmap_options);
            session.lightmap_preview_active = false;
            if count > 0 {
                viewport.replace_landscape_rgba(canvas.width(), canvas.height(), canvas.rgba());
                viewport.restore_glli_lightmap();
            }
            count
        };
        if patches_count == 0 {
            self.status_message = "Bake to Colormap produced no pixel changes".to_owned();
            return Ok(0);
        }
        let status = format!("Baked lightmap onto colormap ({patches_count} tile(s))");
        self.commit_colormap_tiles(ctx, mesh_key, status)?;
        Ok(patches_count)
    }

    pub(super) fn trigger_export_baked_lightmap(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        let start = self
            .project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.game_dir.clone());
        let default_name = format!("{}_lightmap.png", mesh_key.id);
        self.spawn_picker(ctx, move || {
            let picked = pick_save_file(
                "Export Baked Lightmap PNG",
                start.as_deref(),
                &default_name,
                "PNG Image",
                "png",
            );
            PickerRequest::ExportBakedLightmap {
                mesh_key,
                path: picked,
            }
        });
    }

    pub fn refresh_mesh_lint(&mut self, mesh_key: TagKey) -> Option<&LintReport> {
        if !self.ensure_mesh_session(mesh_key) {
            return None;
        }
        let report = {
            let session = self.mesh_sessions.get(&mesh_key)?;
            if self.m2_target_mode
                && let Some(m2_ctx) = self.m2_context.as_ref()
            {
                let native_m2 = project_uses_native_m2_units(&self.project, mesh_key.id);
                let check_self_contained =
                    project_manifest(&self.project).is_some_and(|m| !m.requires_m3_base);
                let mut m2_opts = M2LintContext::new(m2_ctx.archive(), native_m2);
                m2_opts.check_self_contained = check_self_contained;
                lint_mesh_with_m2_target(
                    &session.editable,
                    &self.project,
                    self.catalog.as_ref(),
                    Some(m2_opts),
                )
            } else {
                lint_mesh(&session.editable, &self.project, self.catalog.as_ref())
            }
        };
        let session = self.mesh_sessions.get_mut(&mesh_key)?;
        session.lint_report = Some(report);
        session.lint_dirty = false;
        session.lint_dirty_since = None;
        session.lint_report.as_ref()
    }

    pub fn open_problems_drawer(&mut self, mesh_key: TagKey) {
        if !self.ensure_mesh_session(mesh_key) {
            return;
        }
        if let Some(report) = self.refresh_mesh_lint(mesh_key) {
            let summary = format!(
                "Map validation: {} error(s), {} warning(s), {} info",
                report.error_count(),
                report.warning_count(),
                report.info_count()
            );
            self.status_message = summary;
        }
        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
            session.bottom_drawer = MeshBottomDrawer::Problems;
        }
    }

    pub fn jump_to_lint_target(&mut self, mesh_key: TagKey, target: LintTarget) {
        if !self.ensure_mesh_session(mesh_key) {
            return;
        }
        match target {
            LintTarget::Marker(_) => {
                let focus = self.mesh_sessions.get_mut(&mesh_key).and_then(|session| {
                    let m_idx = target.resolve_marker_index(&session.editable)?;
                    session.selected_markers.clear();
                    session.selected_markers.insert(m_idx);
                    let m = session.editable.mesh.markers.get(m_idx)?;
                    let col = m.x as f32 / 512.0;
                    let row = m.y as f32 / 512.0;
                    let y = if m.z != 0 {
                        m.z as f32 / 512.0
                    } else {
                        session.editable.mesh.terrain_height_at(col, row)
                    };
                    let half_w = f32::from(session.editable.mesh.cell_width) * 0.5;
                    let half_d = f32::from(session.editable.mesh.cell_height) * 0.5;
                    Some([half_w - col, y, row - half_d])
                });
                if let Some(world_pos) = focus {
                    self.viewport.camera.target = world_pos;
                    self.viewport.camera.distance = self.viewport.camera.distance.min(20.0);
                    self.viewport.mark_dirty();
                }
                self.status_message = format!("Jumped to {}", target.label());
            }
            LintTarget::Palette(idx) => {
                let focus = self.mesh_sessions.get_mut(&mesh_key).and_then(|session| {
                    if idx >= session.editable.mesh.palettes.len() {
                        return None;
                    }
                    session.selected_palette = Some(idx);
                    session.palette_type_filter = None;
                    session.show_palette_sidebar = true;
                    session.selected_markers = select_markers_for_palette(&session.editable, idx);
                    let first_m = session.selected_markers.iter().copied().min()?;
                    let m = session.editable.mesh.markers.get(first_m)?;
                    let col = m.x as f32 / 512.0;
                    let row = m.y as f32 / 512.0;
                    let y = if m.z != 0 {
                        m.z as f32 / 512.0
                    } else {
                        session.editable.mesh.terrain_height_at(col, row)
                    };
                    let half_w = f32::from(session.editable.mesh.cell_width) * 0.5;
                    let half_d = f32::from(session.editable.mesh.cell_height) * 0.5;
                    Some([half_w - col, y, row - half_d])
                });
                if let Some(world_pos) = focus {
                    self.viewport.camera.target = world_pos;
                    self.viewport.camera.distance = self.viewport.camera.distance.min(22.0);
                    self.viewport.mark_dirty();
                }
                self.status_message = format!("Selected {}", target.label());
            }
            LintTarget::MapAction(_) => {
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    let action_idx = target.resolve_action_index(&session.editable);
                    if !session.map_actions_ui.popped_out {
                        session.open_map_actions_docked();
                    }
                    session.map_actions_ui.filter_query.clear();
                    session.map_actions_ui.selected_action = action_idx;
                }
                self.status_message = format!("Jumped to {}", target.label());
            }
            LintTarget::Cell(c, r) => {
                let focus = self.mesh_sessions.get(&mesh_key).map(|session| {
                    let col = c as f32 + 0.5;
                    let row = r as f32 + 0.5;
                    let y = session.editable.mesh.terrain_height_at(col, row);
                    let half_w = f32::from(session.editable.mesh.cell_width) * 0.5;
                    let half_d = f32::from(session.editable.mesh.cell_height) * 0.5;
                    [half_w - col, y, row - half_d]
                });
                if let Some(world_pos) = focus {
                    self.viewport.camera.target = world_pos;
                    self.viewport.camera.distance = self.viewport.camera.distance.min(18.0);
                    self.viewport.mark_dirty();
                }
                self.status_message = format!("Focused camera on {}", target.label());
            }
            LintTarget::MeshHeader => {
                self.open_mesh_header_modal(mesh_key);
                self.status_message = "Opened Mesh Header modal".to_owned();
            }
        }
    }

    pub(super) fn process_mesh_actions(
        &mut self,
        ctx: &egui::Context,
        key: TagKey,
        actions: Vec<MeshUiAction>,
    ) {
        for action in actions {
            match action {
                MeshUiAction::CopyMeshToPlugin => {
                    self.copy_tag_to_project(ctx, key);
                }
                MeshUiAction::CopyColormapToPlugin => {
                    self.copy_colormap_editable_to_plugin(ctx, key);
                }
                MeshUiAction::PersistAndSync { scope, status } => {
                    self.persist_and_sync_mesh(ctx, key, scope, status);
                }
                MeshUiAction::LiveSync(scope) => {
                    if let Some(session) = self.mesh_sessions.get(&key) {
                        self.viewport
                            .sync_editable_mesh_live(scope, &session.editable);
                    }
                    ctx.request_repaint();
                }
                MeshUiAction::UploadColormapRegion(rect) => {
                    if let Some(canvas) = self
                        .mesh_sessions
                        .get(&key)
                        .and_then(|s| s.colormap_canvas.as_ref())
                    {
                        let sub_rgba = canvas.extract_region_rgba(rect);
                        if !sub_rgba.is_empty()
                            && !self.viewport.write_landscape_region(rect, &sub_rgba)
                        {
                            self.viewport.replace_landscape_rgba(
                                canvas.width(),
                                canvas.height(),
                                canvas.rgba(),
                            );
                        }
                    }
                    ctx.request_repaint();
                }
                MeshUiAction::CommitColormapTiles { status } => {
                    if let Err(err) = self.commit_colormap_tiles(ctx, key, status) {
                        tracing::warn!("Colormap commit failed for {key}: {err}");
                    }
                }
                MeshUiAction::SyncColormapFromUndo { rects, status } => {
                    if let Some(canvas) = self
                        .mesh_sessions
                        .get(&key)
                        .and_then(|s| s.colormap_canvas.as_ref())
                    {
                        if rects.len() >= 4 {
                            self.viewport.replace_landscape_rgba(
                                canvas.width(),
                                canvas.height(),
                                canvas.rgba(),
                            );
                        } else {
                            let mut any_failed = false;
                            for rect in rects {
                                let sub_rgba = canvas.extract_region_rgba(rect);
                                if !sub_rgba.is_empty()
                                    && !self.viewport.write_landscape_region(rect, &sub_rgba)
                                {
                                    any_failed = true;
                                    break;
                                }
                            }
                            if any_failed {
                                self.viewport.replace_landscape_rgba(
                                    canvas.width(),
                                    canvas.height(),
                                    canvas.rgba(),
                                );
                            }
                        }
                    }
                    if let Err(err) = self.commit_colormap_tiles(ctx, key, status) {
                        tracing::warn!("Colormap undo/redo commit failed for {key}: {err}");
                    }
                }
                MeshUiAction::OpenBakeLightmapModal => {
                    self.open_bake_lightmap_modal(key);
                }
                MeshUiAction::JumpToLintTarget(target) => {
                    self.jump_to_lint_target(key, target);
                    ctx.request_repaint();
                }
                MeshUiAction::OpenEditMarkerDialog => {
                    self.open_edit_marker_modal(key);
                }
                MeshUiAction::OpenNewPaletteDialog => {
                    self.open_palette_modal(key, None);
                }
                MeshUiAction::OpenEditPaletteDialog(idx) => {
                    self.open_palette_modal(key, Some(idx));
                }
                MeshUiAction::ConvertMeshToNativeM2 => {
                    self.convert_mesh_to_native_m2(ctx, key);
                }
                MeshUiAction::ImportMapActions => {
                    self.trigger_import_map_actions(ctx, key);
                }
                MeshUiAction::ExportMapActions => {
                    self.trigger_export_map_actions(ctx, key);
                }
                MeshUiAction::Undo => {
                    self.undo_mesh(ctx, key);
                }
                MeshUiAction::Redo => {
                    self.redo_mesh(ctx, key);
                }
                MeshUiAction::StatusMessage(msg) => {
                    self.status_message = msg;
                }
                MeshUiAction::ReadOnlyBlocked => {
                    self.status_message =
                        "Read-only base/patch tag: copy the mesh/colormap into the active plugin to modify."
                            .to_owned();
                }
            }
        }
    }

    pub(super) fn open_new_mesh_modal(&mut self) {
        self.modal = Some(ModalDialog::NewMesh {
            id_input: "map1".to_owned(),
            name_input: "New Map".to_owned(),
            pixel_width: 504,
            pixel_height: 504,
            error: None,
        });
    }

    pub(super) fn open_edit_marker_modal(&mut self, mesh_key: TagKey) {
        let Some(session) = self.mesh_sessions.get(&mesh_key) else {
            return;
        };
        let mut selected: Vec<usize> = session
            .selected_markers
            .iter()
            .copied()
            .filter(|&i| i < session.editable.mesh.markers.len())
            .collect();
        selected.sort_unstable();
        if selected.is_empty() {
            return;
        }
        let single = selected.len() == 1;
        let first = &session.editable.mesh.markers[selected[0]];
        let first_h = session.editable.marker_height(selected[0]);
        let first_roll = session
            .editable
            .marker_roll(selected[0])
            .unwrap_or(first.roll);
        let x_world = first.x as f32 / 512.0;
        let y_world = first.y as f32 / 512.0;
        let z_world = first.z as f32 / 512.0;
        let elevation_world = f32::from(first_h) / 512.0;
        let ground_y = session.editable.mesh.terrain_height_at(x_world, y_world);

        let flag_bits = [
            MARKER_FLAG_INVISIBLE,
            MARKER_FLAG_STONE,
            MARKER_FLAG_DETONATES_IMMEDIATELY,
            MARKER_FLAG_INVISIBLE_OBSERVER,
            MARKER_FLAG_NETGAME_TARGET,
        ];
        let mut flags = [None; 5];
        for (fi, &bit) in flag_bits.iter().enumerate() {
            let all_on = selected
                .iter()
                .all(|&i| (session.editable.mesh.markers[i].flags & bit) != 0);
            let all_off = selected
                .iter()
                .all(|&i| (session.editable.mesh.markers[i].flags & bit) == 0);
            if all_on {
                flags[fi] = Some(true);
            } else if all_off {
                flags[fi] = Some(false);
            }
        }

        let diff_bucket = if first.difficulty_flags <= 1 {
            0
        } else if first.difficulty_flags <= 3 {
            2
        } else {
            4
        };

        self.modal = Some(ModalDialog::EditMarker {
            mesh_key,
            selected,
            single,
            x_world,
            y_world,
            z_world,
            elevation_world,
            ground_y,
            lock_mode: HeightLockMode::LockElevation,
            apply_z: single,
            apply_elev: false,
            yaw_deg: angle_to_degrees(first.yaw),
            apply_yaw: single,
            pitch_deg: angle_to_degrees(first.pitch),
            apply_pitch: single,
            roll_deg: angle_to_degrees(first_roll),
            apply_roll: single,
            difficulty: diff_bucket,
            apply_difficulty: single,
            flags,
        });
    }

    pub(super) fn convert_mesh_to_native_m2(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        let Some(m2_ctx) = self.m2_context.as_ref() else {
            self.error_banner = Some("Select a valid Myth II data folder first".to_owned());
            return;
        };
        let m3_arch = self.project.effective_archive(self.catalog.as_ref()).ok();
        let changed = if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
            convert_mesh_palettes_to_native_m2(
                &mut session.editable,
                m2_ctx.archive(),
                m3_arch.as_ref(),
            )
        } else {
            return;
        };
        let mut manifest = project_manifest(&self.project).unwrap_or_default();
        manifest.native_m2_units = true;
        if manifest.name.is_none() {
            manifest.name = Some(self.project.name.clone());
        }
        upsert_project_manifest(&mut self.project, &manifest);
        self.persist_and_sync_mesh(
            ctx,
            mesh_key,
            MeshSyncScope::MARKERS,
            format!(
                "Converted mesh {} to native Myth II units ({changed} palette(s) remapped, text:m3m2 native_m2_units = true)",
                mesh_key.id
            ),
        );
    }

    pub(super) fn open_palette_modal(&mut self, mesh_key: TagKey, edit_index: Option<usize>) {
        let Some(session) = self.mesh_sessions.get(&mesh_key) else {
            return;
        };
        if let Some(idx) = edit_index {
            let Some(entry) = session.editable.mesh.palettes.get(idx) else {
                return;
            };
            let tag_id_input = if u32::from_be_bytes(entry.tag_id.0) == u32::MAX {
                String::new()
            } else {
                entry.tag_id.to_string()
            };
            self.modal = Some(ModalDialog::EditMarkerPalette {
                mesh_key,
                edit_index: Some(idx),
                marker_type: entry.marker_type,
                tag_id_input,
                tag_filter: String::new(),
                team_index: entry.team_index(),
                flags: entry.flags,
                extra_flags: palette_extra_flags(entry),
                error: None,
            });
        } else {
            let default_ty = session
                .palette_type_filter
                .unwrap_or(mandrake_tag::mesh::MarkerPaletteEntry::TYPE_UNIT);
            let default_tag = palette_type_tag_group(default_ty)
                .and_then(|grp| self.first_tag_id_for_group(grp))
                .map(|id| id.to_string())
                .unwrap_or_default();
            self.modal = Some(ModalDialog::EditMarkerPalette {
                mesh_key,
                edit_index: None,
                marker_type: default_ty,
                tag_id_input: default_tag,
                tag_filter: String::new(),
                team_index: 0,
                flags: 0,
                extra_flags: 0,
                error: None,
            });
        }
    }

    pub(super) fn first_tag_id_for_group(&self, group: FourCC) -> Option<FourCC> {
        if let Some(t) = self
            .project
            .tags
            .iter()
            .find(|t| t.header.tag_type == group)
        {
            return Some(t.header.tag_id);
        }
        self.catalog.as_ref().and_then(|c| {
            c.filter_tags("", Some(group), None)
                .first()
                .map(|e| e.key.id)
        })
    }

    pub(super) fn list_tags_for_group(&self, group: FourCC, filter: &str) -> Vec<(FourCC, String)> {
        let needle = filter.trim().to_ascii_lowercase();
        let mut map: HashMap<FourCC, String> = HashMap::new();
        if let Some(cat) = self.catalog.as_ref() {
            for e in cat.filter_tags("", Some(group), None) {
                map.insert(e.key.id, e.name.clone());
            }
        }
        for t in &self.project.tags {
            if t.header.tag_type == group {
                map.insert(t.header.tag_id, t.header.name_as_str().into_owned());
            }
        }
        let mut out: Vec<(FourCC, String)> = map
            .into_iter()
            .filter(|(id, name)| {
                needle.is_empty()
                    || id.as_str().to_ascii_lowercase().contains(&needle)
                    || name.to_ascii_lowercase().contains(&needle)
            })
            .collect();
        out.sort_by(|a, b| {
            a.1.to_ascii_lowercase()
                .cmp(&b.1.to_ascii_lowercase())
                .then_with(|| a.0.0.cmp(&b.0.0))
        });
        out
    }

    pub(super) fn trigger_import_map_actions(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        let start = self
            .project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.game_dir.clone());
        self.spawn_picker(ctx, move || {
            let picked = pick_open_file(
                "Import Map Actions Script",
                start.as_deref(),
                "Map Actions Script",
                "txt",
            );
            PickerRequest::ImportMapActions {
                mesh_key,
                path: picked,
            }
        });
    }

    pub(super) fn trigger_export_map_actions(&mut self, ctx: &egui::Context, mesh_key: TagKey) {
        let start = self
            .project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.game_dir.clone());
        let default_name = format!("{}_map_actions.txt", mesh_key.id);
        self.spawn_picker(ctx, move || {
            let picked = pick_save_file(
                "Export Map Actions Script",
                start.as_deref(),
                &default_name,
                "Map Actions Script",
                "txt",
            );
            PickerRequest::ExportMapActions {
                mesh_key,
                path: picked,
            }
        });
    }

    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let is_m2 = self.editor_game == crate::theme::EditorGame::Myth2;
        let has_unsaved = if is_m2 {
            self.has_unsaved_m2_changes()
        } else {
            self.project.dirty
        };
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && has_unsaved {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.modal = Some(ModalDialog::UnsavedChanges {
                pending: PendingAction::Quit,
            });
            return;
        }

        if self.modal.is_some() {
            return;
        }

        let new_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
        let open_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
        let save_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
        let save_as_sc = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S);
        let find_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
        let quit_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);
        let reload_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::R);

        let (do_new, do_open, do_save, do_save_as, do_find, do_quit, do_reload) =
            ctx.input_mut(|i| {
                let save_as = i.consume_shortcut(&save_as_sc);
                let save = !save_as && i.consume_shortcut(&save_sc);
                (
                    i.consume_shortcut(&new_sc),
                    i.consume_shortcut(&open_sc),
                    save,
                    save_as,
                    i.consume_shortcut(&find_sc),
                    i.consume_shortcut(&quit_sc),
                    i.consume_shortcut(&reload_sc),
                )
            });

        if is_m2 {
            if do_new {
                self.request_guarded_action(PendingAction::M2NewPlugin, ctx);
                return;
            } else if do_open {
                self.request_guarded_action(PendingAction::M2OpenPlugin, ctx);
                return;
            } else if do_save {
                self.trigger_save_m2_plugin(ctx, false);
                return;
            } else if do_save_as {
                self.trigger_save_m2_plugin(ctx, true);
                return;
            } else if do_find {
                self.show_all_tags_panel = true;
                self.m2_studio.focus_search = true;
                return;
            } else if do_quit {
                self.request_guarded_action(PendingAction::Quit, ctx);
                return;
            } else if do_reload {
                if let Some(dir) = self.myth2_dir.clone() {
                    self.reload_m2_catalog(&dir);
                } else {
                    self.error_banner = Some("Select a Myth II folder first".to_owned());
                }
                return;
            }

            if ctx.egui_wants_keyboard_input() {
                return;
            }

            if let Some((tag_key, is_read_only)) = self.active_m2_tag_editor_info() {
                let undo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
                let redo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
                let redo_shift_sc =
                    KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
                let (do_undo, do_redo) = ctx.input_mut(|i| {
                    let redo = i.consume_shortcut(&redo_shift_sc) || i.consume_shortcut(&redo_sc);
                    let undo = !redo && i.consume_shortcut(&undo_sc);
                    (undo, redo)
                });
                if do_undo || do_redo {
                    if is_read_only {
                        self.status_message =
                            "Read-only tag: click 'Copy to Active Plugin' to modify.".to_owned();
                    } else if let Some(editor) = self.m2_studio.tag_editors.get_mut(&tag_key) {
                        if do_undo && editor.undo() {
                            self.status_message = format!("Undid edit to {tag_key}");
                            ctx.request_repaint();
                        } else if do_redo && editor.redo() {
                            self.status_message = format!("Redid edit to {tag_key}");
                            ctx.request_repaint();
                        }
                    }
                }
            }
            return;
        }

        if do_new {
            self.request_guarded_action(PendingAction::NewPlugin, ctx);
            return;
        } else if do_open {
            self.request_guarded_action(PendingAction::OpenPlugin, ctx);
            return;
        } else if do_save {
            self.trigger_save(ctx, None);
            return;
        } else if do_save_as {
            self.trigger_save_as(ctx, None);
            return;
        } else if do_find {
            self.focus_search = true;
            return;
        } else if do_quit {
            self.request_guarded_action(PendingAction::Quit, ctx);
            return;
        } else if do_reload {
            self.reload_catalog(ctx);
            return;
        }

        if let Some((mesh_key, _)) = self.active_mesh_tab_info()
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && let Some(session) = self.mesh_sessions.get_mut(&mesh_key)
            && session.map_actions_ui.pending_point_pick.is_some()
        {
            session.map_actions_ui.pending_point_pick = None;
            self.status_message = "Cancelled map coordinate pick".to_owned();
            return;
        }

        if ctx.egui_wants_keyboard_input() {
            return;
        }

        if let Some((tag_key, is_read_only)) = self.active_tag_editor_tab_info() {
            let undo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
            let redo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
            let redo_shift_sc =
                KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
            let (do_undo, do_redo) = ctx.input_mut(|i| {
                let redo = i.consume_shortcut(&redo_shift_sc) || i.consume_shortcut(&redo_sc);
                let undo = !redo && i.consume_shortcut(&undo_sc);
                (undo, redo)
            });
            if do_undo || do_redo {
                if is_read_only {
                    self.status_message =
                        "Read-only tag: click 'Copy to Active Plugin to Edit' to modify."
                            .to_owned();
                } else if let Some(editor) = self.tag_editors.get_mut(&tag_key) {
                    if do_undo && editor.undo() {
                        self.status_message = format!("Undid edit to {tag_key}");
                        ctx.request_repaint();
                    } else if do_redo && editor.redo() {
                        self.status_message = format!("Redid edit to {tag_key}");
                        ctx.request_repaint();
                    }
                }
            }
            return;
        }

        let Some((mesh_key, is_read_only)) = self.active_mesh_tab_info() else {
            return;
        };
        if !self.mesh_sessions.contains_key(&mesh_key) {
            return;
        }

        let undo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
        let redo_sc = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
        let redo_shift_sc = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);

        let (
            do_undo,
            do_redo,
            do_cycle_tool,
            brush_dec,
            brush_inc,
            soft_dec,
            soft_inc,
            do_f1,
            do_f2,
            do_f3,
            do_f5,
            do_delete,
        ) = ctx.input_mut(|i| {
            let redo = i.consume_shortcut(&redo_shift_sc) || i.consume_shortcut(&redo_sc);
            let undo = !redo && i.consume_shortcut(&undo_sc);
            let no_cmd = !i.modifiers.command && !i.modifiers.ctrl && !i.modifiers.alt;
            (
                undo,
                redo,
                no_cmd && i.key_pressed(Key::T),
                no_cmd && i.key_pressed(Key::Comma),
                no_cmd && i.key_pressed(Key::Period),
                no_cmd && i.key_pressed(Key::OpenBracket),
                no_cmd && i.key_pressed(Key::CloseBracket),
                i.key_pressed(Key::F1),
                i.key_pressed(Key::F2),
                i.key_pressed(Key::F3),
                i.key_pressed(Key::F5),
                no_cmd && (i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)),
            )
        });

        let mut actions = Vec::new();
        let mut run_undo_now = false;
        let mut run_redo_now = false;
        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
            if do_cycle_tool {
                session.cycle_tool();
                self.status_message = format!("Active tool: {}", session.tool.label());
            }
            if session.tool == MeshEditTool::ColormapPaint {
                if brush_dec {
                    session.colormap_brush.radius_px =
                        (session.colormap_brush.radius_px - 2.0).clamp(1.0, 128.0);
                    self.status_message = format!(
                        "Colormap brush size: {:.1} px",
                        session.colormap_brush.radius_px
                    );
                }
                if brush_inc {
                    session.colormap_brush.radius_px =
                        (session.colormap_brush.radius_px + 2.0).clamp(1.0, 128.0);
                    self.status_message = format!(
                        "Colormap brush size: {:.1} px",
                        session.colormap_brush.radius_px
                    );
                }
                if soft_dec {
                    session.colormap_brush.softness =
                        (session.colormap_brush.softness - 0.1).clamp(0.0, 1.0);
                    self.status_message = format!(
                        "Colormap brush softness: {:.0}%",
                        session.colormap_brush.softness * 100.0
                    );
                }
                if soft_inc {
                    session.colormap_brush.softness =
                        (session.colormap_brush.softness + 0.1).clamp(0.0, 1.0);
                    self.status_message = format!(
                        "Colormap brush softness: {:.0}%",
                        session.colormap_brush.softness * 100.0
                    );
                }
            } else {
                if brush_dec {
                    session.brush.adjust_radius(-0.5);
                    self.status_message = format!("Brush width: {:.1}", session.brush.radius);
                }
                if brush_inc {
                    session.brush.adjust_radius(0.5);
                    self.status_message = format!("Brush width: {:.1}", session.brush.radius);
                }
                if soft_dec {
                    session.brush.adjust_softness(-0.1);
                    self.status_message =
                        format!("Brush softness: {:.0}%", session.brush.softness * 100.0);
                }
                if soft_inc {
                    session.brush.adjust_softness(0.1);
                    self.status_message =
                        format!("Brush softness: {:.0}%", session.brush.softness * 100.0);
                }
            }
            if !is_read_only {
                if do_undo {
                    run_undo_now = true;
                } else if do_redo {
                    run_redo_now = true;
                } else if do_f1 {
                    session.run_f1_render_eq_physical(&mut actions);
                } else if do_f2 {
                    session.run_f2_physical_eq_render(&mut actions);
                } else if do_f3 {
                    session.run_f3_auto_media_terrain(&mut actions);
                } else if do_f5 {
                    session.run_f5_raise_edges(&mut actions);
                } else if do_delete && !session.selected_markers.is_empty() {
                    session.run_delete_selected_markers(&mut actions);
                }
            } else if do_undo || do_redo || do_f1 || do_f2 || do_f3 || do_f5 || do_delete {
                actions.push(MeshUiAction::ReadOnlyBlocked);
            }
        }
        if run_undo_now {
            self.undo_mesh(ctx, mesh_key);
        } else if run_redo_now {
            self.redo_mesh(ctx, mesh_key);
        }
        if !actions.is_empty() {
            self.process_mesh_actions(ctx, mesh_key, actions);
        }
    }
}

pub(super) fn load_colormap_canvas_for_session(
    session: &mut MeshEditorSession,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
) -> bool {
    if session.colormap_canvas.is_some() {
        return true;
    }
    let Some(txst_id) = session.editable.header.terrain_txst else {
        session.colormap_error =
            Some("Mesh header has no terrain colormap (terrain_txst) assigned".to_owned());
        return false;
    };
    let txst_key = TagKey::new(FourCC(*b"txst"), txst_id);
    let raw = match project.resolve_tag(catalog, txst_key) {
        Ok((_, _, bytes)) => bytes,
        Err(e) => {
            session.colormap_error = Some(format!("Failed to resolve {txst_key}: {e}"));
            return false;
        }
    };
    let txst = match TxstTag::from_bytes(&raw) {
        Ok(t) => t,
        Err(e) => {
            session.colormap_error = Some(format!("Failed to parse {txst_key}: {e}"));
            return false;
        }
    };
    match ColormapCanvas::from_txst(
        &txst,
        usize::from(session.editable.mesh.submesh_w),
        usize::from(session.editable.mesh.submesh_h),
    ) {
        Ok(canvas) => {
            session.colormap_canvas = Some(canvas);
            session.colormap_error = None;
            true
        }
        Err(e) => {
            session.colormap_error = Some(format!("Failed to decode {txst_key}: {e}"));
            false
        }
    }
}
