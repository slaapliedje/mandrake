use super::*;

impl BallisticApp {
    pub(super) fn render_modals(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.modal.take() else {
            return;
        };
        let mut keep_open = true;

        match &mut modal {
            ModalDialog::CreateTag {
                group_index,
                id_input,
                name_input,
                error,
            } => {
                let mut open = true;
                let mut submit = false;
                egui::Window::new("Create New Tag")
                    .collapsible(false)
                    .resizable(false)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        egui::Grid::new("create_tag_grid")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("Tag Group");
                                let current_label = MVP_CREATABLE_GROUPS
                                    .get(*group_index)
                                    .map_or("mesh", |g| g.label);
                                egui::ComboBox::from_id_salt("create_tag_group")
                                    .selected_text(current_label)
                                    .show_ui(ui, |ui| {
                                        for (i, info) in MVP_CREATABLE_GROUPS.iter().enumerate() {
                                            ui.selectable_value(group_index, i, info.label);
                                        }
                                    });
                                ui.end_row();

                                ui.label("4-Char Tag ID");
                                ui.add(
                                    egui::TextEdit::singleline(id_input)
                                        .char_limit(4)
                                        .desired_width(120.0),
                                );
                                ui.end_row();

                                ui.label("Tag Name");
                                ui.add(
                                    egui::TextEdit::singleline(name_input)
                                        .char_limit(31)
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                            });

                        if let Some(msg) = error {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(msg.as_str())
                                    .color(BallisticPalette::for_ui(ui).status_error_text),
                            );
                        }
                        let is_mesh = MVP_CREATABLE_GROUPS
                            .get(*group_index)
                            .is_some_and(|g| g.group == FourCC(*b"mesh"));
                        let mut open_new_mesh = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if is_mesh {
                                if ui.button("New Mesh Wizard...").clicked() {
                                    open_new_mesh = true;
                                }
                            } else if ui.button("Create").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                        if open_new_mesh {
                            submit = true;
                        }
                    });
                if !open {
                    keep_open = false;
                }
                if submit {
                    let group = MVP_CREATABLE_GROUPS[*group_index].group;
                    if group == FourCC(*b"mesh") {
                        self.modal = Some(ModalDialog::NewMesh {
                            id_input: id_input.clone(),
                            name_input: name_input.clone(),
                            pixel_width: 504,
                            pixel_height: 504,
                            error: None,
                        });
                        return;
                    }
                    match validate_fourcc_input(id_input) {
                        Ok(id) => match self.project.create_tag(group, id, name_input) {
                            Ok(key) => {
                                self.selected_project_tag = Some(key);
                                self.open_or_focus_tab(ctx, key);
                                self.status_message = format!("Created tag {key}");
                                keep_open = false;
                            }
                            Err(e) => *error = Some(e.to_string()),
                        },
                        Err(e) => *error = Some(e),
                    }
                }
            }

            ModalDialog::DuplicateTag {
                source,
                source_name,
                id_input,
                name_input,
                error,
            } => {
                let mut open = true;
                let mut submit = false;
                egui::Window::new("Duplicate Tag")
                    .collapsible(false)
                    .resizable(false)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.label(format!("Source: {} ({})", source, source_name));
                        ui.add_space(6.0);
                        egui::Grid::new("dup_tag_grid")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("New 4-Char ID");
                                ui.add(
                                    egui::TextEdit::singleline(id_input)
                                        .char_limit(4)
                                        .desired_width(120.0),
                                );
                                ui.end_row();

                                ui.label("New Name");
                                ui.add(
                                    egui::TextEdit::singleline(name_input)
                                        .char_limit(31)
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                            });

                        if let Some(msg) = error {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(msg.as_str())
                                    .color(BallisticPalette::for_ui(ui).status_error_text),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Duplicate").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });
                if !open {
                    keep_open = false;
                }
                if submit {
                    match validate_fourcc_input(id_input) {
                        Ok(new_id) => match self.project.duplicate_tag(
                            self.catalog.as_ref(),
                            *source,
                            new_id,
                            name_input,
                        ) {
                            Ok(new_key) => {
                                self.selected_project_tag = Some(new_key);
                                self.open_or_focus_tab(ctx, new_key);
                                self.status_message = format!("Duplicated {source} -> {new_key}");
                                keep_open = false;
                            }
                            Err(e) => *error = Some(e.to_string()),
                        },
                        Err(e) => *error = Some(e),
                    }
                }
            }

            ModalDialog::TagInfo {
                original,
                id_input,
                name_input,
                error,
            } => {
                let mut open = true;
                let mut submit = false;
                egui::Window::new("Tag Info")
                    .collapsible(false)
                    .resizable(false)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "Group: {} ({})",
                            original.group,
                            group_display_name(original.group)
                        ));
                        ui.add_space(6.0);
                        egui::Grid::new("tag_info_grid")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("Tag ID");
                                ui.add(
                                    egui::TextEdit::singleline(id_input)
                                        .char_limit(4)
                                        .desired_width(120.0),
                                );
                                ui.end_row();

                                ui.label("Tag Name");
                                ui.add(
                                    egui::TextEdit::singleline(name_input)
                                        .char_limit(31)
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                            });

                        if let Some(msg) = error {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(msg.as_str())
                                    .color(BallisticPalette::for_ui(ui).status_error_text),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Apply").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });
                if !open {
                    keep_open = false;
                }
                if submit {
                    match validate_fourcc_input(id_input) {
                        Ok(new_id) => {
                            match self
                                .project
                                .rename_or_reid_tag(*original, new_id, name_input)
                            {
                                Ok(new_key) => {
                                    if self.selected_project_tag == Some(*original) {
                                        self.selected_project_tag = Some(new_key);
                                    }
                                    if let Some(tab) =
                                        self.open_tabs.iter_mut().find(|t| t.key == *original)
                                    {
                                        tab.key = new_key;
                                    }
                                    self.refresh_all_open_tabs(ctx);
                                    self.status_message = format!("Updated tag to {new_key}");
                                    keep_open = false;
                                }
                                Err(e) => *error = Some(e.to_string()),
                            }
                        }
                        Err(e) => *error = Some(e),
                    }
                }
            }

            ModalDialog::PluginProperties {
                name_input,
                url_input,
                entries,
                error,
            } => {
                let mut open = true;
                let mut submit = false;
                let mut remove_row: Option<usize> = None;
                let mut sync_from_meshes = false;

                egui::Window::new("Plugin Properties")
                    .collapsible(false)
                    .default_width(560.0)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        egui::Grid::new("plugin_props_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                ui.label("Plugin Name");
                                ui.add(
                                    egui::TextEdit::singleline(name_input)
                                        .char_limit(31)
                                        .desired_width(280.0),
                                );
                                ui.end_row();

                                ui.label("URL / Description");
                                ui.add(
                                    egui::TextEdit::singleline(url_input)
                                        .char_limit(63)
                                        .desired_width(360.0),
                                );
                                ui.end_row();
                            });

                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Map Entry Tags (SBEntryTag)").strong());
                            if ui.small_button("+ Add Entry").clicked() {
                                entries.push(EditableEntryRow {
                                    tag_id: "map1".to_owned(),
                                    team_count: 2,
                                    internal_name: "new map".to_owned(),
                                    display_name: "New Map".to_owned(),
                                });
                            }
                            if ui.small_button("Sync from Meshes").clicked() {
                                sync_from_meshes = true;
                            }
                        });

                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                egui::Grid::new("entry_tags_edit_grid")
                                    .num_columns(5)
                                    .spacing([8.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Mesh ID").strong());
                                        ui.label(RichText::new("Teams").strong());
                                        ui.label(RichText::new("Internal Name").strong());
                                        ui.label(RichText::new("Display Name").strong());
                                        ui.label("");
                                        ui.end_row();

                                        for (i, row) in entries.iter_mut().enumerate() {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut row.tag_id)
                                                    .char_limit(4)
                                                    .desired_width(56.0),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut row.team_count)
                                                    .range(0..=16),
                                            );
                                            ui.add(
                                                egui::TextEdit::singleline(&mut row.internal_name)
                                                    .char_limit(31)
                                                    .desired_width(130.0),
                                            );
                                            ui.add(
                                                egui::TextEdit::singleline(&mut row.display_name)
                                                    .char_limit(63)
                                                    .desired_width(180.0),
                                            );
                                            if ui.small_button("Remove").clicked() {
                                                remove_row = Some(i);
                                            }
                                            ui.end_row();
                                        }
                                    });
                            });

                        if let Some(msg) = error {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(msg.as_str())
                                    .color(BallisticPalette::for_ui(ui).status_error_text),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Apply").clicked() {
                                submit = true;
                            }
                            if ui.button("Cancel").clicked() {
                                keep_open = false;
                            }
                        });
                    });

                if !open {
                    keep_open = false;
                }
                if let Some(idx) = remove_row {
                    entries.remove(idx);
                }
                if sync_from_meshes {
                    let rebuilt =
                        mandrake_tag::m3::build_m3_entry_tags_from_tags(&self.project.tags);
                    *entries = rebuilt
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
                }
                if submit {
                    let mut parsed = Vec::with_capacity(entries.len());
                    let mut validation_err = None;
                    for (idx, row) in entries.iter().enumerate() {
                        match validate_fourcc_input(&row.tag_id) {
                            Ok(id) => parsed.push(make_m3_entry_tag(
                                id,
                                row.team_count,
                                &row.internal_name,
                                &row.display_name,
                            )),
                            Err(e) => {
                                validation_err = Some(format!("Entry #{}: {e}", idx + 1));
                                break;
                            }
                        }
                    }
                    if let Some(e) = validation_err {
                        *error = Some(e);
                    } else {
                        self.project.set_metadata(
                            name_input.trim().to_owned(),
                            url_input.trim().to_owned(),
                        );
                        if self.project.entry_tags != parsed {
                            self.project.entry_tags = parsed;
                            self.project.dirty = true;
                        }
                        self.status_message = "Updated plugin properties".to_owned();
                        keep_open = false;
                    }
                }
            }

            ModalDialog::FindDuplicates => {
                let mut open = true;
                let mut inspect_key: Option<TagKey> = None;
                egui::Window::new("Duplicate Tags Across Sources")
                    .collapsible(false)
                    .default_width(600.0)
                    .default_height(420.0)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        let Some(catalog) = self.catalog.as_ref() else {
                            ui.label("No catalog loaded.");
                            return;
                        };
                        let dups = catalog.find_duplicates();
                        ui.label(format!(
                            "Found {} tag ID(s) defined in more than one archive/source:",
                            dups.len()
                        ));
                        ui.separator();
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            if dups.is_empty() {
                                ui.label("No duplicate tags detected.");
                                return;
                            }
                            egui::Grid::new("duplicates_grid")
                                .num_columns(2)
                                .spacing([16.0, 6.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Tag").strong());
                                    ui.label(RichText::new("Sources (override order)").strong());
                                    ui.end_row();
                                    for rec in dups {
                                        if ui.link(rec.key.to_string()).clicked() {
                                            inspect_key = Some(rec.key);
                                        }
                                        let desc: Vec<String> = rec
                                            .occurrences
                                            .iter()
                                            .map(|o| {
                                                format!(
                                                    "{} ('{}', {})",
                                                    o.origin.display_label(),
                                                    o.name,
                                                    format_bytes(o.size as usize)
                                                )
                                            })
                                            .collect();
                                        ui.label(desc.join(" -> "));
                                        ui.end_row();
                                    }
                                });
                        });
                    });
                if !open {
                    keep_open = false;
                }
                if let Some(key) = inspect_key {
                    self.open_or_focus_tab(ctx, key);
                }
            }

            ModalDialog::DependencySummary(summary) => {
                let mut open = true;
                egui::Window::new("Collect Dependencies")
                    .collapsible(false)
                    .default_width(420.0)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.label(format!("Root tags scanned: {}", summary.roots));
                        ui.label(format!(
                            "Total reachable tags: {}",
                            summary.total_referenced
                        ));
                        ui.label(format!("Already in plugin: {}", summary.already_present));
                        ui.label(format!("Added to plugin: {}", summary.added.len()));
                        if !summary.added.is_empty() {
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for key in &summary.added {
                                        ui.label(RichText::new(key.to_string()).monospace());
                                    }
                                });
                        }
                        ui.add_space(8.0);
                        if ui.button("Close").clicked() {
                            keep_open = false;
                        }
                    });
                if !open {
                    keep_open = false;
                }
            }

            ModalDialog::UnsavedChanges { pending } => {
                let pending_clone = pending.clone();
                let mut choice: Option<u8> = None;
                let is_m2_tab_close = matches!(pending_clone, PendingAction::M2CloseTagTab(_));
                let is_m2_action = is_m2_tab_close
                    || matches!(
                        pending_clone,
                        PendingAction::M2NewPlugin | PendingAction::M2OpenPlugin
                    )
                    || (matches!(pending_clone, PendingAction::Quit)
                        && self.editor_game == crate::theme::EditorGame::Myth2);

                egui::Window::new("Unsaved Changes")
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        if let PendingAction::M2CloseTagTab(key) = &pending_clone {
                            let group_txt =
                                crate::m2_studio::tag_editor::decode_fourcc_mac_roman(key.group);
                            let id_txt =
                                crate::m2_studio::tag_editor::decode_fourcc_mac_roman(key.id);
                            ui.label(format!(
                                "Tag '{group_txt}:{id_txt}' has unapplied edits. Apply to active Myth II plugin before closing?"
                            ));
                        } else if is_m2_action {
                            ui.label(format!(
                                "Myth II Studio ('{}') has unsaved changes. Save before continuing?",
                                self.m2_studio.plugin_project.name
                            ));
                        } else {
                            ui.label(format!(
                                "Plugin '{}' has unsaved changes. Save before continuing?",
                                self.project.name
                            ));
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let primary_lbl = if is_m2_tab_close {
                                "Apply & Close"
                            } else {
                                "Save"
                            };
                            if ui.button(primary_lbl).clicked() {
                                choice = Some(1);
                            }
                            if ui.button("Discard Changes").clicked() {
                                choice = Some(2);
                            }
                            if ui.button("Cancel").clicked() {
                                choice = Some(3);
                            }
                        });
                    });
                match choice {
                    Some(1) => {
                        keep_open = false;
                        if let PendingAction::M2CloseTagTab(key) = pending_clone {
                            if self.try_apply_m2_tag_editor_to_project(key) {
                                self.close_m2_tag_tab_immediately(key);
                            }
                        } else if is_m2_action {
                            if self.flush_dirty_m2_tag_editors() {
                                if self.m2_studio.plugin_project.dirty {
                                    self.trigger_save_m2_plugin_with_after(
                                        ctx,
                                        false,
                                        Some(pending_clone),
                                    );
                                } else if self.m2_studio.preset.dirty {
                                    self.trigger_save_m2_preset_with_after(
                                        ctx,
                                        Some(pending_clone),
                                    );
                                } else {
                                    self.execute_pending_action(pending_clone, ctx);
                                }
                            }
                        } else {
                            self.trigger_save(ctx, Some(pending_clone));
                        }
                    }
                    Some(2) => {
                        keep_open = false;
                        self.execute_pending_action(pending_clone, ctx);
                    }
                    Some(3) => {
                        keep_open = false;
                    }
                    _ => {}
                }
            }

            ModalDialog::About => {
                let mut open = true;
                egui::Window::new("About Mandrake Ballistic")
                    .collapsible(false)
                    .resizable(false)
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.heading("Mandrake Ballistic");
                        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                        ui.add_space(6.0);
                        ui.label(
                            "Native Rust tag workspace and map editor for Myth III: The Wolf Age.",
                        );
                        ui.label("Runs on egui + wgpu sharing Mandrake's Myth III tag library.");
                        ui.add_space(8.0);
                        if ui.button("Close").clicked() {
                            keep_open = false;
                        }
                    });
                if !open {
                    keep_open = false;
                }
            }
            other => self.render_mesh_modal(ctx, other, &mut keep_open),
        }

        if keep_open {
            self.modal = Some(modal);
        }
    }
}
