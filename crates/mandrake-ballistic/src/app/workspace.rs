use super::*;

impl BallisticApp {
    pub(super) fn render_central_workspace(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        if let Some(err) = self.error_banner.clone() {
            egui::Frame::new()
                .fill(palette.error_banner_bg)
                .stroke(Stroke::new(1.0, palette.error_banner_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&err)
                                .strong()
                                .color(palette.error_banner_text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.error_banner = None;
                                self.launch_error_detail = None;
                            }
                        });
                    });
                    if let Some(detail) = &self.launch_error_detail {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(detail)
                                .monospace()
                                .small()
                                .color(palette.error_banner_detail_text),
                        );
                    }
                });
            ui.add_space(6.0);
        }

        if self.open_tabs.is_empty() {
            self.render_welcome_pane(ui);
            return;
        }

        let mut close_idx: Option<usize> = None;
        ui.horizontal_wrapped(|ui| {
            for (idx, tab) in self.open_tabs.iter().enumerate() {
                let is_active = self.active_tab == Some(idx);
                let label = format!("[{}:{}] {}", tab.key.group, tab.key.id, tab.name);
                ui.horizontal(|ui| {
                    if ui.selectable_label(is_active, label).clicked() {
                        self.active_tab = Some(idx);
                    }
                    if ui.small_button("x").clicked() {
                        close_idx = Some(idx);
                    }
                });
                ui.separator();
            }
        });
        ui.separator();

        if let Some(idx) = close_idx {
            let removed = self.open_tabs.remove(idx);
            self.mesh_sessions.remove(&removed.key);
            self.tag_editors.remove(&removed.key);
            if self.open_tabs.is_empty() {
                self.active_tab = None;
                return;
            }
            if let Some(active) = self.active_tab {
                if active == idx {
                    self.active_tab = Some(idx.min(self.open_tabs.len() - 1));
                } else if active > idx {
                    self.active_tab = Some(active - 1);
                }
            }
        }

        let Some(active_idx) = self.active_tab else {
            return;
        };
        let Some(tab) = self.open_tabs.get(active_idx).cloned() else {
            return;
        };

        let mut copy_to_project = false;
        let mut open_info = false;
        let mut open_dup = false;
        let mut test_mesh = false;
        let mut open_ref: Option<TagKey> = None;

        if tab.key.group == FourCC(*b"mesh") {
            let has_session = self.ensure_mesh_session(tab.key);
            let is_read_only = tab.origin.is_read_only();
            if has_session
                && let Some(wait) = self
                    .mesh_sessions
                    .get(&tab.key)
                    .and_then(|s| s.debounced_lint_wait(Instant::now()))
            {
                if wait.is_zero() {
                    let _ = self.refresh_mesh_lint(tab.key);
                } else {
                    ctx.request_repaint_after(wait);
                }
            }
            let colormap_access = self.colormap_access_for_mesh(tab.key);

            ui.horizontal_wrapped(|ui| {
                ui.heading(format!("{} — {}", tab.key, tab.name));
                badge(
                    ui,
                    &tab.origin.display_label(),
                    palette.origin_color(&tab.origin),
                    palette.badge_text,
                );
                badge(
                    ui,
                    &format!("{}  |  v{}", format_bytes(tab.byte_len), tab.version),
                    palette.meta_badge_bg,
                    palette.meta_badge_text,
                );
                if is_read_only {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Copy Mesh to Active Plugin to Edit")
                                    .strong()
                                    .color(palette.primary_btn_text),
                            )
                            .fill(palette.primary_btn_bg)
                            .small(),
                        )
                        .clicked()
                    {
                        copy_to_project = true;
                    }
                } else if ui.small_button("Tag Info...").clicked() {
                    open_info = true;
                }
                if ui.small_button("Duplicate...").clicked() {
                    open_dup = true;
                }
                if ui.small_button("Header...").clicked() {
                    self.open_mesh_header_modal(tab.key);
                }
                if !is_read_only {
                    ui.menu_button("Import", |ui| {
                        if ui.button("New Colormap...").clicked() {
                            ui.close();
                            self.modal = Some(ModalDialog::ImportColormap {
                                mesh_key: tab.key,
                                path: None,
                                quality: 85,
                                allow_resize: true,
                                error: None,
                            });
                        }
                        if ui.button("Displacement...").clicked() {
                            ui.close();
                            self.modal = Some(ModalDialog::ImportDisplacement {
                                mesh_key: tab.key,
                                path: None,
                                min_height_wu: 0.0,
                                max_height_wu: 16.0,
                                target_render: true,
                                target_physics: true,
                                modify_markers: true,
                                error: None,
                            });
                        }
                        if ui.button("Terrain Type Map...").clicked() {
                            ui.close();
                            self.modal = Some(ModalDialog::ImportTerrainType {
                                mesh_key: tab.key,
                                path: None,
                                error: None,
                            });
                        }
                        if ui.button("Media Map...").clicked() {
                            ui.close();
                            self.modal = Some(ModalDialog::ImportMediaMap {
                                mesh_key: tab.key,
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
                    });
                }
                if has_session && let Some(session) = self.mesh_sessions.get_mut(&tab.key) {
                    ui.toggle_value(&mut session.show_palette_sidebar, "Palettes");
                    let map_actions_open = session.is_map_actions_open();
                    if ui
                        .selectable_label(map_actions_open, "Map Actions")
                        .clicked()
                    {
                        if map_actions_open {
                            session.close_map_actions();
                        } else {
                            session.open_map_actions_docked();
                        }
                    }
                    let details_open = session.bottom_drawer == MeshBottomDrawer::Details;
                    if ui.selectable_label(details_open, "Mesh Details").clicked() {
                        session.bottom_drawer = if details_open {
                            MeshBottomDrawer::None
                        } else {
                            MeshBottomDrawer::Details
                        };
                    }
                    let problems_open = session.bottom_drawer == MeshBottomDrawer::Problems;
                    let (err_cnt, warn_cnt) = session
                        .lint_report
                        .as_ref()
                        .map_or((0, 0), |r| (r.error_count(), r.warning_count()));
                    let mut request_immediate_lint = false;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        if ui.selectable_label(problems_open, "Problems").clicked() {
                            session.bottom_drawer = if problems_open {
                                MeshBottomDrawer::None
                            } else {
                                request_immediate_lint = true;
                                MeshBottomDrawer::Problems
                            };
                        }
                        if err_cnt > 0 {
                            badge(
                                ui,
                                &format!("{err_cnt}E"),
                                palette.badge_invalid_bg,
                                palette.badge_text,
                            );
                        }
                        if warn_cnt > 0 {
                            badge(
                                ui,
                                &format!("{warn_cnt}W"),
                                palette.badge_unconfigured_bg,
                                palette.badge_text,
                            );
                        }
                        if err_cnt == 0 && warn_cnt == 0 {
                            badge(ui, "0", palette.badge_valid_bg, palette.badge_text);
                        }
                    });
                    if request_immediate_lint {
                        session.lint_dirty_since = None;
                    }
                }
                if ui
                    .add_enabled(
                        self.validation.is_valid() && self.running.is_none(),
                        egui::Button::new("Test Mesh in Mandrake").small(),
                    )
                    .clicked()
                {
                    test_mesh = true;
                }
            });
            ui.add_space(4.0);

            if let Some(m2_err) = self.m2_status_error.clone()
                && self.m2_target_mode
            {
                egui::Frame::new()
                    .fill(palette.warn_banner_bg)
                    .stroke(Stroke::new(1.0, palette.warn_banner_border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&m2_err)
                                    .small()
                                    .color(palette.warn_banner_text),
                            );
                            if ui.small_button("Select Myth II Folder...").clicked() {
                                self.trigger_pick_myth2_folder(&ctx);
                            }
                        });
                    });
                ui.add_space(4.0);
            }

            self.viewport.render_toolbar(ui);
            if self.viewport.options.show_terrain_type {
                ui.add_space(4.0);
                MeshViewport::render_terrain_type_legend(ui);
            }
            ui.add_space(4.0);

            if self.viewport.needs_load(tab.key, self.catalog_revision) {
                match self.project.resolve_tag(self.catalog.as_ref(), tab.key) {
                    Ok((_, _, mesh_bytes)) => {
                        let project = &self.project;
                        let catalog = self.catalog.as_ref();
                        self.viewport.ensure_mesh_loaded(
                            tab.key,
                            self.catalog_revision,
                            || project.effective_archive(catalog),
                            &mesh_bytes,
                            self.game_dir.as_deref(),
                        );
                        self.m2_sprites_synced_key = None;
                    }
                    Err(e) => {
                        self.error_banner = Some(format!("Failed to load mesh {}: {e}", tab.key));
                    }
                }
            }
            self.sync_viewport_m2_sprites(tab.key);

            let mut mesh_actions: Vec<MeshUiAction> = Vec::new();
            let mut session_opt = self.mesh_sessions.remove(&tab.key);

            if let Some(session) = session_opt.as_mut() {
                let brush_cursor = session.current_brush_cursor();
                self.viewport.update_editor_overlays(
                    brush_cursor.as_ref(),
                    &session.selected_cells,
                    &session.selected_markers,
                    session.brush.click_target.to_grid_overlay_kind(),
                    session.brush.axis_mode,
                );

                let total_avail = ui.available_size();
                let gap = 6.0;
                let tools_w = 200.0f32.min((total_avail.x * 0.24).max(150.0));
                let palette_w = if session.show_palette_sidebar {
                    let target_w: f32 = if self.m2_target_mode { 268.0 } else { 210.0 };
                    target_w.min((total_avail.x * 0.28).max(165.0))
                } else {
                    0.0
                };
                let gaps = if session.show_palette_sidebar {
                    gap * 2.0
                } else {
                    gap
                };
                let center_w = (total_avail.x - tools_w - palette_w - gaps).max(160.0);
                let total_h = total_avail.y.max(200.0);

                let (workspace_rect, _) = ui.allocate_exact_size(
                    Vec2::new(total_avail.x.max(1.0), total_h),
                    Sense::hover(),
                );
                let base_clip = ui.clip_rect();
                let tools_rect =
                    Rect::from_min_size(workspace_rect.min, Vec2::new(tools_w, total_h));
                let center_rect = Rect::from_min_size(
                    Pos2::new(tools_rect.max.x + gap, workspace_rect.min.y),
                    Vec2::new(center_w, total_h),
                );
                let palette_rect = Rect::from_min_size(
                    Pos2::new(center_rect.max.x + gap, workspace_rect.min.y),
                    Vec2::new(palette_w, total_h),
                );

                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(tools_rect)
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    |ui| {
                        ui.set_clip_rect(tools_rect.intersect(base_clip));
                        egui::Frame::new()
                            .fill(palette.panel_bg)
                            .stroke(Stroke::new(1.0, palette.panel_border))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::same(6))
                            .show(ui, |ui| {
                                let inner_w = (tools_w - 14.0).max(100.0);
                                let inner_h = (total_h - 14.0).max(100.0);
                                ui.set_width(inner_w);
                                ui.set_min_size(Vec2::new(inner_w, inner_h));
                                ui.set_max_size(Vec2::new(inner_w, inner_h));
                                session.render_tools_sidebar(
                                    ui,
                                    is_read_only,
                                    colormap_access,
                                    &mut mesh_actions,
                                );
                            });
                    },
                );

                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(center_rect)
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    |ui| {
                        ui.set_clip_rect(center_rect.intersect(base_clip));
                        ui.set_width(center_w);

                        let pick_banner = session.pending_pick_banner_text();
                        let banner_h = if let Some(msg) = pick_banner {
                            let before_y = ui.cursor().min.y;
                            egui::Frame::new()
                                .fill(palette.info_banner_bg)
                                .stroke(Stroke::new(1.0, palette.info_banner_border))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(msg)
                                                .small()
                                                .strong()
                                                .color(palette.info_banner_text),
                                        );
                                        if ui.small_button("Cancel Pick").clicked() {
                                            session.map_actions_ui.pending_point_pick = None;
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                            (ui.cursor().min.y - before_y).max(0.0)
                        } else {
                            0.0
                        };

                        let avail_center_h = (total_h - banner_h).max(160.0);
                        let active_drawer = if session.map_actions_ui.popped_out
                            && session.bottom_drawer == MeshBottomDrawer::MapActions
                        {
                            MeshBottomDrawer::None
                        } else {
                            session.bottom_drawer
                        };
                        let raw_drawer_h = match active_drawer {
                            MeshBottomDrawer::None => 0.0,
                            MeshBottomDrawer::Details => 210.0f32.min(avail_center_h * 0.36),
                            MeshBottomDrawer::Problems => 240.0f32.min(avail_center_h * 0.42),
                            MeshBottomDrawer::MapActions => {
                                if session.map_actions_ui.drawer_tall {
                                    480.0f32.min(avail_center_h * 0.68)
                                } else {
                                    350.0f32.min(avail_center_h * 0.56)
                                }
                            }
                        };
                        let canvas_h = if raw_drawer_h > 0.0 {
                            (avail_center_h - raw_drawer_h - 10.0).max(140.0)
                        } else {
                            avail_center_h
                        };
                        let drawer_h = if raw_drawer_h > 0.0 {
                            (avail_center_h - canvas_h - 10.0).max(0.0)
                        } else {
                            0.0
                        };

                        let marquee = session.current_marquee();
                        let hover_info = session.hover_status_text();
                        let mut canvas_out = None;
                        ui.allocate_ui_with_layout(
                            Vec2::new(center_w, canvas_h),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                canvas_out = self.viewport.render_canvas_interactive(
                                    ui,
                                    self.modal.is_none(),
                                    marquee,
                                    hover_info.as_deref(),
                                );
                            },
                        );

                        if let Some((rect, response)) = canvas_out {
                            let pointer_active = response.hovered()
                                || response.clicked()
                                || response.dragged()
                                || response.drag_started()
                                || response.drag_stopped()
                                || !matches!(session.active_drag, ActiveViewportDrag::None);
                            let marker_overlays = if pointer_active {
                                self.viewport
                                    .scene()
                                    .map(|s| s.placed_marker_overlays())
                                    .unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            if session.tool == MeshEditTool::ColormapPaint
                                && session.colormap_canvas.is_none()
                                && session.colormap_error.is_none()
                                && response.hovered()
                                && ctx.input(|i| {
                                    i.pointer.button_pressed(egui::PointerButton::Primary)
                                })
                            {
                                let _ = editors::load_colormap_canvas_for_session(
                                    session,
                                    &self.project,
                                    self.catalog.as_ref(),
                                );
                            }
                            session.handle_viewport_input(
                                rect,
                                &response,
                                &ctx,
                                &self.viewport.camera,
                                &marker_overlays,
                                is_read_only,
                                colormap_access,
                                &mut mesh_actions,
                            );
                        }

                        if drawer_h > 0.0 {
                            ui.separator();
                            ui.allocate_ui_with_layout(
                                Vec2::new(center_w, drawer_h),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| match active_drawer {
                                    MeshBottomDrawer::Details => {
                                        egui::ScrollArea::vertical()
                                            .id_salt(("mesh_details_drawer", tab.key.id.0))
                                            .max_height(drawer_h)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                self.render_tab_metadata_cards(
                                                    ui,
                                                    &tab,
                                                    &mut open_ref,
                                                );
                                            });
                                    }
                                    MeshBottomDrawer::MapActions => {
                                        session.render_map_actions_editor(
                                            ui,
                                            tab.key,
                                            &self.project,
                                            self.catalog.as_ref(),
                                            is_read_only,
                                            false,
                                            &mut mesh_actions,
                                        );
                                    }
                                    MeshBottomDrawer::Problems => {
                                        if let Some(report) = session.lint_report.as_ref()
                                            && let Some(target) = render_linter_panel(
                                                ui,
                                                report,
                                                &mut session.lint_filter,
                                            )
                                        {
                                            mesh_actions
                                                .push(MeshUiAction::JumpToLintTarget(target));
                                        }
                                    }
                                    MeshBottomDrawer::None => {}
                                },
                            );
                        }
                    },
                );

                if session.map_actions_ui.popped_out {
                    let mut win_open = true;
                    let screen = ctx.content_rect().size();
                    let win_w = 880.0f32.min((screen.x - 32.0).max(560.0));
                    let win_h = 560.0f32.min((screen.y - 48.0).max(360.0));
                    let pos_x = ((screen.x - win_w) * 0.5).max(16.0);
                    let pos_y = ((screen.y - win_h) * 0.5).max(24.0);
                    egui::Window::new(format!("Map Actions — {} ({})", tab.name, tab.key.id))
                        .open(&mut win_open)
                        .default_pos([pos_x, pos_y])
                        .default_size([win_w, win_h])
                        .min_size([560.0, 360.0])
                        .resizable(true)
                        .show(&ctx, |ui| {
                            session.render_map_actions_editor(
                                ui,
                                tab.key,
                                &self.project,
                                self.catalog.as_ref(),
                                is_read_only,
                                true,
                                &mut mesh_actions,
                            );
                        });
                    if !win_open {
                        session.close_map_actions();
                    }
                }

                if session.show_palette_sidebar {
                    self.ensure_m2_palette_sidebar_view(tab.key, &session.editable.mesh);
                    let m2_sidebar_view = self.m2_palette_sidebar_cache.as_ref().map(|c| &c.view);
                    let project = &self.project;
                    let catalog = self.catalog.as_ref();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(palette_rect)
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        |ui| {
                            ui.set_clip_rect(palette_rect.intersect(base_clip));
                            egui::Frame::new()
                                .fill(palette.panel_bg)
                                .stroke(Stroke::new(1.0, palette.panel_border))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    let inner_w = (palette_w - 14.0).max(100.0);
                                    let inner_h = (total_h - 14.0).max(100.0);
                                    ui.set_width(inner_w);
                                    ui.set_min_size(Vec2::new(inner_w, inner_h));
                                    ui.set_max_size(Vec2::new(inner_w, inner_h));
                                    session.render_palette_sidebar(
                                        ui,
                                        is_read_only,
                                        |grp, id| {
                                            let key = TagKey::new(grp, id);
                                            project
                                                .get_tag(key)
                                                .map(|t| t.header.name_as_str().into_owned())
                                                .or_else(|| {
                                                    catalog
                                                        .and_then(|c| c.get(key))
                                                        .map(|e| e.name.clone())
                                                })
                                        },
                                        m2_sidebar_view,
                                        &mut mesh_actions,
                                    );
                                });
                        },
                    );
                }
            } else {
                self.viewport.render_canvas(ui, self.modal.is_none());
            }

            if let Some(session) = session_opt {
                self.mesh_sessions.insert(tab.key, session);
            }
            if !mesh_actions.is_empty() {
                self.process_mesh_actions(&ctx, tab.key, mesh_actions);
            }
        } else {
            let has_editor = self.ensure_tag_editor(tab.key);
            let mut editor_actions: Vec<TagEditorAction> = Vec::new();
            let mut editor_opt = if has_editor {
                self.tag_editors.remove(&tab.key)
            } else {
                None
            };

            egui::ScrollArea::vertical()
                .id_salt(("tab_body", tab.key.group.0, tab.key.id.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.heading(format!("{} — {}", tab.key, tab.name));
                        badge(
                            ui,
                            &tab.origin.display_label(),
                            palette.origin_color(&tab.origin),
                            palette.badge_text,
                        );
                        badge(
                            ui,
                            &format!("{}  |  v{}", format_bytes(tab.byte_len), tab.version),
                            palette.meta_badge_bg,
                            palette.meta_badge_text,
                        );
                        if !tab.origin.is_read_only() && ui.small_button("Tag Info...").clicked() {
                            open_info = true;
                        }
                        if ui.small_button("Duplicate...").clicked() {
                            open_dup = true;
                        }
                    });
                    ui.add_space(6.0);

                    if let Some(editor) = editor_opt.as_mut() {
                        editor.render_ui(
                            ui,
                            tab.key,
                            &self.project,
                            self.catalog.as_ref(),
                            tab.origin.is_read_only(),
                            &mut editor_actions,
                        );
                        ui.add_space(10.0);
                        egui::CollapsingHeader::new("Raw Metadata & References")
                            .default_open(false)
                            .show(ui, |ui| {
                                self.render_tab_metadata_cards(ui, &tab, &mut open_ref);
                            });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            if tab.origin.is_read_only() {
                                if ui.button("Copy to Active Plugin (Make Editable)").clicked() {
                                    copy_to_project = true;
                                }
                            } else if ui.button("Tag Info (Rename / Re-ID)...").clicked() {
                                open_info = true;
                            }
                            if ui.button("Duplicate into Plugin...").clicked() {
                                open_dup = true;
                            }
                        });

                        ui.add_space(8.0);
                        self.render_tab_metadata_cards(ui, &tab, &mut open_ref);
                    }
                });

            if let Some(editor) = editor_opt {
                self.tag_editors.insert(tab.key, editor);
            }
            if !editor_actions.is_empty() {
                self.process_tag_editor_actions(&ctx, tab.key, editor_actions);
            }
        }

        if copy_to_project {
            self.copy_tag_to_project(&ctx, tab.key);
        }
        if open_info {
            self.open_tag_info_modal(tab.key);
        }
        if open_dup {
            self.open_duplicate_modal(tab.key);
        }
        if test_mesh {
            self.launch_test_in_mandrake(&ctx, Some(tab.key.id));
        }
        if let Some(ref_key) = open_ref {
            self.open_or_focus_tab(&ctx, ref_key);
        }
    }

    pub(super) fn render_tab_metadata_cards(
        &self,
        ui: &mut egui::Ui,
        tab: &OpenTab,
        open_ref: &mut Option<TagKey>,
    ) {
        let palette = BallisticPalette::for_ui(ui);
        if let Some(err) = &tab.inspection.parse_error {
            ui.label(
                RichText::new(format!("Parse warning: {err}")).color(palette.status_warn_text),
            );
            ui.add_space(6.0);
        }

        if !tab.inspection.summary_lines.is_empty() {
            egui::Frame::new()
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{} Summary", group_display_name(tab.key.group)))
                            .strong(),
                    );
                    ui.add_space(6.0);
                    egui::Grid::new(("summary_grid", tab.key.group.0, tab.key.id.0))
                        .num_columns(2)
                        .spacing([18.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, v) in &tab.inspection.summary_lines {
                                ui.label(RichText::new(k).color(palette.secondary_text));
                                ui.label(RichText::new(v).monospace());
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(8.0);
        }

        if !tab.textures.is_empty() {
            egui::Frame::new()
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Image Preview").strong());
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for (label, handle) in &tab.textures {
                            ui.vertical(|ui| {
                                let size = handle.resolution_vec2();
                                let scale = (256.0 / size.x.max(size.y).max(1.0)).min(2.0);
                                ui.image((handle.id(), size * scale));
                                ui.label(RichText::new(label).small().color(palette.muted_text));
                            });
                        }
                    });
                });
            ui.add_space(8.0);
        }

        if let Some(body) = &tab.inspection.text_body {
            egui::Frame::new()
                .fill(palette.panel_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Text Content").strong());
                    ui.add_space(4.0);
                    ui.label(RichText::new(body).monospace());
                });
            ui.add_space(8.0);
        }

        if !tab.inspection.referenced_tags.is_empty() {
            egui::Frame::new()
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Referenced Tags").strong());
                    ui.add_space(6.0);
                    egui::Grid::new(("refs_grid", tab.key.group.0, tab.key.id.0))
                        .num_columns(3)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for (group, id, role) in &tab.inspection.referenced_tags {
                                let ref_key = TagKey::new(*group, *id);
                                ui.label(RichText::new(role).color(palette.secondary_text));
                                if ui.link(ref_key.to_string()).clicked() {
                                    *open_ref = Some(ref_key);
                                }
                                let resolved_name = self
                                    .project
                                    .get_tag(ref_key)
                                    .map(|t| t.header.name_as_str().into_owned())
                                    .or_else(|| {
                                        self.catalog
                                            .as_ref()
                                            .and_then(|c| c.get(ref_key))
                                            .map(|e| e.name.clone())
                                    })
                                    .unwrap_or_else(|| "(missing)".to_owned());
                                ui.label(resolved_name);
                                ui.end_row();
                            }
                        });
                });
        }
    }

    pub(super) fn render_welcome_pane(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        ui.add_space(16.0);
        ui.heading("Mandrake Ballistic");
        ui.label(
            RichText::new("Native Myth III: The Wolf Age Tag Workspace & Map Editor")
                .color(palette.secondary_text),
        );
        ui.add_space(16.0);

        egui::Frame::new()
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.label(RichText::new("Myth III Data Folder").strong());
                ui.add_space(6.0);
                let dir_str = self
                    .game_dir
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Not configured".to_owned());
                ui.label(RichText::new(dir_str).monospace());
                match &self.validation {
                    DataDirValidation::Valid {
                        ballistic_plugin,
                        has_patch,
                        plugin_count,
                        has_local,
                    } => {
                        ui.label(format!(
                            "ffPatch.tag: {}  |  Installed plugins: {}  |  local/: {}  |  ballistic.tag: {}",
                            if *has_patch { "found" } else { "absent" },
                            plugin_count,
                            if *has_local { "present" } else { "absent" },
                            if ballistic_plugin.is_some() {
                                "detected"
                            } else {
                                "not installed"
                            }
                        ));
                    }
                    DataDirValidation::Invalid { reason } => {
                        ui.label(RichText::new(reason).color(palette.status_error_text));
                    }
                    DataDirValidation::Unconfigured => {
                        ui.label("Click Select Myth III Folder to locate a Myth III install.");
                    }
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Select Myth III Folder...").clicked() {
                        self.trigger_pick_folder(&ctx);
                    }
                    if ui.button("New Plugin").clicked() {
                        self.request_guarded_action(PendingAction::NewPlugin, &ctx);
                    }
                    if ui.button("Open Plugin...").clicked() {
                        self.request_guarded_action(PendingAction::OpenPlugin, &ctx);
                    }
                    if ui
                        .add_enabled(
                            self.validation.is_valid(),
                            egui::Button::new("Build Plugin from Local..."),
                        )
                        .clicked()
                    {
                        self.request_guarded_action(PendingAction::BuildFromLocal, &ctx);
                    }
                    ui.separator();
                    if ui.button("Switch to Myth II Studio").clicked() {
                        self.set_editor_game(crate::theme::EditorGame::Myth2);
                    }
                });
            });
    }
}
