use super::*;

impl BallisticApp {
    pub(super) fn render_menu_bar(&mut self, ui: &mut egui::Ui) {
        if self.editor_game == crate::theme::EditorGame::Myth2 {
            self.render_m2_menu_bar(ui);
            return;
        }
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New Plugin  (Ctrl+N)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::NewPlugin, &ctx);
                }
                if ui.button("New Mesh...").clicked() {
                    ui.close();
                    self.open_new_mesh_modal();
                }
                if ui.button("Open Plugin...  (Ctrl+O)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::OpenPlugin, &ctx);
                }
                ui.separator();
                if ui.button("Save  (Ctrl+S)").clicked() {
                    ui.close();
                    self.trigger_save(&ctx, None);
                }
                if ui.button("Save As...  (Ctrl+Shift+S)").clicked() {
                    ui.close();
                    self.trigger_save_as(&ctx, None);
                }
                if ui.button("Revert").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::RevertPlugin, &ctx);
                }
                ui.separator();
                if ui.button("Build Plugin from Local...").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::BuildFromLocal, &ctx);
                }
                if ui.button("Plugin Properties...").clicked() {
                    ui.close();
                    self.open_plugin_properties_modal();
                }
                ui.separator();
                if ui.button("Select Myth III Folder...").clicked() {
                    ui.close();
                    self.trigger_pick_folder(&ctx);
                }
                if ui.button("Select Myth II Folder...").clicked() {
                    ui.close();
                    self.trigger_pick_myth2_folder(&ctx);
                }
                ui.separator();
                ui.menu_button("Export for Myth II", |ui| {
                    let has_tags = !self.project.tags.is_empty();
                    if ui
                        .add_enabled(
                            has_tags,
                            egui::Button::new("M3-Dependent Plugin (.tag)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.trigger_export_m2_dependent_plugin(&ctx);
                    }
                    if ui
                        .add_enabled(
                            has_tags,
                            egui::Button::new("Self-Contained Pack (.tag)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.trigger_export_m2_self_contained_pack(&ctx);
                    }
                    let active_mesh = self.active_mesh_tab_info().map(|(k, _)| k);
                    if ui
                        .add_enabled(
                            active_mesh.is_some() && self.m2_context.is_some(),
                            egui::Button::new("Balance Overlay (.m3m2.toml)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        if let Some(key) = active_mesh {
                            self.trigger_export_m2_balance_overlay(&ctx, key);
                        }
                    }
                });
                if ui.button("Reload Catalog  (Ctrl+R)").clicked() {
                    ui.close();
                    self.reload_catalog(&ctx);
                }
                ui.separator();
                if ui.button("Quit  (Ctrl+Q)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::Quit, &ctx);
                }
            });

            ui.menu_button("Edit", |ui| {
                let active_mesh = self.active_mesh_tab_info();
                let active_tag = self.active_tag_editor_tab_info();
                let (can_undo, undo_lbl, can_redo, redo_lbl, can_del) = match active_mesh {
                    Some((key, false)) => self.mesh_sessions.get(&key).map_or(
                        (false, None, false, None, false),
                        |s| {
                            (
                                s.undo.can_undo(),
                                s.undo.undo_label().map(ToOwned::to_owned),
                                s.undo.can_redo(),
                                s.undo.redo_label().map(ToOwned::to_owned),
                                !s.selected_markers.is_empty(),
                            )
                        },
                    ),
                    _ => match active_tag {
                        Some((key, false)) => self
                            .tag_editors
                            .get(&key)
                            .map_or((false, None, false, None, false), |e| {
                                (e.can_undo(), None, e.can_redo(), None, false)
                            }),
                        _ => (false, None, false, None, false),
                    },
                };
                let undo_btn = match undo_lbl {
                    Some(l) => format!("Undo {l}  (Ctrl+Z)"),
                    None => "Undo  (Ctrl+Z)".to_owned(),
                };
                let redo_btn = match redo_lbl {
                    Some(l) => format!("Redo {l}  (Ctrl+Y)"),
                    None => "Redo  (Ctrl+Y)".to_owned(),
                };
                if ui
                    .add_enabled(can_undo, egui::Button::new(undo_btn))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.undo_mesh(&ctx, key);
                    } else if let Some((tag_key, false)) = active_tag
                        && let Some(editor) = self.tag_editors.get_mut(&tag_key)
                        && editor.undo()
                    {
                        self.status_message = format!("Undid edit to {tag_key}");
                        ctx.request_repaint();
                    }
                }
                if ui
                    .add_enabled(can_redo, egui::Button::new(redo_btn))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.redo_mesh(&ctx, key);
                    } else if let Some((tag_key, false)) = active_tag
                        && let Some(editor) = self.tag_editors.get_mut(&tag_key)
                        && editor.redo()
                    {
                        self.status_message = format!("Redid edit to {tag_key}");
                        ctx.request_repaint();
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(can_del, egui::Button::new("Delete Selected Markers  (Del)"))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_delete_selected_markers(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
            });

            ui.menu_button("Tag", |ui| {
                if ui.button("Create Tag...").clicked() {
                    ui.close();
                    self.modal = Some(ModalDialog::CreateTag {
                        group_index: 0,
                        id_input: "new1".to_owned(),
                        name_input: "new tag".to_owned(),
                        error: None,
                    });
                }
                let selected_any = self.current_selected_tag();
                if ui
                    .add_enabled(
                        selected_any.is_some() && self.catalog.is_some(),
                        egui::Button::new("Copy Selected to Plugin"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(key) = selected_any {
                        self.copy_tag_to_project(&ctx, key);
                    }
                }
                if ui
                    .add_enabled(
                        selected_any.is_some(),
                        egui::Button::new("Duplicate Tag..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(key) = selected_any {
                        self.open_duplicate_modal(key);
                    }
                }
                let in_project = selected_any.is_some_and(|k| self.project.contains(k));
                if ui
                    .add_enabled(in_project, egui::Button::new("Tag Info..."))
                    .clicked()
                {
                    ui.close();
                    if let Some(key) = selected_any {
                        self.open_tag_info_modal(key);
                    }
                }
                if ui
                    .add_enabled(in_project, egui::Button::new("Delete Tag"))
                    .clicked()
                {
                    ui.close();
                    if let Some(key) = selected_any {
                        self.delete_project_tag(&ctx, key);
                    }
                }
                ui.separator();
                if ui.button("Find Tag  (Ctrl+F)").clicked() {
                    ui.close();
                    self.focus_search = true;
                }
                if ui
                    .add_enabled(
                        self.catalog.is_some(),
                        egui::Button::new("Find Duplicates..."),
                    )
                    .clicked()
                {
                    ui.close();
                    self.modal = Some(ModalDialog::FindDuplicates);
                }
                if ui
                    .add_enabled(
                        self.catalog.is_some() && !self.project.tags.is_empty(),
                        egui::Button::new("Collect Dependencies"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_collect_dependencies(&ctx);
                }
            });

            ui.menu_button("Mesh", |ui| {
                let active_mesh = self.active_mesh_tab_info();
                let is_mesh_active = active_mesh.is_some();
                let is_editable_mesh = active_mesh.is_some_and(|(_, ro)| !ro);

                if ui
                    .add_enabled(
                        is_mesh_active,
                        egui::Button::new("Mesh Header / Terrain..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, _)) = active_mesh {
                        self.open_mesh_header_modal(key);
                    }
                }
                if ui
                    .add_enabled(is_mesh_active, egui::Button::new("Edit Map Actions..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, _)) = active_mesh {
                        self.ensure_mesh_session(key);
                        if let Some(session) = self.mesh_sessions.get_mut(&key) {
                            session.open_map_actions_popout();
                        }
                    }
                }
                if ui
                    .add_enabled(is_mesh_active, egui::Button::new("Bake Lightmap..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, _)) = active_mesh {
                        self.open_bake_lightmap_modal(key);
                    }
                }
                if ui
                    .add_enabled(is_mesh_active, egui::Button::new("Validate Map..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, _)) = active_mesh {
                        self.open_problems_drawer(key);
                    }
                }
                ui.separator();

                ui.checkbox(&mut self.viewport.options.show_colormap, "Show Colormap");
                ui.checkbox(
                    &mut self.viewport.options.show_terrain_type,
                    "Show Terrain Type",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_render_grid,
                    "Show Render Grid",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_physics_grid,
                    "Show Physics Grid",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_media_grid,
                    "Show Media Grid",
                );
                ui.separator();
                ui.checkbox(&mut self.viewport.options.show_water, "Show Water");
                ui.add_enabled(
                    self.viewport.options.show_water,
                    egui::Checkbox::new(&mut self.viewport.options.animate_water, "Animate Water"),
                );
                ui.checkbox(
                    &mut self.viewport.options.show_ground_sprites,
                    "Show Ground Sprites",
                );
                ui.separator();
                ui.label(RichText::new("Marker Display").small().strong());
                for mode in MarkerDisplayMode::ALL {
                    ui.radio_value(&mut self.viewport.options.marker_mode, mode, mode.label());
                }
                ui.separator();
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Render Height = Physical  (F1)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_f1_render_eq_physical(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Physical Height = Render  (F2)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_f2_physical_eq_render(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Auto-Set Media Terrain Type  (F3)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_f3_auto_media_terrain(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Raise Mesh Edges  (F5)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_f5_raise_edges(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
                if ui
                    .add_enabled(is_editable_mesh, egui::Button::new("Clear Pitch and Roll"))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        let mut acts = Vec::new();
                        if let Some(s) = self.mesh_sessions.get_mut(&key) {
                            s.run_clear_pitch_roll(&mut acts);
                        }
                        self.process_mesh_actions(&ctx, key, acts);
                    }
                }
                if let Some((key, _)) = active_mesh
                    && let Some(session) = self.mesh_sessions.get_mut(&key)
                {
                    ui.separator();
                    ui.radio_value(&mut session.brush.axis_mode, AxisMode::Local, "Local Axis");
                    ui.radio_value(&mut session.brush.axis_mode, AxisMode::World, "World Axis");
                    ui.checkbox(&mut session.show_palette_sidebar, "Show Marker Palette");
                }
                ui.separator();
                let mut map_actions_open = active_mesh
                    .and_then(|(key, _)| self.mesh_sessions.get(&key))
                    .is_some_and(MeshEditorSession::is_map_actions_open);
                if ui
                    .add_enabled(
                        is_mesh_active,
                        egui::Checkbox::new(&mut map_actions_open, "Show Map Actions Panel"),
                    )
                    .changed()
                    && let Some((key, _)) = active_mesh
                {
                    self.ensure_mesh_session(key);
                    if let Some(session) = self.mesh_sessions.get_mut(&key) {
                        if map_actions_open {
                            session.open_map_actions_docked();
                        } else {
                            session.close_map_actions();
                        }
                    }
                }
                if ui
                    .add_enabled(is_editable_mesh, egui::Button::new("Import Map Actions..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.trigger_import_map_actions(&ctx, key);
                    }
                }
                if ui
                    .add_enabled(is_mesh_active, egui::Button::new("Export Map Actions..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, _)) = active_mesh {
                        self.trigger_export_map_actions(&ctx, key);
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(is_mesh_active, egui::Button::new("Reset Camera"))
                    .clicked()
                {
                    ui.close();
                    self.viewport.reset_camera();
                }
                let mut details_open = active_mesh
                    .and_then(|(key, _)| self.mesh_sessions.get(&key))
                    .is_some_and(|s| s.bottom_drawer == MeshBottomDrawer::Details);
                if ui
                    .add_enabled(
                        is_mesh_active,
                        egui::Checkbox::new(&mut details_open, "Show Mesh Details Drawer"),
                    )
                    .changed()
                    && let Some((key, _)) = active_mesh
                {
                    self.ensure_mesh_session(key);
                    if let Some(session) = self.mesh_sessions.get_mut(&key) {
                        session.bottom_drawer = if details_open {
                            MeshBottomDrawer::Details
                        } else {
                            MeshBottomDrawer::None
                        };
                    }
                }
                let mut problems_open = active_mesh
                    .and_then(|(key, _)| self.mesh_sessions.get(&key))
                    .is_some_and(|s| s.bottom_drawer == MeshBottomDrawer::Problems);
                if ui
                    .add_enabled(
                        is_mesh_active,
                        egui::Checkbox::new(&mut problems_open, "Show Problems Drawer"),
                    )
                    .changed()
                    && let Some((key, _)) = active_mesh
                {
                    if problems_open {
                        self.open_problems_drawer(key);
                    } else if let Some(session) = self.mesh_sessions.get_mut(&key) {
                        session.bottom_drawer = MeshBottomDrawer::None;
                    }
                }
            });

            ui.menu_button("Import", |ui| {
                let active_mesh = self.active_mesh_tab_info();
                let is_editable_mesh = active_mesh.is_some_and(|(_, ro)| !ro);
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Import New Colormap..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.modal = Some(ModalDialog::ImportColormap {
                            mesh_key: key,
                            path: None,
                            quality: 85,
                            allow_resize: true,
                            error: None,
                        });
                    }
                }
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Import Displacement..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.modal = Some(ModalDialog::ImportDisplacement {
                            mesh_key: key,
                            path: None,
                            min_height_wu: 0.0,
                            max_height_wu: 16.0,
                            target_render: true,
                            target_physics: true,
                            modify_markers: true,
                            error: None,
                        });
                    }
                }
                if ui
                    .add_enabled(
                        is_editable_mesh,
                        egui::Button::new("Import Terrain Type Map..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.modal = Some(ModalDialog::ImportTerrainType {
                            mesh_key: key,
                            path: None,
                            error: None,
                        });
                    }
                }
                if ui
                    .add_enabled(is_editable_mesh, egui::Button::new("Import Media Map..."))
                    .clicked()
                {
                    ui.close();
                    if let Some((key, false)) = active_mesh {
                        self.modal = Some(ModalDialog::ImportMediaMap {
                            mesh_key: key,
                            path: None,
                            threshold: 128,
                            constant_mode: true,
                            constant_height_wu: 0.0,
                            min_height_wu: -2.0,
                            max_height_wu: 2.0,
                            clear_below: true,
                            error: None,
                        });
                    }
                }
            });

            ui.menu_button("Textures", |ui| {
                if ui.button("Collapse Terrain Detail...").clicked() {
                    ui.close();
                    self.open_collapse_detail_modal(None);
                }
            });

            ui.menu_button("Run", |ui| {
                let can_run = self.validation.is_valid() && self.running.is_none();
                if ui
                    .add_enabled(can_run, egui::Button::new("Test in Mandrake"))
                    .clicked()
                {
                    ui.close();
                    self.launch_test_in_mandrake(&ctx, None);
                }
                let mesh_id = self.current_selected_mesh();
                let mesh_label = match mesh_id {
                    Some(id) => format!("Test Mesh '{id}' in Mandrake"),
                    None => "Test Selected Mesh in Mandrake".to_owned(),
                };
                if ui
                    .add_enabled(can_run && mesh_id.is_some(), egui::Button::new(mesh_label))
                    .clicked()
                {
                    ui.close();
                    self.launch_test_in_mandrake(&ctx, mesh_id);
                }
                ui.separator();
                let can_run_m2 = self.running.is_none()
                    && mesh_id.is_some()
                    && self.m2_context.is_some();
                let m2_label = match mesh_id {
                    Some(id) => format!("Test '{id}' in Myth II"),
                    None => "Test in Myth II".to_owned(),
                };
                if ui
                    .add_enabled(can_run_m2, egui::Button::new(m2_label))
                    .clicked()
                {
                    ui.close();
                    if let Some(id) = mesh_id {
                        self.launch_test_in_myth2(&ctx, id, false);
                    }
                }
                let active_mesh = self.active_mesh_tab_info().map(|(k, _)| k);
                if ui
                    .add_enabled(
                        can_run_m2 && active_mesh.is_some() && self.catalog.is_some(),
                        egui::Button::new("Test Balance Overlay in Myth II"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(id) = mesh_id {
                        self.launch_test_in_myth2(&ctx, id, true);
                    }
                }
            });

            ui.menu_button("View", |ui| {
                let palette = BallisticPalette::for_ui(ui);
                ui.checkbox(&mut self.show_all_tags_panel, "All Tags Panel");
                ui.checkbox(&mut self.show_active_plugin_panel, "Active Plugin Panel");
                let mut m2_mode = self.m2_target_mode;
                if ui
                    .checkbox(&mut m2_mode, "Myth II Target Mode")
                    .on_hover_text(
                        "Preview Myth II 2D unit sprites, Myth II unit trading point budgets, M3-in-M2 linter rules, and Myth II pack/balance export",
                    )
                    .changed()
                {
                    self.set_m2_target_mode(m2_mode);
                }
                ui.separator();
                ui.label(
                    RichText::new("Game Mode")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
                for game in crate::theme::EditorGame::ALL {
                    let selected = self.editor_game == game;
                    if ui.selectable_label(selected, game.full_name()).clicked() && !selected {
                        self.set_editor_game(game);
                        ui.close();
                    }
                }
                ui.separator();
                ui.label(
                    RichText::new("Theme")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
                let mut picked_theme = None;
                for theme in BallisticTheme::ALL {
                    let selected = self.active_theme == theme;
                    if ui.selectable_label(selected, theme.label()).clicked()
                        && (!selected || self.saved_theme != theme)
                    {
                        picked_theme = Some(theme);
                        ui.close();
                    }
                }
                if let Some(theme) = picked_theme {
                    self.select_theme(&ctx, theme);
                }
            });

            ui.menu_button("Help", |ui| {
                if ui.button("About Mandrake Ballistic").clicked() {
                    ui.close();
                    self.modal = Some(ModalDialog::About);
                }
            });

            self.render_menu_theme_switcher(ui, &ctx);
        });
    }

    fn render_m2_menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New Plugin  (Ctrl+N)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::M2NewPlugin, &ctx);
                }
                if ui.button("Open Plugin...  (Ctrl+O)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::M2OpenPlugin, &ctx);
                }
                ui.separator();
                if ui.button("Save  (Ctrl+S)").clicked() {
                    ui.close();
                    self.trigger_save_m2_plugin(&ctx, false);
                }
                if ui.button("Save As...  (Ctrl+Shift+S)").clicked() {
                    ui.close();
                    self.trigger_save_m2_plugin(&ctx, true);
                }
                ui.separator();
                if ui.button("Load Preset...").clicked() {
                    ui.close();
                    self.trigger_open_m2_preset(&ctx);
                }
                if ui.button("Export Preset...").clicked() {
                    ui.close();
                    self.trigger_save_m2_preset(&ctx);
                }
                ui.separator();
                if ui.button("Select Myth II Folder...").clicked() {
                    ui.close();
                    self.trigger_pick_myth2_folder(&ctx);
                }
                if ui.button("Select Myth III Folder...").clicked() {
                    ui.close();
                    self.trigger_pick_folder(&ctx);
                }
                if ui.button("Reload Catalog  (Ctrl+R)").clicked() {
                    ui.close();
                    if let Some(dir) = self.myth2_dir.clone() {
                        self.reload_m2_catalog(&dir);
                    } else {
                        self.error_banner = Some("Select a Myth II folder first".to_owned());
                    }
                }
                ui.separator();
                if ui.button("Quit  (Ctrl+Q)").clicked() {
                    ui.close();
                    self.request_guarded_action(PendingAction::Quit, &ctx);
                }
            });

            ui.menu_button("Edit", |ui| {
                let active_tag = self.active_m2_tag_editor_info();
                let (can_undo, can_redo) = match active_tag {
                    Some((key, false)) => self
                        .m2_studio
                        .tag_editors
                        .get(&key)
                        .map_or((false, false), |e| (e.can_undo(), e.can_redo())),
                    _ => (false, false),
                };
                if ui
                    .add_enabled(can_undo, egui::Button::new("Undo  (Ctrl+Z)"))
                    .clicked()
                {
                    ui.close();
                    if let Some((tag_key, false)) = active_tag
                        && let Some(editor) = self.m2_studio.tag_editors.get_mut(&tag_key)
                        && editor.undo()
                    {
                        self.status_message = format!("Undid edit to {tag_key}");
                        ctx.request_repaint();
                    }
                }
                if ui
                    .add_enabled(can_redo, egui::Button::new("Redo  (Ctrl+Y)"))
                    .clicked()
                {
                    ui.close();
                    if let Some((tag_key, false)) = active_tag
                        && let Some(editor) = self.m2_studio.tag_editors.get_mut(&tag_key)
                        && editor.redo()
                    {
                        self.status_message = format!("Redid edit to {tag_key}");
                        ctx.request_repaint();
                    }
                }
            });

            ui.menu_button("Tag", |ui| {
                let selected_any = self.m2_studio.selected_catalog_tag;
                if ui
                    .add_enabled(
                        selected_any.is_some() && self.m2_studio.catalog.is_some(),
                        egui::Button::new("Copy Selected to Plugin"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(key) = selected_any {
                        self.copy_m2_tag_to_project(key);
                    }
                }
                ui.separator();
                if ui.button("Find Tag  (Ctrl+F)").clicked() {
                    ui.close();
                    self.show_all_tags_panel = true;
                    self.m2_studio.focus_search = true;
                }
            });

            ui.menu_button("Run", |ui| {
                let can_run = self.myth2_dir.is_some()
                    && self.m2_studio.selected_map.is_some()
                    && self.running.is_none();
                let label = match self.m2_studio.selected_map {
                    Some(id) => format!(
                        "Test '{}' in Mandrake",
                        crate::m2_studio::tag_editor::decode_fourcc_mac_roman(id)
                    ),
                    None => "Test in Mandrake".to_owned(),
                };
                if ui.add_enabled(can_run, egui::Button::new(label)).clicked() {
                    ui.close();
                    self.launch_m2_test_in_mandrake(&ctx);
                }
            });

            ui.menu_button("View", |ui| {
                let palette = BallisticPalette::for_ui(ui);
                ui.checkbox(&mut self.show_all_tags_panel, "Tag Browser");
                ui.checkbox(&mut self.m2_studio.show_preset_studio, "Preset Studio");
                ui.checkbox(&mut self.m2_studio.show_linter_drawer, "Map Linter");
                ui.separator();
                ui.checkbox(&mut self.viewport.options.show_colormap, "Show Colormap");
                ui.checkbox(
                    &mut self.viewport.options.show_terrain_type,
                    "Show Terrain Type",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_render_grid,
                    "Show Render Grid",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_physics_grid,
                    "Show Physics Grid",
                );
                ui.checkbox(
                    &mut self.viewport.options.show_media_grid,
                    "Show Media Grid",
                );
                ui.checkbox(&mut self.viewport.options.show_water, "Show Water");
                ui.add_enabled(
                    self.viewport.options.show_water,
                    egui::Checkbox::new(&mut self.viewport.options.animate_water, "Animate Water"),
                );
                ui.separator();
                ui.label(
                    RichText::new("Game Mode")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
                for game in crate::theme::EditorGame::ALL {
                    let selected = self.editor_game == game;
                    if ui.selectable_label(selected, game.full_name()).clicked() && !selected {
                        self.set_editor_game(game);
                        ui.close();
                    }
                }
                ui.separator();
                ui.label(
                    RichText::new("Theme")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                );
                let mut picked_theme = None;
                for theme in BallisticTheme::ALL {
                    let selected = self.active_theme == theme;
                    if ui.selectable_label(selected, theme.label()).clicked()
                        && (!selected || self.saved_theme != theme)
                    {
                        picked_theme = Some(theme);
                        ui.close();
                    }
                }
                if let Some(theme) = picked_theme {
                    self.select_theme(&ctx, theme);
                }
            });

            ui.menu_button("Help", |ui| {
                if ui.button("About Mandrake Ballistic").clicked() {
                    ui.close();
                    self.modal = Some(ModalDialog::About);
                }
            });

            self.render_menu_theme_switcher(ui, &ctx);
        });
    }

    fn render_menu_theme_switcher(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let palette = BallisticPalette::for_ui(ui);
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = Vec2::new(6.0, 2.0);
            let mut picked_theme = None;
            for theme in BallisticTheme::ALL.into_iter().rev() {
                let selected = self.active_theme == theme;
                if ui
                    .selectable_label(selected, RichText::new(theme.label()).small())
                    .clicked()
                    && (!selected || self.saved_theme != theme)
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
                self.select_theme(ctx, theme);
            }
        });
    }

    pub(super) fn render_toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        ui.horizontal_wrapped(|ui| {
            self.render_game_switcher(ui);
            ui.separator();
            if ui.button("New").clicked() {
                self.request_guarded_action(PendingAction::NewPlugin, &ctx);
            }
            if ui.button("Open").clicked() {
                self.request_guarded_action(PendingAction::OpenPlugin, &ctx);
            }
            let save_label = if self.project.dirty { "Save *" } else { "Save" };
            let save_btn = if self.project.dirty {
                egui::Button::new(
                    RichText::new(save_label)
                        .strong()
                        .color(palette.primary_btn_text),
                )
                .fill(palette.primary_btn_bg)
            } else {
                egui::Button::new(save_label)
            };
            if ui.add(save_btn).clicked() {
                self.trigger_save(&ctx, None);
            }
            if ui.button("Properties").clicked() {
                self.open_plugin_properties_modal();
            }

            ui.separator();

            if ui.button("+ New Mesh").clicked() {
                self.open_new_mesh_modal();
            }
            if ui.button("+ Create Tag").clicked() {
                self.modal = Some(ModalDialog::CreateTag {
                    group_index: 0,
                    id_input: "new1".to_owned(),
                    name_input: "new tag".to_owned(),
                    error: None,
                });
            }
            if ui
                .add_enabled(
                    self.catalog.is_some() && !self.project.tags.is_empty(),
                    egui::Button::new("Collect Deps"),
                )
                .clicked()
            {
                self.run_collect_dependencies(&ctx);
            }

            ui.separator();

            let can_run = self.validation.is_valid() && self.running.is_none();
            let mesh_id = self.current_selected_mesh();
            let test_label = if self.running.is_some() {
                "Running Mandrake...".to_owned()
            } else if let Some(id) = mesh_id {
                format!("Test '{id}' in Mandrake")
            } else {
                "Test in Mandrake".to_owned()
            };
            let (run_fill, run_text) = if can_run {
                (palette.run_btn_bg, palette.run_btn_text)
            } else {
                (palette.run_btn_disabled_bg, palette.run_btn_disabled_text)
            };
            let run_btn = egui::Button::new(RichText::new(test_label).strong().color(run_text))
                .fill(run_fill);
            if ui.add_enabled(can_run, run_btn).clicked() {
                self.launch_test_in_mandrake(&ctx, mesh_id);
            }

            ui.separator();
            ui.toggle_value(&mut self.show_all_tags_panel, "All Tags");
            ui.toggle_value(&mut self.show_active_plugin_panel, "Active Plugin");

            ui.separator();
            let mut m2_toggle = self.m2_target_mode;
            let m2_btn = if m2_toggle {
                egui::Button::new(
                    RichText::new("Myth II Target")
                        .strong()
                        .color(palette.primary_btn_text),
                )
                .fill(palette.primary_btn_bg)
            } else {
                egui::Button::new("Myth II Target")
            };
            if ui
                .add(m2_btn)
                .on_hover_text(
                    "Toggle Myth II Target Mode (Myth II unit picker, team point budgets, 2D sprites on 3D terrain, M3-in-M2 linter & export)",
                )
                .clicked()
            {
                m2_toggle = !m2_toggle;
                self.set_m2_target_mode(m2_toggle);
            }

            if self.m2_target_mode {
                let can_test_m2 = self.running.is_none()
                    && mesh_id.is_some()
                    && self.m2_context.is_some();
                let m2_test_lbl = match mesh_id {
                    Some(id) => format!("Test '{id}' in Myth II"),
                    None => "Test in Myth II".to_owned(),
                };
                let (m2_fill, m2_fg) = if can_test_m2 {
                    (palette.run_btn_bg, palette.run_btn_text)
                } else {
                    (palette.run_btn_disabled_bg, palette.run_btn_disabled_text)
                };
                if ui
                    .add_enabled(
                        can_test_m2,
                        egui::Button::new(RichText::new(m2_test_lbl).strong().color(m2_fg))
                            .fill(m2_fill),
                    )
                    .on_hover_text(
                        "Stage pack/overlay into <mandrake_dir>/m3_maps/ and launch mandrake --m3-map",
                    )
                    .clicked()
                    && let Some(id) = mesh_id
                {
                    self.launch_test_in_myth2(&ctx, id, false);
                }

                ui.menu_button("Export M2", |ui| {
                    let has_tags = !self.project.tags.is_empty();
                    if ui
                        .add_enabled(
                            has_tags,
                            egui::Button::new("M3-Dependent Plugin (.tag)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.trigger_export_m2_dependent_plugin(&ctx);
                    }
                    if ui
                        .add_enabled(
                            has_tags,
                            egui::Button::new("Self-Contained Pack (.tag)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.trigger_export_m2_self_contained_pack(&ctx);
                    }
                    let active_mesh = self.active_mesh_tab_info().map(|(k, _)| k);
                    if ui
                        .add_enabled(
                            active_mesh.is_some() && self.m2_context.is_some(),
                            egui::Button::new("Balance Overlay (.m3m2.toml)..."),
                        )
                        .clicked()
                    {
                        ui.close();
                        if let Some(key) = active_mesh {
                            self.trigger_export_m2_balance_overlay(&ctx, key);
                        }
                    }
                });
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Browse Folder...").clicked() {
                    self.trigger_pick_folder(&ctx);
                }
                if self.m2_target_mode {
                    if let Some(m2_ctx) = &self.m2_context {
                        badge(
                            ui,
                            &format!("Myth II ({} units)", m2_ctx.units().len()),
                            palette.badge_valid_bg,
                            palette.badge_text,
                        );
                    } else {
                        if ui.small_button("Myth II Folder...").clicked() {
                            self.trigger_pick_myth2_folder(&ctx);
                        }
                        badge(
                            ui,
                            "No Myth II Folder",
                            palette.badge_unconfigured_bg,
                            palette.badge_text,
                        );
                    }
                }
                match &self.validation {
                    DataDirValidation::Valid {
                        ballistic_plugin, ..
                    } => {
                        if ballistic_plugin.is_some() {
                            badge(
                                ui,
                                "ballistic.tag",
                                palette.badge_ballistic_bg,
                                palette.badge_text,
                            );
                        }
                        badge(
                            ui,
                            "Myth III Valid",
                            palette.badge_valid_bg,
                            palette.badge_text,
                        );
                    }
                    DataDirValidation::Unconfigured => {
                        badge(
                            ui,
                            "No Myth III Folder",
                            palette.badge_unconfigured_bg,
                            palette.badge_text,
                        );
                    }
                    DataDirValidation::Invalid { .. } => {
                        badge(
                            ui,
                            "Invalid Folder",
                            palette.badge_invalid_bg,
                            palette.badge_text,
                        );
                    }
                }
            });
        });
    }

    pub(super) fn render_catalog_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        ui.heading("All Tags");
        ui.add_space(4.0);

        let panel_w = ui.available_width();
        ui.horizontal(|ui| {
            let text_w = (panel_w - 68.0).max(80.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("Search name, ID, group (Ctrl+F)")
                    .desired_width(text_w),
            );
            if self.focus_search {
                resp.request_focus();
                self.focus_search = false;
            }
            if ui
                .add_enabled(!self.search_query.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                self.search_query.clear();
            }
        });

        ui.horizontal_wrapped(|ui| {
            for (filter, label) in [
                (OriginFilter::All, "All"),
                (OriginFilter::Base, "Base"),
                (OriginFilter::Patch, "Patch"),
                (OriginFilter::Plugin, "Plugin"),
                (OriginFilter::Local, "Local"),
            ] {
                if ui
                    .selectable_label(self.origin_filter == filter, label)
                    .clicked()
                {
                    self.origin_filter = filter;
                }
            }
        });
        ui.separator();

        if self.catalog.is_none() {
            ui.add_space(12.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Select a valid Myth III data folder to browse tags.")
                        .color(palette.muted_text),
                )
                .wrap(),
            );
            return;
        }

        let cache_hit = self.catalog_group_cache.as_ref().is_some_and(|c| {
            c.catalog_generation == self.catalog_generation
                && c.origin_filter == self.origin_filter
                && c.search_query == self.search_query
        });
        if !cache_hit && let Some(catalog) = self.catalog.as_ref() {
            let filtered = catalog.filter_tags(&self.search_query, None, Some(self.origin_filter));
            let mut by_group: HashMap<FourCC, Vec<(TagKey, String, TagOrigin)>> = HashMap::new();
            for entry in filtered {
                by_group.entry(entry.key.group).or_default().push((
                    entry.key,
                    entry.name.clone(),
                    entry.origin.clone(),
                ));
            }
            let mut groups: Vec<CachedCatalogGroup> = by_group
                .into_iter()
                .map(|(group, items)| CachedCatalogGroup { group, items })
                .collect();
            groups.sort_by(|a, b| a.group.as_bytes().cmp(b.group.as_bytes()));
            self.catalog_group_cache = Some(CatalogGroupCache {
                catalog_generation: self.catalog_generation,
                search_query: self.search_query.clone(),
                origin_filter: self.origin_filter,
                groups,
            });
        }

        let mut click_inspect: Option<TagKey> = None;
        let mut click_copy: Option<TagKey> = None;
        let mut click_duplicate: Option<TagKey> = None;
        let mut click_test_mesh: Option<FourCC> = None;

        let auto_open = !self.search_query.trim().is_empty();
        let groups = self
            .catalog_group_cache
            .as_ref()
            .map_or(&[][..], |c| c.groups.as_slice());

        let panel_w = ui.available_width();
        egui::ScrollArea::vertical()
            .id_salt("all_tags_scroll")
            .max_width(panel_w)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(panel_w);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                if groups.is_empty() {
                    ui.label(RichText::new("No matching tags").color(palette.muted_text));
                    return;
                }
                for entry in groups {
                    let group = entry.group;
                    let items = &entry.items;
                    let header_text = format!(
                        "{} — {} ({})",
                        group.as_str(),
                        group_display_name(group),
                        items.len()
                    );
                    egui::CollapsingHeader::new(RichText::new(header_text).strong())
                        .id_salt(("cat_group", group.0))
                        .default_open(auto_open)
                        .show(ui, |ui| {
                            for (key, name, origin) in items {
                                let in_project = self.project.contains(*key);
                                let selected = self.selected_catalog_tag == Some(*key);
                                ui.horizontal(|ui| {
                                    let row_label = format!("[{}] {}", key.id, name);
                                    let resp = ui.selectable_label(selected, row_label);
                                    if resp.clicked() {
                                        click_inspect = Some(*key);
                                    }
                                    if resp.double_clicked() {
                                        click_copy = Some(*key);
                                    }
                                    resp.context_menu(|ui| {
                                        if ui.button("Inspect").clicked() {
                                            click_inspect = Some(*key);
                                            ui.close();
                                        }
                                        if ui.button("Copy to Active Plugin").clicked() {
                                            click_copy = Some(*key);
                                            ui.close();
                                        }
                                        if ui.button("Duplicate into Plugin...").clicked() {
                                            click_duplicate = Some(*key);
                                            ui.close();
                                        }
                                        if key.group == FourCC(*b"mesh")
                                            && ui.button("Test Mesh in Mandrake").clicked()
                                        {
                                            click_test_mesh = Some(key.id);
                                            ui.close();
                                        }
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if in_project {
                                                badge(
                                                    ui,
                                                    "Proj",
                                                    palette.origin_color(&TagOrigin::Project),
                                                    palette.badge_text,
                                                );
                                            }
                                            badge(
                                                ui,
                                                origin.short_label(),
                                                palette.origin_color(origin),
                                                palette.badge_text,
                                            );
                                        },
                                    );
                                });
                            }
                        });
                }
            });

        if let Some(key) = click_inspect {
            self.selected_catalog_tag = Some(key);
            self.open_or_focus_tab(&ctx, key);
        }
        if let Some(key) = click_copy {
            self.copy_tag_to_project(&ctx, key);
        }
        if let Some(key) = click_duplicate {
            self.open_duplicate_modal(key);
        }
        if let Some(mesh_id) = click_test_mesh {
            self.launch_test_in_mandrake(&ctx, Some(mesh_id));
        }
    }

    pub(super) fn render_project_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        ui.horizontal(|ui| {
            let title = if self.project.dirty {
                format!("{} *", self.project.name)
            } else {
                self.project.name.clone()
            };
            ui.heading(title);
        });
        let path_text = self
            .project
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Unsaved .tag project".to_owned());
        ui.label(RichText::new(path_text).small().color(palette.muted_text));
        ui.label(
            RichText::new(format!(
                "{} tag(s)  |  {} map entry tag(s)",
                self.project.tags.len(),
                self.project.entry_tags.len()
            ))
            .small()
            .color(palette.secondary_text),
        );
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            if ui.button("New").clicked() {
                self.modal = Some(ModalDialog::CreateTag {
                    group_index: 0,
                    id_input: "new1".to_owned(),
                    name_input: "new tag".to_owned(),
                    error: None,
                });
            }
            if ui
                .add_enabled(
                    self.selected_catalog_tag.is_some() && self.catalog.is_some(),
                    egui::Button::new("Copy"),
                )
                .clicked()
                && let Some(key) = self.selected_catalog_tag
            {
                self.copy_tag_to_project(&ctx, key);
            }
            let selected_proj = self.selected_project_tag;
            if ui
                .add_enabled(selected_proj.is_some(), egui::Button::new("Dup"))
                .clicked()
                && let Some(key) = selected_proj
            {
                self.open_duplicate_modal(key);
            }
            if ui
                .add_enabled(selected_proj.is_some(), egui::Button::new("Info"))
                .clicked()
                && let Some(key) = selected_proj
            {
                self.open_tag_info_modal(key);
            }
            if ui
                .add_enabled(selected_proj.is_some(), egui::Button::new("Del"))
                .clicked()
                && let Some(key) = selected_proj
            {
                self.delete_project_tag(&ctx, key);
            }
            if ui
                .add_enabled(
                    self.catalog.is_some() && !self.project.tags.is_empty(),
                    egui::Button::new("Deps"),
                )
                .clicked()
            {
                self.run_collect_dependencies(&ctx);
            }
        });

        ui.add_space(4.0);
        let search_w = (ui.available_width() - 12.0).max(80.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.project_search)
                .hint_text("Filter plugin tags...")
                .desired_width(search_w),
        );
        ui.separator();

        let needle = self.project_search.trim().to_ascii_lowercase();
        let mut items: Vec<(TagKey, String, usize)> = self
            .project
            .tags
            .iter()
            .filter_map(|t| {
                let key = TagKey::new(t.header.tag_type, t.header.tag_id);
                let name = t.header.name_as_str().into_owned();
                if !needle.is_empty()
                    && !name.to_ascii_lowercase().contains(&needle)
                    && !key.id.as_str().to_ascii_lowercase().contains(&needle)
                    && !key.group.as_str().to_ascii_lowercase().contains(&needle)
                {
                    return None;
                }
                Some((key, name, t.data.len()))
            })
            .collect();
        items.sort_by(|a, b| {
            a.0.group
                .as_bytes()
                .cmp(b.0.group.as_bytes())
                .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
                .then_with(|| a.0.id.as_bytes().cmp(b.0.id.as_bytes()))
        });

        let mut open_key = None;
        let mut info_key = None;
        let mut dup_key = None;
        let mut del_key = None;

        let list_w = ui.available_width();
        let list_height = (ui.available_height() - 120.0).max(120.0);
        egui::ScrollArea::vertical()
            .id_salt("project_tags_scroll")
            .max_width(list_w)
            .max_height(list_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(list_w);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                if items.is_empty() {
                    ui.label(
                        RichText::new(
                            "Active plugin is empty.\nCopy tags from All Tags or click New.",
                        )
                        .color(palette.muted_text),
                    );
                    return;
                }
                for (key, name, size) in items {
                    let selected = self.selected_project_tag == Some(key);
                    ui.horizontal(|ui| {
                        let resp = ui.selectable_label(
                            selected,
                            format!("[{}:{}] {}", key.group, key.id, name),
                        );
                        if resp.clicked() {
                            open_key = Some(key);
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Inspect").clicked() {
                                open_key = Some(key);
                                ui.close();
                            }
                            if ui.button("Tag Info (Rename / Re-ID)...").clicked() {
                                info_key = Some(key);
                                ui.close();
                            }
                            if ui.button("Duplicate...").clicked() {
                                dup_key = Some(key);
                                ui.close();
                            }
                            if ui.button("Delete").clicked() {
                                del_key = Some(key);
                                ui.close();
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format_bytes(size))
                                    .small()
                                    .color(palette.muted_text),
                            );
                        });
                    });
                }
            });

        if let Some(key) = open_key {
            self.selected_project_tag = Some(key);
            self.open_or_focus_tab(&ctx, key);
        }
        if let Some(key) = info_key {
            self.open_tag_info_modal(key);
        }
        if let Some(key) = dup_key {
            self.open_duplicate_modal(key);
        }
        if let Some(key) = del_key {
            self.delete_project_tag(&ctx, key);
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Map Entries").strong());
            if ui.small_button("Edit...").clicked() {
                self.open_plugin_properties_modal();
            }
            if ui.small_button("Sync").clicked() {
                self.project.sync_entry_tags_from_meshes();
                self.status_message = format!(
                    "Synced {} map entry tag(s) from meshes",
                    self.project.entry_tags.len()
                );
            }
        });

        let entries_w = ui.available_width();
        egui::ScrollArea::vertical()
            .id_salt("entry_tags_summary_scroll")
            .max_width(entries_w)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(entries_w);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                if self.project.entry_tags.is_empty() {
                    ui.label(
                        RichText::new("No map entries")
                            .small()
                            .color(palette.muted_text),
                    );
                } else {
                    for entry in &self.project.entry_tags {
                        let disp = m3_entry_tag_display_name(entry);
                        ui.label(
                            RichText::new(format!("[{}] {}", entry.tag_id, disp))
                                .small()
                                .color(palette.body_text),
                        );
                    }
                }
            });
    }

    pub(super) fn render_status_bar(&self, ui: &mut egui::Ui) {
        let palette = BallisticPalette::for_ui(ui);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(&self.status_message)
                    .small()
                    .color(palette.secondary_text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.editor_game == crate::theme::EditorGame::Myth2 {
                    let cat_count = self
                        .m2_studio
                        .catalog
                        .as_ref()
                        .map_or(0, |c| c.entries().len());
                    let map_count = self
                        .m2_studio
                        .catalog
                        .as_ref()
                        .map_or(0, |c| c.maps().len());
                    ui.label(
                        RichText::new(format!(
                            "Myth II Catalog: {cat_count} tags ({map_count} maps)  |  Plugin: {} tags",
                            self.m2_studio.plugin_project.tags.len()
                        ))
                        .small()
                        .color(palette.muted_text),
                    );
                } else {
                    let catalog_count = self.catalog.as_ref().map_or(0, TagCatalog::total_tags);
                    ui.label(
                        RichText::new(format!(
                            "Catalog: {catalog_count} tags  |  Plugin: {} tags",
                            self.project.tags.len()
                        ))
                        .small()
                        .color(palette.muted_text),
                    );
                }
            });
        });
    }
}
