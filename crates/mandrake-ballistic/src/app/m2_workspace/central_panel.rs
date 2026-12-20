use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_common::FourCC;

use super::M2OpenTab;
use crate::app::{BallisticApp, PendingAction, badge, format_bytes};
use crate::catalog::{TagKey, TagOrigin};
use crate::m2_studio::linter::{M2LintCategory, M2LintSeverity, M2LintTarget};
use crate::m2_studio::tag_editor::{decode_fourcc_mac_roman, render_m2_tag_editor_ui};
use crate::theme::BallisticPalette;
use crate::viewport::MeshViewport;

impl BallisticApp {
    pub(crate) fn render_m2_central_workspace(&mut self, ui: &mut egui::Ui) {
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
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        }

        if self.m2_studio.catalog.is_none()
            && self.m2_studio.open_tabs.is_empty()
            && self.m2_studio.plugin_project.tags.is_empty()
        {
            ui.add_space(16.0);
            ui.heading("Mandrake Ballistic — Myth II Studio");
            ui.label(
                RichText::new(
                    "Real-Time Myth II 3D Viewport, Live Preset Studio, Tag Tooling & Map Linter",
                )
                .color(palette.secondary_text),
            );
            ui.add_space(12.0);
            egui::Frame::new()
                .fill(palette.card_bg)
                .stroke(Stroke::new(1.0, palette.card_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.label(RichText::new("Myth II Data Folder").strong());
                    let dir_str = self
                        .myth2_dir
                        .as_deref()
                        .map_or_else(|| "Not configured".to_owned(), |p| p.display().to_string());
                    ui.label(RichText::new(dir_str).monospace());
                    if let Some(err) = &self.m2_studio.catalog_error {
                        ui.label(RichText::new(err).color(palette.status_error_text));
                    }
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Select Myth II Folder...").clicked() {
                            self.trigger_pick_myth2_folder(&ctx);
                        }
                        if ui.button("Open Plugin (.tag)...").clicked() {
                            self.request_guarded_action(PendingAction::M2OpenPlugin, &ctx);
                        }
                    });
                });
            return;
        }

        let mut close_tab_key: Option<TagKey> = None;
        ui.horizontal_wrapped(|ui| {
            let vp_label = match self.m2_studio.selected_map {
                Some(id) => format!("3D Viewport: [{}]", decode_fourcc_mac_roman(id)),
                None => "3D Viewport".to_owned(),
            };
            if ui
                .selectable_label(self.m2_studio.active_tab.is_none(), vp_label)
                .clicked()
            {
                self.m2_studio.active_tab = None;
            }
            for (idx, tab) in self.m2_studio.open_tabs.iter().enumerate() {
                ui.separator();
                let is_active = self.m2_studio.active_tab == Some(idx);
                let dirty_mark = self
                    .m2_studio
                    .tag_editors
                    .get(&tab.key)
                    .is_some_and(|e| e.dirty);
                let group_txt = decode_fourcc_mac_roman(tab.key.group);
                let id_txt = decode_fourcc_mac_roman(tab.key.id);
                let title = if dirty_mark {
                    format!("[{group_txt}:{id_txt}] {} *", tab.name)
                } else {
                    format!("[{group_txt}:{id_txt}] {}", tab.name)
                };
                if ui.selectable_label(is_active, title).clicked() {
                    self.m2_studio.active_tab = Some(idx);
                    if tab.key.group == FourCC(*b"mesh")
                        && self.m2_studio.selected_map == Some(tab.key.id)
                        && let Some(ed) = self.m2_studio.tag_editors.get_mut(&tab.key)
                    {
                        ed.selected_marker = self.m2_studio.selected_marker;
                    }
                }
                if ui.small_button("x").clicked() {
                    close_tab_key = Some(tab.key);
                }
            }
        });
        ui.separator();

        if let Some(key) = close_tab_key {
            self.request_close_m2_tag_tab(key);
        }

        if let Some(tab_idx) = self.m2_studio.active_tab
            && let Some(tab) = self.m2_studio.open_tabs.get(tab_idx).cloned()
        {
            self.render_m2_tag_tab(ui, &tab);
            return;
        }

        let Some(mesh_id) = self.m2_studio.selected_map else {
            ui.label(
                RichText::new("Select a map from the Myth II Tag Browser on the left.")
                    .color(palette.muted_text),
            );
            return;
        };

        self.viewport.ensure_m2_mesh_loaded(
            self.m2_studio.catalog.as_ref(),
            &self.m2_studio.plugin_project,
            mesh_id,
            self.m2_studio.plugin_revision,
            &self.m2_studio.preset,
        );

        let map_name = self.resolved_m2_map_title(mesh_id);
        let map_key = TagKey::new(FourCC(*b"mesh"), mesh_id);
        let in_project = self.m2_studio.plugin_project.contains(map_key);

        ui.horizontal_wrapped(|ui| {
            ui.heading(format!("{} — {map_name}", decode_fourcc_mac_roman(mesh_id)));
            if in_project {
                badge(
                    ui,
                    "Active Plugin",
                    palette.origin_color(&TagOrigin::Project),
                    palette.badge_text,
                );
            } else if ui.small_button("Copy to Plugin").clicked() {
                self.copy_m2_tag_to_project(map_key);
            }
            if ui.small_button("Edit Mesh Tag").clicked() {
                self.open_m2_tag_tab(map_key);
            }
            if ui.small_button("Re-Lint Map").clicked() {
                self.refresh_m2_lint();
                self.m2_studio.show_linter_drawer = true;
            }
        });

        self.viewport.render_toolbar(ui);

        if self.viewport.options.show_terrain_type {
            MeshViewport::render_toolbar_legend(ui);
        }

        if let Some(sel_idx) = self.m2_studio.selected_marker
            && let Some((marker_id, palette_tag, focus_pos)) =
                self.viewport.m2_scene().and_then(|s| {
                    s.mesh().markers.get(sel_idx).map(|m| {
                        (
                            m.marker_id as u16,
                            s.mesh().palette_for_marker(m).map(|p| p.tag_id),
                            s.marker_world_pos(sel_idx),
                        )
                    })
                })
        {
            ui.horizontal_wrapped(|ui| {
                badge(
                    ui,
                    &format!("Marker #{sel_idx} (id={marker_id})"),
                    palette.meta_badge_bg,
                    palette.meta_badge_text,
                );
                if let Some(ptag) = palette_tag {
                    ui.label(
                        RichText::new(format!("Tag: {}", decode_fourcc_mac_roman(ptag)))
                            .monospace()
                            .small(),
                    );
                }
                if let Some(pos) = focus_pos
                    && ui.small_button("Focus").clicked()
                {
                    self.viewport.focus_world_point(pos, Some(16.0));
                }
                if ui.small_button("Clear Sel").clicked() {
                    self.select_m2_marker(None);
                }
            });
        }

        if self.m2_studio.show_linter_drawer {
            let drawer_h = (ui.available_height() * 0.30).clamp(130.0, 240.0);
            let canvas_h = (ui.available_height() - drawer_h - 10.0).max(120.0);
            ui.allocate_ui(Vec2::new(ui.available_width(), canvas_h), |ui| {
                self.render_m2_canvas_with_pick(ui);
            });
            ui.separator();
            ui.allocate_ui(Vec2::new(ui.available_width(), drawer_h), |ui| {
                self.render_m2_linter_drawer(ui);
            });
        } else {
            self.render_m2_canvas_with_pick(ui);
        }
    }

    fn render_m2_canvas_with_pick(&mut self, ui: &mut egui::Ui) {
        let allow_kbd = self.modal.is_none();
        if let Some((rect, resp)) = self
            .viewport
            .render_canvas_interactive(ui, allow_kbd, None, None)
        {
            let alt = ui.ctx().input(|i| i.modifiers.alt);
            if resp.clicked()
                && !alt
                && let Some(pos) = resp.interact_pointer_pos()
                && rect.contains(pos)
                && let Some(scene) = self.viewport.m2_scene()
                && let Some(picked) = scene.pick_marker(
                    &self.viewport.camera,
                    [pos.x - rect.min.x, pos.y - rect.min.y],
                    [rect.width(), rect.height()],
                )
            {
                let marker_index = picked.marker_index;
                let marker_id = picked.marker_id as u16;
                let marker_type = picked.marker_type;
                self.select_m2_marker(Some(marker_index));
                self.status_message =
                    format!("Selected marker #{marker_index} (id={marker_id}, type={marker_type})");
            }
        }
    }

    fn render_m2_tag_tab(&mut self, ui: &mut egui::Ui, tab: &M2OpenTab) {
        let palette = BallisticPalette::for_ui(ui);
        let mut do_copy = false;
        let mut do_apply = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut open_linked_tag: Option<TagKey> = None;
        let mut synced_marker_change: Option<Option<usize>> = None;
        let is_active_map_mesh =
            tab.key.group == FourCC(*b"mesh") && self.m2_studio.selected_map == Some(tab.key.id);

        ui.horizontal_wrapped(|ui| {
            ui.heading(format!(
                "{}:{} — {}",
                decode_fourcc_mac_roman(tab.key.group),
                decode_fourcc_mac_roman(tab.key.id),
                tab.name
            ));
            badge(
                ui,
                &tab.origin.display_label(),
                palette.meta_badge_bg,
                palette.meta_badge_text,
            );
            badge(
                ui,
                &format_bytes(tab.byte_len),
                palette.meta_badge_bg,
                palette.meta_badge_text,
            );
            if tab.origin.is_read_only() && ui.small_button("Copy to Active Plugin").clicked() {
                do_copy = true;
            }
            if let Some(editor) = self.m2_studio.tag_editors.get(&tab.key) {
                if ui
                    .add_enabled(editor.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    do_undo = true;
                }
                if ui
                    .add_enabled(editor.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    do_redo = true;
                }
                if ui
                    .add_enabled(
                        editor.dirty || tab.origin.is_read_only(),
                        egui::Button::new(
                            RichText::new("Apply to Active Plugin")
                                .strong()
                                .color(palette.primary_btn_text),
                        )
                        .fill(palette.primary_btn_bg),
                    )
                    .clicked()
                {
                    do_apply = true;
                }
            }
        });
        ui.separator();

        if do_undo && let Some(ed) = self.m2_studio.tag_editors.get_mut(&tab.key) {
            ed.undo();
        }
        if do_redo && let Some(ed) = self.m2_studio.tag_editors.get_mut(&tab.key) {
            ed.redo();
        }
        if do_copy {
            self.copy_m2_tag_to_project(tab.key);
        }

        egui::ScrollArea::vertical()
            .id_salt(("m2_tag_editor_scroll", tab.key.group.0, tab.key.id.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(ed) = self.m2_studio.tag_editors.get_mut(&tab.key) {
                    let prev_sel = ed.selected_marker;
                    let outcome = render_m2_tag_editor_ui(ui, ed, tab.origin.is_read_only());
                    open_linked_tag = outcome.open_tag;
                    if is_active_map_mesh && ed.selected_marker != prev_sel {
                        synced_marker_change = Some(ed.selected_marker);
                    }
                } else {
                    egui::Frame::new()
                        .fill(palette.card_bg)
                        .stroke(Stroke::new(1.0, palette.card_border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            egui::Grid::new(("m2_sum_grid", tab.key.group.0, tab.key.id.0))
                                .num_columns(2)
                                .spacing([16.0, 6.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for (k, v) in &tab.summary_lines {
                                        ui.label(RichText::new(*k).color(palette.secondary_text));
                                        ui.label(RichText::new(v).monospace());
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });

        if let Some(sel) = synced_marker_change {
            self.select_m2_marker(sel);
        }
        if do_apply {
            self.apply_m2_tag_editor_to_project(tab.key);
        }
        if let Some(target) = open_linked_tag {
            self.open_m2_tag_tab(target);
        }
    }

    fn render_m2_linter_drawer(&mut self, ui: &mut egui::Ui) {
        let palette = BallisticPalette::for_ui(ui);
        let mut focus_target: Option<(Option<[f32; 3]>, M2LintTarget)> = None;
        let mut open_mesh_tab = false;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Myth II Map Linter").strong());
            if let Some(report) = &self.m2_studio.lint_report {
                ui.label(
                    RichText::new(format!(
                        "{} Error(s)  |  {} Warning(s)  |  {} Info",
                        report.error_count(),
                        report.warning_count(),
                        report.info_count()
                    ))
                    .small()
                    .color(palette.secondary_text),
                );
            }
            ui.separator();
            for (opt, lbl) in [
                (None, "All"),
                (Some(M2LintSeverity::Error), "Errors"),
                (Some(M2LintSeverity::Warning), "Warnings"),
                (Some(M2LintSeverity::Info), "Info"),
            ] {
                if ui
                    .selectable_label(self.m2_studio.lint_filter == opt, lbl)
                    .clicked()
                {
                    self.m2_studio.lint_filter = opt;
                }
            }
            if ui.small_button("Refresh").clicked() {
                self.refresh_m2_lint();
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("m2_linter_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let Some(report) = &self.m2_studio.lint_report else {
                    ui.label("No lint report generated yet.");
                    return;
                };
                if report.issues.is_empty() {
                    ui.label(
                        RichText::new("No problems found in Myth II mesh.")
                            .color(palette.status_ok_text),
                    );
                    return;
                }
                for issue in &report.issues {
                    if let Some(filter) = self.m2_studio.lint_filter
                        && issue.severity != filter
                    {
                        continue;
                    }
                    let sev_col = match issue.severity {
                        M2LintSeverity::Error => palette.status_error_text,
                        M2LintSeverity::Warning => palette.status_warn_text,
                        M2LintSeverity::Info => palette.secondary_text,
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(issue.severity.short_label())
                                .strong()
                                .color(sev_col),
                        );
                        ui.label(
                            RichText::new(format!("[{}]", issue.category.label()))
                                .small()
                                .color(palette.muted_text),
                        );
                        if ui
                            .selectable_label(
                                false,
                                format!("{}: {}", issue.target.label(), issue.message),
                            )
                            .clicked()
                        {
                            focus_target = Some((issue.focus_world, issue.target));
                            if matches!(
                                issue.category,
                                M2LintCategory::TagRefs | M2LintCategory::Palettes
                            ) && issue.focus_world.is_none()
                            {
                                open_mesh_tab = true;
                            }
                        }
                    });
                }
            });

        if let Some((focus_world, target)) = focus_target {
            if let Some(world) = focus_world {
                self.viewport.focus_world_point(world, Some(16.0));
            }
            if let M2LintTarget::Marker(idx) = target {
                self.select_m2_marker(Some(idx));
            }
        }
        if open_mesh_tab && let Some(mesh_id) = self.m2_studio.selected_map {
            self.open_m2_tag_tab(TagKey::new(FourCC(*b"mesh"), mesh_id));
        }
    }
}

impl MeshViewport {
    pub(crate) fn render_toolbar_legend(ui: &mut egui::Ui) {
        Self::render_terrain_type_legend(ui);
    }
}
