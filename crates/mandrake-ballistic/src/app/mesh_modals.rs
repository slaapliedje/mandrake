use super::*;

fn render_file_pick_row(
    ui: &mut egui::Ui,
    prefix: Option<&str>,
    path: Option<&PathBuf>,
    empty_label: &str,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        if let Some(p) = prefix {
            ui.label(p);
        }
        let label = path.map_or_else(|| empty_label.to_owned(), |p| p.display().to_string());
        ui.label(label);
        if ui.button("Browse...").clicked() {
            clicked = true;
        }
    });
    clicked
}

fn render_modal_error(ui: &mut egui::Ui, error: Option<&str>) {
    if let Some(err) = error {
        ui.add_space(4.0);
        ui.colored_label(BallisticPalette::for_ui(ui).status_error_text, err);
    }
}

fn render_modal_submit_cancel(
    ui: &mut egui::Ui,
    submit_label: &str,
    submit_enabled: bool,
    keep_open: &mut bool,
) -> bool {
    let mut submitted = false;
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(submit_enabled, egui::Button::new(submit_label))
            .clicked()
        {
            submitted = true;
        }
        if ui.button("Cancel").clicked() {
            *keep_open = false;
        }
    });
    submitted
}

impl BallisticApp {
    pub(super) fn render_mesh_modal(
        &mut self,
        ctx: &egui::Context,
        modal: &mut ModalDialog,
        keep_open: &mut bool,
    ) {
        match modal {
            ModalDialog::NewMesh {
                id_input,
                name_input,
                pixel_width,
                pixel_height,
                error,
            } => self.render_new_mesh_modal(
                ctx,
                id_input,
                name_input,
                pixel_width,
                pixel_height,
                error,
                keep_open,
            ),
            ModalDialog::EditMarker {
                mesh_key,
                selected,
                single,
                x_world,
                y_world,
                z_world,
                elevation_world,
                ground_y,
                lock_mode,
                apply_z,
                apply_elev,
                yaw_deg,
                apply_yaw,
                pitch_deg,
                apply_pitch,
                roll_deg,
                apply_roll,
                difficulty,
                apply_difficulty,
                flags,
            } => self.render_edit_marker_modal(
                ctx,
                *mesh_key,
                selected,
                *single,
                x_world,
                y_world,
                z_world,
                elevation_world,
                ground_y,
                lock_mode,
                apply_z,
                apply_elev,
                yaw_deg,
                apply_yaw,
                pitch_deg,
                apply_pitch,
                roll_deg,
                apply_roll,
                difficulty,
                apply_difficulty,
                flags,
                keep_open,
            ),
            ModalDialog::EditMarkerPalette {
                mesh_key,
                edit_index,
                marker_type,
                tag_id_input,
                tag_filter,
                team_index,
                flags,
                extra_flags,
                error,
            } => self.render_edit_marker_palette_modal(
                ctx,
                *mesh_key,
                *edit_index,
                marker_type,
                tag_id_input,
                tag_filter,
                team_index,
                flags,
                extra_flags,
                error,
                keep_open,
            ),
            ModalDialog::MeshHeader(state) => {
                self.render_mesh_header_modal(ctx, state, keep_open);
            }
            ModalDialog::ImportColormap {
                mesh_key,
                path,
                quality,
                allow_resize,
                error,
            } => self.render_import_colormap_modal(
                ctx,
                *mesh_key,
                path.as_ref(),
                quality,
                allow_resize,
                error,
                keep_open,
            ),
            ModalDialog::ImportDisplacement {
                mesh_key,
                path,
                min_height_wu,
                max_height_wu,
                target_render,
                target_physics,
                modify_markers,
                error,
            } => self.render_import_displacement_modal(
                ctx,
                *mesh_key,
                path.as_ref(),
                min_height_wu,
                max_height_wu,
                target_render,
                target_physics,
                modify_markers,
                error,
                keep_open,
            ),
            ModalDialog::ImportTerrainType {
                mesh_key,
                path,
                error,
            } => self.render_import_terrain_type_modal(
                ctx,
                *mesh_key,
                path.as_ref(),
                error,
                keep_open,
            ),
            ModalDialog::ImportMediaMap {
                mesh_key,
                path,
                threshold,
                constant_mode,
                constant_height_wu,
                min_height_wu,
                max_height_wu,
                clear_below,
                error,
            } => self.render_import_media_map_modal(
                ctx,
                *mesh_key,
                path.as_ref(),
                threshold,
                constant_mode,
                constant_height_wu,
                min_height_wu,
                max_height_wu,
                clear_below,
                error,
                keep_open,
            ),
            ModalDialog::CollapseTerrainDetail {
                terrain_id,
                detail_id,
                output_id,
                output_name,
                quality,
                error,
            } => self.render_collapse_terrain_detail_modal(
                ctx,
                terrain_id,
                detail_id,
                output_id,
                output_name,
                quality,
                error,
                keep_open,
            ),
            ModalDialog::MergeTxstRgbAlpha {
                txst_key,
                stack_idx,
                layer_idx,
                rgb_path,
                alpha_path,
                use_jpeg,
                quality,
                error,
            } => self.render_merge_txst_rgb_alpha_modal(
                ctx,
                *txst_key,
                *stack_idx,
                *layer_idx,
                rgb_path.as_ref(),
                alpha_path.as_ref(),
                use_jpeg,
                quality,
                error,
                keep_open,
            ),
            ModalDialog::BakeLightmap { mesh_key, error } => {
                self.render_bake_lightmap_modal(ctx, *mesh_key, error, keep_open);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_new_mesh_modal(
        &mut self,
        ctx: &egui::Context,
        id_input: &mut String,
        name_input: &mut String,
        pixel_width: &mut u32,
        pixel_height: &mut u32,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut submit = false;
        let (sw, snapped_w) = snap_mesh_pixels(*pixel_width);
        let (sh, snapped_h) = snap_mesh_pixels(*pixel_height);

        egui::Window::new("New Mesh")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Grid::new("new_mesh_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("4-Char Mesh ID");
                        ui.add(
                            egui::TextEdit::singleline(id_input)
                                .char_limit(4)
                                .desired_width(120.0),
                        );
                        ui.end_row();

                        ui.label("Map Name");
                        ui.add(
                            egui::TextEdit::singleline(name_input)
                                .char_limit(31)
                                .desired_width(220.0),
                        );
                        ui.end_row();

                        ui.label("Colormap Width (px)");
                        ui.add(
                            egui::DragValue::new(pixel_width)
                                .speed(252.0)
                                .range(MESH_MIN_PIXELS..=MESH_MAX_PIXELS),
                        );
                        ui.end_row();

                        ui.label("Colormap Height (px)");
                        ui.add(
                            egui::DragValue::new(pixel_height)
                                .speed(252.0)
                                .range(MESH_MIN_PIXELS..=MESH_MAX_PIXELS),
                        );
                        ui.end_row();
                    });

                let palette = BallisticPalette::for_ui(ui);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "Snapped size: {snapped_w} x {snapped_h} px ({sw} x {sh} submeshes, {} x {} cells)",
                        sw * 32,
                        sh * 32
                    ))
                    .small()
                    .color(palette.accent_text),
                );
                ui.label(
                    RichText::new(
                        "Creates mesh + blank terrain txst + default glli + stli + SBEntryTag.",
                    )
                    .small()
                    .color(palette.muted_text),
                );

                render_modal_error(ui, error.as_deref());
                ui.add_space(4.0);
                submit = render_modal_submit_cancel(ui, "Create Mesh", true, keep_open);
            });

        if !open {
            *keep_open = false;
        }
        if submit {
            match validate_fourcc_input(id_input) {
                Ok(mesh_id) => {
                    let spec = NewMeshSpec {
                        mesh_id,
                        name: name_input.clone(),
                        pixel_width: *pixel_width,
                        pixel_height: *pixel_height,
                    };
                    match create_new_mesh_in_project(&mut self.project, &spec) {
                        Ok(bundle) => {
                            self.bump_scene_revision();
                            self.selected_project_tag = Some(bundle.mesh_key);
                            self.open_or_focus_tab(ctx, bundle.mesh_key);
                            self.status_message = format!(
                                "Created mesh {} ({}x{} submeshes) with {}, {}, {}",
                                bundle.mesh_key,
                                bundle.submesh_w,
                                bundle.submesh_h,
                                bundle.txst_key,
                                bundle.glli_key,
                                bundle.stli_key
                            );
                            *keep_open = false;
                        }
                        Err(e) => *error = Some(e.to_string()),
                    }
                }
                Err(e) => *error = Some(e),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_edit_marker_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        selected: &[usize],
        single: bool,
        x_world: &mut f32,
        y_world: &mut f32,
        z_world: &mut f32,
        elevation_world: &mut f32,
        ground_y: &mut f32,
        lock_mode: &mut HeightLockMode,
        apply_z: &mut bool,
        apply_elev: &mut bool,
        yaw_deg: &mut f32,
        apply_yaw: &mut bool,
        pitch_deg: &mut f32,
        apply_pitch: &mut bool,
        roll_deg: &mut f32,
        apply_roll: &mut bool,
        difficulty: &mut i16,
        apply_difficulty: &mut bool,
        flags: &mut [Option<bool>; 5],
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut submit = false;
        let title = if single {
            format!("Edit Marker #{}", selected[0])
        } else {
            format!("Batch Edit {} Markers", selected.len())
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if single {
                    let mut xy_changed = false;
                    egui::Grid::new("edit_marker_pos_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("World X (cells)");
                            if ui.add(egui::DragValue::new(x_world).speed(0.05)).changed() {
                                xy_changed = true;
                            }
                            ui.end_row();

                            ui.label("World Y (cells)");
                            if ui.add(egui::DragValue::new(y_world).speed(0.05)).changed() {
                                xy_changed = true;
                            }
                            ui.end_row();
                        });
                    if xy_changed && let Some(s) = self.mesh_sessions.get(&mesh_key) {
                        *ground_y = s.editable.mesh.terrain_height_at(*x_world, *y_world);
                        match *lock_mode {
                            HeightLockMode::LockElevation => {
                                *z_world = *ground_y + *elevation_world;
                            }
                            HeightLockMode::LockZ => {
                                *elevation_world = *z_world - *ground_y;
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.radio_value(lock_mode, HeightLockMode::LockElevation, "Lock Elevation");
                        ui.radio_value(lock_mode, HeightLockMode::LockZ, "Lock Z");
                    });
                    ui.separator();
                }

                egui::Grid::new("edit_marker_fields_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        if single {
                            ui.label("World Z");
                        } else {
                            ui.checkbox(apply_z, "Set World Z");
                        }
                        if ui
                            .add_enabled(
                                single || *apply_z,
                                egui::DragValue::new(z_world).speed(0.05),
                            )
                            .changed()
                        {
                            *apply_z = true;
                            *apply_elev = false;
                            *elevation_world = *z_world - *ground_y;
                        }
                        ui.end_row();

                        if single {
                            ui.label("Elevation");
                        } else {
                            ui.checkbox(apply_elev, "Set Elevation");
                        }
                        if ui
                            .add_enabled(
                                single || *apply_elev,
                                egui::DragValue::new(elevation_world).speed(0.05),
                            )
                            .changed()
                        {
                            *apply_elev = true;
                            *apply_z = false;
                            *z_world = *ground_y + *elevation_world;
                        }
                        ui.end_row();

                        for (label, batch_label, value, apply_flag) in [
                            ("Yaw (deg)", "Set Yaw (deg)", &mut *yaw_deg, &mut *apply_yaw),
                            (
                                "Pitch (deg)",
                                "Set Pitch (deg)",
                                &mut *pitch_deg,
                                &mut *apply_pitch,
                            ),
                            (
                                "Roll (deg)",
                                "Set Roll (deg)",
                                &mut *roll_deg,
                                &mut *apply_roll,
                            ),
                        ] {
                            if single {
                                ui.label(label);
                            } else {
                                ui.checkbox(apply_flag, batch_label);
                            }
                            if ui
                                .add_enabled(
                                    single || *apply_flag,
                                    egui::DragValue::new(value).speed(1.0).range(0.0..=360.0),
                                )
                                .changed()
                            {
                                *apply_flag = true;
                            }
                            ui.end_row();
                        }

                        if single {
                            ui.label("Min Difficulty");
                        } else {
                            ui.checkbox(apply_difficulty, "Set Difficulty");
                        }
                        ui.add_enabled_ui(single || *apply_difficulty, |ui| {
                            ui.horizontal(|ui| {
                                if ui.radio_value(difficulty, 0, "Weak").changed() {
                                    *apply_difficulty = true;
                                }
                                if ui.radio_value(difficulty, 2, "Mighty").changed() {
                                    *apply_difficulty = true;
                                }
                                if ui.radio_value(difficulty, 4, "Legendary").changed() {
                                    *apply_difficulty = true;
                                }
                            });
                        });
                        ui.end_row();
                    });

                ui.separator();
                ui.label(RichText::new("Flags").strong());
                let flag_labels = [
                    "Invisible",
                    "Stone",
                    "Detonates Immediately",
                    "Invisible Observer",
                    "Netgame Target",
                ];
                for (fi, label) in flag_labels.iter().enumerate() {
                    if single {
                        let mut checked = flags[fi].unwrap_or(false);
                        if ui.checkbox(&mut checked, *label).changed() {
                            flags[fi] = Some(checked);
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(*label);
                            let state_label = match flags[fi] {
                                None => "Mixed",
                                Some(true) => "On",
                                Some(false) => "Off",
                            };
                            if ui.small_button(state_label).clicked() {
                                flags[fi] = match flags[fi] {
                                    None => Some(true),
                                    Some(true) => Some(false),
                                    Some(false) => None,
                                };
                            }
                        });
                    }
                }

                ui.add_space(4.0);
                submit = render_modal_submit_cancel(ui, "Apply", true, keep_open);
            });

        if !open {
            *keep_open = false;
        }
        if submit {
            let patch = MarkerEditPatch {
                x_world: single.then_some(*x_world),
                y_world: single.then_some(*y_world),
                z_world: (*apply_z).then_some(*z_world),
                elevation_world: (*apply_elev).then_some(*elevation_world),
                lock_mode: *lock_mode,
                yaw_deg: (*apply_yaw).then_some(*yaw_deg),
                pitch_deg: (*apply_pitch).then_some(*pitch_deg),
                roll_deg: (*apply_roll).then_some(*roll_deg),
                difficulty: (*apply_difficulty).then_some(*difficulty),
                flag_invisible: flags[0],
                flag_stone: flags[1],
                flag_detonates_immediately: flags[2],
                flag_invisible_observer: flags[3],
                flag_netgame_target: flags[4],
            };
            let sel_set: std::collections::HashSet<usize> = selected.iter().copied().collect();
            let count = sel_set.len();
            if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                let cmd = cmd_batch_edit_markers(&mut session.editable, &sel_set, &patch);
                if !cmd.is_noop() {
                    session.undo.push(cmd);
                    self.persist_and_sync_mesh(
                        ctx,
                        mesh_key,
                        MeshSyncScope::MARKERS,
                        format!("Updated {count} marker(s)"),
                    );
                }
            }
            *keep_open = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_edit_marker_palette_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        edit_index: Option<usize>,
        marker_type: &mut i16,
        tag_id_input: &mut String,
        tag_filter: &mut String,
        team_index: &mut i16,
        flags: &mut i16,
        extra_flags: &mut u32,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut submit = false;
        let title = if edit_index.is_some() {
            "Edit Marker Palette"
        } else {
            "New Marker Palette"
        };
        let needed_group = palette_type_tag_group(*marker_type);
        let use_m2_unit_picker = self.m2_target_mode
            && *marker_type == mandrake_tag::mesh::MarkerPaletteEntry::TYPE_UNIT
            && self.m2_context.is_some();
        let m2_unit_options: Vec<(FourCC, String, i16)> = if use_m2_unit_picker {
            self.m2_context
                .as_ref()
                .map(|m2| {
                    m2.filter_units(tag_filter)
                        .into_iter()
                        .map(|u| (u.id, u.name.clone(), u.point_cost))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let m2_mapping_preview: Option<String> = if use_m2_unit_picker
            && !project_uses_native_m2_units(&self.project, mesh_key.id)
            && let Ok(current_fcc) = validate_fourcc_input(tag_id_input)
            && let Some(m2) = self.m2_context.as_ref()
        {
            let m3_arch = self.project.effective_archive(self.catalog.as_ref()).ok();
            let mapping = mandrake_m3_in_m2::map_m3_unit_to_m2_optional(
                current_fcc,
                m2.archive(),
                m3_arch.as_ref(),
                false,
            );
            let cost = m2.unit_info(mapping.m2_tag).map_or(0, |u| u.point_cost);
            let name = m2
                .unit_info(mapping.m2_tag)
                .map_or_else(|| mapping.m2_tag.to_string(), |u| u.name.clone());
            Some(format!(
                "Stock M3 '{}' -> Myth II '{}' ({name}, {cost} pts)",
                current_fcc, mapping.m2_tag
            ))
        } else {
            None
        };
        let tag_options = if use_m2_unit_picker {
            Vec::new()
        } else {
            needed_group
                .map(|g| self.list_tags_for_group(g, tag_filter))
                .unwrap_or_default()
        };

        egui::Window::new(title)
            .collapsible(false)
            .default_width(if use_m2_unit_picker { 460.0 } else { 420.0 })
            .open(&mut open)
            .show(ctx, |ui| {
                let palette = BallisticPalette::for_ui(ui);
                if let Some(preview) = &m2_mapping_preview {
                    egui::Frame::new()
                        .fill(palette.info_banner_bg)
                        .stroke(Stroke::new(1.0, palette.info_banner_border))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(preview)
                                    .small()
                                    .color(palette.info_banner_text),
                            );
                        });
                    ui.add_space(4.0);
                }
                egui::Grid::new("edit_palette_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Marker Type");
                        if edit_index.is_none() {
                            egui::ComboBox::from_id_salt("palette_marker_type_cb")
                                .selected_text(palette_type_label(*marker_type))
                                .show_ui(ui, |ui| {
                                    for &(ty, label, _) in &PALETTE_TYPE_OPTIONS {
                                        if ui.selectable_value(marker_type, ty, label).changed() {
                                            tag_filter.clear();
                                            tag_id_input.clear();
                                        }
                                    }
                                });
                        } else {
                            ui.label(palette_type_label(*marker_type));
                        }
                        ui.end_row();

                        if let Some(grp) = needed_group {
                            if use_m2_unit_picker {
                                ui.label("Myth II Unit");
                            } else {
                                ui.label(format!("Tag ({grp})"));
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(tag_id_input)
                                            .char_limit(4)
                                            .desired_width(64.0),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(tag_filter)
                                            .hint_text(if use_m2_unit_picker {
                                                "Filter Myth II units..."
                                            } else {
                                                "Filter tags..."
                                            })
                                            .desired_width(180.0),
                                    );
                                });
                                if use_m2_unit_picker {
                                    ui.label(
                                        RichText::new(format!(
                                            "Myth II archive units ({} matches) with mons trading costs",
                                            m2_unit_options.len()
                                        ))
                                        .small()
                                        .color(palette.muted_text),
                                    );
                                }
                                egui::ScrollArea::vertical()
                                    .id_salt("palette_tag_picker_scroll")
                                    .max_height(if use_m2_unit_picker { 150.0 } else { 110.0 })
                                    .show(ui, |ui| {
                                        if use_m2_unit_picker {
                                            for (id, name, cost) in m2_unit_options.iter().take(200)
                                            {
                                                let id_str = id.to_string();
                                                let selected = *tag_id_input == id_str;
                                                if ui
                                                    .selectable_label(
                                                        selected,
                                                        format!("[{id_str}] {name}  —  {cost} pts"),
                                                    )
                                                    .clicked()
                                                {
                                                    *tag_id_input = id_str;
                                                }
                                            }
                                        } else {
                                            for (id, name) in tag_options.iter().take(120) {
                                                let id_str = id.to_string();
                                                let selected = *tag_id_input == id_str;
                                                if ui
                                                    .selectable_label(
                                                        selected,
                                                        format!("[{id_str}] {name}"),
                                                    )
                                                    .clicked()
                                                {
                                                    *tag_id_input = id_str;
                                                }
                                            }
                                        }
                                    });
                            });
                            ui.end_row();
                        }

                        ui.label("Team Index");
                        ui.add(egui::DragValue::new(team_index).range(-16..=32));
                        ui.end_row();
                    });

                ui.separator();
                ui.label(RichText::new("Properties").strong());
                for (bit, label) in [
                    (PALETTE_FLAG_UNCONTROLLABLE, "Uncontrollable"),
                    (PALETTE_FLAG_MAY_BE_TRADED, "May Be Traded"),
                    (PALETTE_FLAG_MAY_USE_VETERANS, "May Use Veterans"),
                    (PALETTE_FLAG_MUST_USE_VETERANS, "Must Use Veterans"),
                    (PALETTE_FLAG_AMBIENT_LIFE, "Is Ambient Life"),
                    (PALETTE_FLAG_HUNTED_CREATURE, "Is Hunted Creature"),
                ] {
                    let mut val = (*flags & bit) != 0;
                    if ui.checkbox(&mut val, label).changed() {
                        if val {
                            *flags |= bit;
                        } else {
                            *flags &= !bit;
                        }
                    }
                }

                ui.separator();
                ui.label(RichText::new("Netgame Types").strong());
                egui::Grid::new("palette_netgame_grid")
                    .num_columns(2)
                    .spacing([12.0, 2.0])
                    .show(ui, |ui| {
                        for (bit_idx, name) in NETGAME_TYPE_NAMES.iter().enumerate() {
                            let bit = 1u32 << bit_idx;
                            let mut val = (*extra_flags & bit) != 0;
                            if ui.checkbox(&mut val, *name).changed() {
                                if val {
                                    *extra_flags |= bit;
                                } else {
                                    *extra_flags &= !bit;
                                }
                            }
                            if bit_idx % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });

                render_modal_error(ui, error.as_deref());
                ui.add_space(4.0);
                submit = render_modal_submit_cancel(ui, "Save Palette", true, keep_open);
            });

        if !open {
            *keep_open = false;
        }
        if submit {
            let tag_id_res = if needed_group.is_some() {
                validate_fourcc_input(tag_id_input)
            } else {
                Ok(FourCC([0xff; 4]))
            };
            match tag_id_res {
                Ok(tag_id) => {
                    let entry =
                        make_palette_entry(*marker_type, tag_id, *team_index, *flags, *extra_flags);
                    if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                        let (cmd_opt, msg) = if let Some(idx) = edit_index {
                            (
                                cmd_edit_palette(&mut session.editable, idx, entry),
                                format!("Updated palette #{idx}"),
                            )
                        } else {
                            let (new_idx, cmd) = cmd_add_palette(&mut session.editable, entry);
                            session.selected_palette = Some(new_idx);
                            (Some(cmd), format!("Added palette #{new_idx}"))
                        };
                        if let Some(cmd) = cmd_opt
                            && !cmd.is_noop()
                        {
                            session.undo.push(cmd);
                            self.persist_and_sync_mesh(ctx, mesh_key, MeshSyncScope::MARKERS, msg);
                        }
                    }
                    *keep_open = false;
                }
                Err(e) => *error = Some(e),
            }
        }
    }

    fn render_mesh_header_modal(
        &mut self,
        ctx: &egui::Context,
        state: &mut MeshHeaderModalState,
        keep_open: &mut bool,
    ) {
        let mesh_key = state.mesh_key;
        let read_only = !self.project.contains(mesh_key);
        let action =
            render_mesh_header_window(ctx, state, &self.project, self.catalog.as_ref(), read_only);
        match action {
            MeshHeaderModalAction::None => {}
            MeshHeaderModalAction::Cancel => {
                *keep_open = false;
            }
            MeshHeaderModalAction::Apply | MeshHeaderModalAction::ApplyAndClose => {
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    state.draft.apply_to_editable(&mut session.editable);
                    session.invalidate_colormap_cache();
                    session.invalidate_baked_lightmap();
                    session.mark_lint_dirty();
                    state.draft.dirty = false;
                    match session.editable.to_bytes() {
                        Ok(bytes) => {
                            let byte_len = bytes.len();
                            self.project.replace_tag_data(mesh_key, bytes);
                            self.project.sync_entry_tags_from_meshes();
                            if let Some(tab_idx) =
                                self.open_tabs.iter().position(|t| t.key == mesh_key)
                                && let Some(tag) = self.project.get_tag(mesh_key)
                            {
                                self.open_tabs[tab_idx].byte_len = byte_len;
                                self.open_tabs[tab_idx].inspection =
                                    inspect_tag(mesh_key.group, &tag.data);
                            }
                            self.bump_scene_revision();
                            self.error_banner = None;
                            self.status_message = format!("Updated mesh header for {mesh_key}");
                            ctx.request_repaint();
                        }
                        Err(e) => {
                            self.error_banner =
                                Some(format!("Failed to serialize mesh header: {e}"));
                        }
                    }
                }
                if action == MeshHeaderModalAction::ApplyAndClose {
                    *keep_open = false;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_import_colormap_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        path: Option<&PathBuf>,
        quality: &mut u8,
        allow_resize: &mut bool,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut pick_clicked = false;
        let mut run_import = false;
        let dims_hint = self.mesh_sessions.get(&mesh_key).map(|s| {
            expected_colormap_dimensions(s.editable.mesh.submesh_w, s.editable.mesh.submesh_h)
        });
        egui::Window::new("Import New Colormap")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if let Some(((iw, ih), (fw, fh))) = dims_hint {
                    ui.label(format!(
                        "Expected dimensions: {iw}x{ih} (252 px/submesh) or {fw}x{fh} (256 px/submesh)"
                    ));
                }
                pick_clicked = render_file_pick_row(ui, None, path, "(no file selected)");
                ui.add(egui::Slider::new(quality, 1..=100).text("JPEG Quality"));
                ui.checkbox(
                    allow_resize,
                    "Allow bilinear resize if image dimensions differ",
                );
                render_modal_error(ui, error.as_deref());
                run_import = render_modal_submit_cancel(ui, "Import", path.is_some(), keep_open);
            });
        if pick_clicked {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::Colormap,
                "Select Colormap Image (PNG/JPEG)",
            );
        }
        if run_import && let Some(img_path) = path.cloned() {
            let res = load_image_from_path(&img_path).and_then(|img| {
                let session = self
                    .mesh_sessions
                    .get_mut(&mesh_key)
                    .ok_or_else(|| anyhow::anyhow!("Mesh session not open"))?;
                apply_colormap_import_to_project(
                    &mut self.project,
                    mesh_key,
                    &mut session.editable,
                    &img,
                    ColormapImportOptions {
                        quality: *quality,
                        allow_resize: *allow_resize,
                    },
                )
            });
            match res {
                Ok((txst_id, dim_match)) => {
                    let txst_key = TagKey::new(FourCC(*b"txst"), txst_id);
                    let txst_len = self.project.get_tag(txst_key).map_or(0, |t| t.data.len());
                    let tab_warning = self.sync_open_txst_editor_after_external_write(
                        txst_key,
                        txst_len,
                        "colormap import",
                    );
                    if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                        session.invalidate_colormap_cache();
                        session.mark_lint_dirty();
                    }
                    self.bump_scene_revision();
                    if let Some(tab_idx) = self.open_tabs.iter().position(|t| t.key == mesh_key)
                        && let Some(tag) = self.project.get_tag(mesh_key)
                    {
                        self.open_tabs[tab_idx].byte_len = tag.data.len();
                        self.open_tabs[tab_idx].inspection = inspect_tag(mesh_key.group, &tag.data);
                    }
                    self.error_banner = tab_warning;
                    self.status_message = format!(
                        "Imported colormap into txst:{txst_id} ({})",
                        dim_match.describe()
                    );
                    *keep_open = false;
                    ctx.request_repaint();
                }
                Err(e) => *error = Some(e.to_string()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_import_displacement_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        path: Option<&PathBuf>,
        min_height_wu: &mut f32,
        max_height_wu: &mut f32,
        target_render: &mut bool,
        target_physics: &mut bool,
        modify_markers: &mut bool,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut pick_clicked = false;
        let mut run_import = false;
        let cell_dims = self
            .mesh_sessions
            .get(&mesh_key)
            .map(|s| (s.editable.mesh.cell_width, s.editable.mesh.cell_height));
        egui::Window::new("Import Displacement Map")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if let Some((cw, ch)) = cell_dims {
                    ui.label(format!(
                        "Mesh cells: {cw}x{ch} (supports full-res or 1/8-scale {}x{} greyscale PNG/JPEG)",
                        cw / 8,
                        ch / 8
                    ));
                }
                pick_clicked = render_file_pick_row(ui, None, path, "(no file selected)");
                egui::Grid::new("import_disp_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Min Height (black = 0, WU)");
                        ui.add(
                            egui::DragValue::new(min_height_wu)
                                .speed(0.25)
                                .range(-63.0..=63.0),
                        );
                        ui.end_row();
                        ui.label("Max Height (white = 255, WU)");
                        ui.add(
                            egui::DragValue::new(max_height_wu)
                                .speed(0.25)
                                .range(-63.0..=63.0),
                        );
                        ui.end_row();
                    });
                ui.horizontal(|ui| {
                    ui.checkbox(target_render, "Modify Render Grid");
                    ui.checkbox(target_physics, "Modify Physics Grid");
                });
                ui.checkbox(modify_markers, "Adjust marker heights with terrain");
                render_modal_error(ui, error.as_deref());
                run_import = render_modal_submit_cancel(ui, "Import", path.is_some(), keep_open);
            });
        if pick_clicked {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::Displacement,
                "Select Displacement Map (PNG/JPEG)",
            );
        }
        if run_import && let Some(img_path) = path.cloned() {
            let res = load_luma_from_path(&img_path).and_then(|(w, h, luma)| {
                let session = self
                    .mesh_sessions
                    .get_mut(&mesh_key)
                    .ok_or_else(|| anyhow::anyhow!("Mesh session not open"))?;
                let cmd = cmd_import_displacement(
                    &mut session.editable,
                    w,
                    h,
                    &luma,
                    DisplacementImportOptions {
                        min_height_wu: *min_height_wu,
                        max_height_wu: *max_height_wu,
                        target: DisplacementTarget {
                            render: *target_render,
                            physics: *target_physics,
                        },
                        modify_markers: *modify_markers,
                    },
                )?;
                let has_markers = match &cmd {
                    crate::undo::MeshEditCommand::Cells { marker_heights, .. } => {
                        !marker_heights.is_empty()
                    }
                    _ => false,
                };
                session.undo.push(cmd);
                Ok((w, h, has_markers))
            });
            match res {
                Ok((w, h, has_markers)) => {
                    let scope = MeshSyncScope {
                        terrain: true,
                        water: false,
                        markers: has_markers,
                        map_actions: false,
                        colormap: false,
                        lightmap: false,
                    };
                    self.persist_and_sync_mesh(
                        ctx,
                        mesh_key,
                        scope,
                        format!("Imported {w}x{h} displacement map"),
                    );
                    *keep_open = false;
                }
                Err(e) => *error = Some(e.to_string()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    fn render_import_terrain_type_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        path: Option<&PathBuf>,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut pick_clicked = false;
        let mut run_import = false;
        egui::Window::new("Import Terrain Type Map")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(
                    "Maps each pixel RGB to the nearest of the 16 Myth III terrain type colors.",
                );
                pick_clicked = render_file_pick_row(ui, None, path, "(no file selected)");
                render_modal_error(ui, error.as_deref());
                run_import = render_modal_submit_cancel(ui, "Import", path.is_some(), keep_open);
            });
        if pick_clicked {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::TerrainType,
                "Select Terrain Type Map (PNG/JPEG)",
            );
        }
        if run_import && let Some(img_path) = path.cloned() {
            let res = load_image_from_path(&img_path).and_then(|img| {
                let session = self
                    .mesh_sessions
                    .get_mut(&mesh_key)
                    .ok_or_else(|| anyhow::anyhow!("Mesh session not open"))?;
                let cmd = cmd_import_terrain_type_map(&mut session.editable, &img)?;
                session.undo.push(cmd);
                Ok((img.width, img.height))
            });
            match res {
                Ok((w, h)) => {
                    self.persist_and_sync_mesh(
                        ctx,
                        mesh_key,
                        MeshSyncScope::TERRAIN,
                        format!("Imported {w}x{h} terrain type map"),
                    );
                    *keep_open = false;
                }
                Err(e) => *error = Some(e.to_string()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_import_media_map_modal(
        &mut self,
        ctx: &egui::Context,
        mesh_key: TagKey,
        path: Option<&PathBuf>,
        threshold: &mut u8,
        constant_mode: &mut bool,
        constant_height_wu: &mut f32,
        min_height_wu: &mut f32,
        max_height_wu: &mut f32,
        clear_below: &mut bool,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut pick_clicked = false;
        let mut run_import = false;
        egui::Window::new("Import Media Map")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                pick_clicked = render_file_pick_row(ui, None, path, "(no file selected)");
                ui.add(egui::Slider::new(threshold, 1..=255).text("Brightness Threshold"));
                ui.horizontal(|ui| {
                    ui.radio_value(constant_mode, true, "Constant Height");
                    ui.radio_value(constant_mode, false, "Scale by Brightness");
                });
                if *constant_mode {
                    ui.horizontal(|ui| {
                        ui.label("Media Height (WU)");
                        ui.add(
                            egui::DragValue::new(constant_height_wu)
                                .speed(0.1)
                                .range(-63.0..=63.0),
                        );
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Min WU");
                        ui.add(
                            egui::DragValue::new(min_height_wu)
                                .speed(0.1)
                                .range(-63.0..=63.0),
                        );
                        ui.label("Max WU");
                        ui.add(
                            egui::DragValue::new(max_height_wu)
                                .speed(0.1)
                                .range(-63.0..=63.0),
                        );
                    });
                }
                ui.checkbox(clear_below, "Clear media flags below threshold");
                render_modal_error(ui, error.as_deref());
                run_import = render_modal_submit_cancel(ui, "Import", path.is_some(), keep_open);
            });
        if pick_clicked {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::MediaMap,
                "Select Media Map (PNG/JPEG)",
            );
        }
        if run_import && let Some(img_path) = path.cloned() {
            let mode = if *constant_mode {
                MediaHeightMode::Constant(*constant_height_wu)
            } else {
                MediaHeightMode::Scaled {
                    min_wu: *min_height_wu,
                    max_wu: *max_height_wu,
                }
            };
            let res = load_luma_from_path(&img_path).and_then(|(w, h, luma)| {
                let session = self
                    .mesh_sessions
                    .get_mut(&mesh_key)
                    .ok_or_else(|| anyhow::anyhow!("Mesh session not open"))?;
                let cmd = cmd_import_media_map(
                    &mut session.editable,
                    w,
                    h,
                    &luma,
                    MediaImportOptions {
                        threshold: *threshold,
                        height_mode: mode,
                        clear_below_threshold: *clear_below,
                    },
                )?;
                session.undo.push(cmd);
                Ok((w, h))
            });
            match res {
                Ok((w, h)) => {
                    self.persist_and_sync_mesh(
                        ctx,
                        mesh_key,
                        MeshSyncScope::TERRAIN_AND_WATER,
                        format!("Imported {w}x{h} media map"),
                    );
                    *keep_open = false;
                }
                Err(e) => *error = Some(e.to_string()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_collapse_terrain_detail_modal(
        &mut self,
        ctx: &egui::Context,
        terrain_id: &mut Option<FourCC>,
        detail_id: &mut Option<FourCC>,
        output_id: &mut String,
        output_name: &mut String,
        quality: &mut u8,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut run_collapse = false;
        egui::Window::new("Collapse Terrain Detail")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Grid::new("collapse_detail_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        render_tag_picker(
                            ui,
                            "collapse_terrain",
                            "Terrain Colormap (txst)",
                            terrain_id,
                            &[FourCC(*b"txst")],
                            &self.project,
                            self.catalog.as_ref(),
                            false,
                        );
                        ui.end_row();
                        render_tag_picker(
                            ui,
                            "collapse_detail",
                            "Detail Stack (txst)",
                            detail_id,
                            &[FourCC(*b"txst")],
                            &self.project,
                            self.catalog.as_ref(),
                            false,
                        );
                        ui.end_row();
                        ui.label("Output Tag ID (4CC)");
                        ui.add(
                            egui::TextEdit::singleline(output_id)
                                .char_limit(4)
                                .desired_width(64.0),
                        );
                        ui.end_row();
                        ui.label("Output Tag Name");
                        ui.text_edit_singleline(output_name);
                        ui.end_row();
                        ui.label("JPEG Quality");
                        ui.add(egui::Slider::new(quality, 1..=100));
                        ui.end_row();
                    });
                render_modal_error(ui, error.as_deref());
                run_collapse = render_modal_submit_cancel(
                    ui,
                    "Collapse into Active Plugin",
                    terrain_id.is_some() && detail_id.is_some(),
                    keep_open,
                );
            });
        if run_collapse {
            match (*terrain_id, *detail_id, validate_fourcc_input(output_id)) {
                (Some(t_id), Some(d_id), Ok(out_id)) => {
                    match run_collapse_terrain_detail(
                        &mut self.project,
                        self.catalog.as_ref(),
                        t_id,
                        d_id,
                        out_id,
                        output_name,
                        *quality,
                    ) {
                        Ok(out_key) => {
                            self.tag_editors.remove(&out_key);
                            self.bump_scene_revision();
                            self.open_or_focus_tab(ctx, out_key);
                            self.error_banner = None;
                            self.status_message = format!(
                                "Collapsed terrain detail ({t_id} + {d_id}) into {out_key}"
                            );
                            *keep_open = false;
                        }
                        Err(e) => *error = Some(e.to_string()),
                    }
                }
                (_, _, Err(msg)) => *error = Some(msg),
                _ => *error = Some("Select both terrain and detail txst tags".to_owned()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_merge_txst_rgb_alpha_modal(
        &mut self,
        ctx: &egui::Context,
        txst_key: TagKey,
        stack_idx: usize,
        layer_idx: usize,
        rgb_path: Option<&PathBuf>,
        alpha_path: Option<&PathBuf>,
        use_jpeg: &mut bool,
        quality: &mut u8,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut pick_rgb = false;
        let mut pick_alpha = false;
        let mut run_merge = false;
        egui::Window::new("Merge RGB and Alpha")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                pick_rgb = render_file_pick_row(ui, Some("RGB Image:"), rgb_path, "(none)");
                pick_alpha = render_file_pick_row(ui, Some("Alpha Image:"), alpha_path, "(none)");
                ui.horizontal(|ui| {
                    ui.radio_value(use_jpeg, true, "JPEG RGBA");
                    ui.radio_value(use_jpeg, false, "Raw RGBA32");
                });
                if *use_jpeg {
                    ui.add(egui::Slider::new(quality, 1..=100).text("Quality"));
                }
                render_modal_error(ui, error.as_deref());
                run_merge = render_modal_submit_cancel(
                    ui,
                    "Merge",
                    rgb_path.is_some() && alpha_path.is_some(),
                    keep_open,
                );
            });
        if pick_rgb {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::MergeRgb,
                "Select RGB Image (PNG/JPEG)",
            );
        }
        if pick_alpha {
            self.trigger_modal_image_pick(
                ctx,
                ImageModalPickTarget::MergeAlpha,
                "Select Alpha Image (PNG/JPEG)",
            );
        }
        if run_merge && let (Some(rp), Some(ap)) = (rgb_path.cloned(), alpha_path.cloned()) {
            let res = (|| -> anyhow::Result<()> {
                let rgb_img = load_image_from_path(&rp)?;
                let (aw, ah, alpha_luma) = load_luma_from_path(&ap)?;
                let merged = txst_merge_rgb_and_alpha(
                    &rgb_img,
                    aw,
                    ah,
                    &alpha_luma,
                    (*use_jpeg).then_some(*quality),
                )?;
                if let Some(TagEditorSession::Txst(state)) = self.tag_editors.get_mut(&txst_key)
                    && let Some(stack) = state.txst.stacks.get_mut(stack_idx)
                    && let Some(tex) = stack.textures.get_mut(layer_idx)
                {
                    let mut next = merged;
                    next.flags = tex.flags;
                    next.metadata = tex.metadata;
                    *tex = next;
                    state.dirty = true;
                    state.bump_revision();
                }
                Ok(())
            })();
            match res {
                Ok(()) => {
                    self.error_banner = None;
                    self.status_message = format!(
                        "Merged RGB + Alpha into {txst_key} stack {stack_idx} layer {layer_idx}"
                    );
                    *keep_open = false;
                }
                Err(e) => *error = Some(e.to_string()),
            }
        }
        if !open {
            *keep_open = false;
        }
    }

    fn render_bake_lightmap_modal(
        &mut self,
        ctx: &egui::Context,
        key: TagKey,
        error: &mut Option<String>,
        keep_open: &mut bool,
    ) {
        let mut open = true;
        let mut do_preview = false;
        let mut do_bake_to_colormap = false;
        let mut do_reset_preview = false;
        let mut do_export_png = false;
        let mut do_copy_editable = false;

        let bake_busy_label = self.lightmap_bake_status_for(key);
        let any_bake_running = self.is_lightmap_bake_running();
        let mesh_read_only = !self.project.contains(key);
        let colormap_access = self.colormap_access_for_mesh(key);
        let can_bake_to_colormap =
            !mesh_read_only && matches!(colormap_access, ColormapAccess::Editable(_));
        let glli_label = self
            .mesh_sessions
            .get(&key)
            .and_then(|s| s.editable.header.global_lighting_tag)
            .map_or_else(
                || "(none — using default global light)".to_owned(),
                |id| format!("glli:{id}"),
            );
        let preview_active = self
            .mesh_sessions
            .get(&key)
            .is_some_and(|s| s.lightmap_preview_active);
        let baked_dims = self
            .mesh_sessions
            .get(&key)
            .and_then(|s| s.last_baked_lightmap.as_ref())
            .map(|lm| (lm.width, lm.height));

        egui::Window::new(format!("Bake Lightmap — {key}"))
            .collapsible(false)
            .resizable(false)
            .min_width(480.0)
            .default_width(500.0)
            .open(&mut open)
            .show(ctx, |ui| {
                let palette = BallisticPalette::for_ui(ui);

                egui::Frame::new()
                    .fill(palette.card_bg)
                    .stroke(Stroke::new(1.0, palette.card_border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_min_width((ui.available_width() - 2.0).max(200.0));
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Global Lighting:")
                                    .small()
                                    .strong()
                                    .color(palette.secondary_text),
                            );
                            ui.label(
                                RichText::new(&glli_label)
                                    .monospace()
                                    .small()
                                    .color(palette.body_text),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Viewport Status:")
                                    .small()
                                    .strong()
                                    .color(palette.secondary_text),
                            );
                            if let Some(status) = bake_busy_label {
                                ui.spinner();
                                ui.label(
                                    RichText::new(status)
                                        .small()
                                        .strong()
                                        .color(palette.accent_text),
                                );
                            } else if preview_active {
                                let dims = baked_dims
                                    .map_or_else(String::new, |(w, h)| format!(" ({w}x{h})"));
                                ui.label(
                                    RichText::new(format!("Preview active{dims}"))
                                        .small()
                                        .strong()
                                        .color(palette.accent_text),
                                );
                            } else {
                                ui.label(
                                    RichText::new("Live glli lightmap")
                                        .small()
                                        .color(palette.muted_text),
                                );
                            }
                        });
                    });

                ui.add_space(6.0);

                if let Some(session) = self.mesh_sessions.get_mut(&key) {
                    let opts_before = session.lightmap_options;
                    let opts = &mut session.lightmap_options;
                    ui.add_enabled_ui(!any_bake_running, |ui| {
                        egui::Grid::new("bake_lightmap_options_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Sun Shadow Strength").color(palette.body_text),
                                );
                                ui.add(
                                    egui::Slider::new(&mut opts.sun_shadow_strength, 0.0..=1.0)
                                        .fixed_decimals(2),
                                );
                                ui.end_row();

                                ui.label(
                                    RichText::new("Soft Blur Radius (cells)")
                                        .color(palette.body_text),
                                );
                                ui.add(egui::Slider::new(&mut opts.soft_blur_radius, 0..=16));
                                ui.end_row();

                                ui.label(RichText::new("Ambient Floor").color(palette.body_text));
                                ui.add(
                                    egui::Slider::new(&mut opts.ambient_floor, 0.0..=1.0)
                                        .fixed_decimals(2),
                                );
                                ui.end_row();

                                ui.label(
                                    RichText::new("Bake-to-Colormap Blend")
                                        .color(palette.body_text),
                                );
                                ui.add(
                                    egui::Slider::new(
                                        &mut opts.bake_to_colormap_blend,
                                        0.0..=1.0,
                                    )
                                    .fixed_decimals(2),
                                );
                                ui.end_row();
                            });

                        ui.add_space(4.0);
                        ui.checkbox(
                            &mut opts.enable_terrain_shadows,
                            "Heightfield self-shadowing (ray-marched sun shadows)",
                        );
                        ui.checkbox(
                            &mut opts.include_loli_lights,
                            "Include local point lights (loli)",
                        );
                        ui.checkbox(
                            &mut opts.include_scenery_shadows,
                            "Include scenery shadow casters",
                        );
                    });
                    if session.lightmap_options != opts_before {
                        session.invalidate_baked_lightmap();
                    }
                }

                if !can_bake_to_colormap {
                    ui.add_space(6.0);
                    let banner_msg = match colormap_access {
                        ColormapAccess::MissingTag => {
                            "Mesh has no terrain_txst assigned; Bake to Colormap is unavailable."
                                .to_owned()
                        }
                        ColormapAccess::ReadOnly(txst_key) => format!(
                            "Read-only mesh or colormap ({txst_key}). Preview & Export PNG work; copy to active plugin to bake onto colormap."
                        ),
                        ColormapAccess::Editable(_) => {
                            "Mesh is read-only. Copy mesh to active plugin to bake onto colormap."
                                .to_owned()
                        }
                    };
                    egui::Frame::new()
                        .fill(palette.readonly_banner_bg)
                        .stroke(Stroke::new(1.0, palette.readonly_banner_border))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(banner_msg)
                                    .small()
                                    .color(palette.readonly_banner_text),
                            );
                            if !matches!(colormap_access, ColormapAccess::MissingTag)
                                && ui
                                    .add_enabled(
                                        !any_bake_running,
                                        egui::Button::new(
                                            RichText::new("Copy Mesh & Colormap to Plugin").small(),
                                        ),
                                    )
                                    .clicked()
                            {
                                do_copy_editable = true;
                            }
                        });
                }

                render_modal_error(ui, error.as_deref());

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let preview_btn = egui::Button::new(
                        RichText::new("Preview")
                            .strong()
                            .color(palette.primary_btn_text),
                    )
                    .fill(palette.primary_btn_bg);
                    if ui.add_enabled(!any_bake_running, preview_btn).clicked() {
                        do_preview = true;
                    }
                    if ui
                        .add_enabled(
                            !any_bake_running && can_bake_to_colormap,
                            egui::Button::new("Bake to Colormap"),
                        )
                        .clicked()
                    {
                        do_bake_to_colormap = true;
                    }
                    if ui
                        .add_enabled(
                            !any_bake_running && preview_active,
                            egui::Button::new("Reset Preview"),
                        )
                        .clicked()
                    {
                        do_reset_preview = true;
                    }
                    if ui
                        .add_enabled(!any_bake_running, egui::Button::new("Export PNG..."))
                        .clicked()
                    {
                        do_export_png = true;
                    }
                    ui.add_space(8.0);
                    if ui.button("Close").clicked() {
                        *keep_open = false;
                    }
                });
            });

        if do_copy_editable {
            self.copy_colormap_editable_to_plugin(ctx, key);
            *error = None;
        }
        if do_preview {
            match self.start_preview_baked_lightmap_async(ctx, key) {
                Ok(()) => *error = None,
                Err(e) => *error = Some(e),
            }
        }
        if do_bake_to_colormap {
            match self.start_bake_lightmap_to_colormap_async(ctx, key) {
                Ok(()) => *error = None,
                Err(e) => *error = Some(e),
            }
        }
        if do_reset_preview {
            self.reset_lightmap_preview(ctx, key);
            *error = None;
        }
        if do_export_png {
            self.trigger_export_baked_lightmap(ctx, key);
        }
        if !open {
            *keep_open = false;
        }
    }
}
