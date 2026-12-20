use super::*;

impl LauncherApp {
    pub(super) fn matches_builtin_shortcuts_query(raw_query: &str) -> bool {
        let q = raw_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        const KEYWORDS: [&str; 12] = [
            "console",
            "settings",
            "cvar",
            "tilde",
            "backquote",
            "~",
            "f8",
            "zoom",
            "scale",
            "ctrl+",
            "brightness",
            "night",
        ];
        KEYWORDS
            .iter()
            .any(|kw| q.contains(kw) || (q.len() >= 3 && kw.contains(&q)))
    }

    pub(super) fn poll_key_capture(&mut self, ctx: &egui::Context) {
        if self.modal.is_some() {
            self.key_capture = None;
            return;
        }
        let Some(mut capture) = self.key_capture else {
            return;
        };
        let events = ctx.input(|i| i.events.clone());
        let mut finished: Option<Option<KeyBinding>> = None;

        for event in events {
            match event {
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    repeat: false,
                    ..
                } => {
                    finished = Some(None);
                    break;
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                } => {
                    if is_egui_modifier_key(key) {
                        capture.pending_modifier = egui_key_to_myth_key(key, physical_key);
                    } else if let Some(binding) =
                        binding_from_egui_key(key, physical_key, modifiers)
                    {
                        finished = Some(Some(binding));
                        break;
                    }
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: false,
                    ..
                } => {
                    if is_egui_modifier_key(key)
                        && let Some(released) = egui_key_to_myth_key(key, physical_key)
                        && capture.pending_modifier == Some(released)
                    {
                        finished = Some(Some(KeyBinding {
                            key: released,
                            modifiers: KeyModifiers::default(),
                        }));
                        break;
                    }
                }
                egui::Event::Copy => {
                    if let Some(c) = MythKey::from_name("C") {
                        finished = Some(Some(KeyBinding {
                            key: c,
                            modifiers: KeyModifiers {
                                ctrl: true,
                                shift: false,
                                alt: false,
                            },
                        }));
                        break;
                    }
                }
                egui::Event::Cut => {
                    if let Some(x) = MythKey::from_name("X") {
                        finished = Some(Some(KeyBinding {
                            key: x,
                            modifiers: KeyModifiers {
                                ctrl: true,
                                shift: false,
                                alt: false,
                            },
                        }));
                        break;
                    }
                }
                egui::Event::Paste(_) => {
                    if let Some(v) = MythKey::from_name("V") {
                        finished = Some(Some(KeyBinding {
                            key: v,
                            modifiers: KeyModifiers {
                                ctrl: true,
                                shift: false,
                                alt: false,
                            },
                        }));
                        break;
                    }
                }
                _ => {}
            }
        }

        match finished {
            Some(Some(binding)) => {
                self.key_capture = None;
                self.controls
                    .profile_mut(capture.profile)
                    .set_bindings(capture.action, vec![binding]);
                self.on_controls_edited(capture.profile);
            }
            Some(None) => {
                self.key_capture = None;
            }
            None => {
                self.key_capture = Some(capture);
            }
        }
    }

    pub(super) fn render_controls_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_key_capture(&ctx);
        let palette = LauncherPalette::for_ui(ui);

        let mut changed = false;

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::symmetric(11, 8))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Profile:")
                            .strong()
                            .color(palette.secondary_text),
                    );
                    for candidate in ControlsProfile::ALL {
                        let selected = self.controls_profile == candidate;
                        let label = format!("{} ({})", candidate.label(), candidate.table_name());
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            self.controls_profile = candidate;
                            self.key_capture = None;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset Controls to Defaults").clicked() {
                            self.key_capture = None;
                            self.controls
                                .profile_mut(self.controls_profile)
                                .reset_to_defaults();
                            changed = true;
                        }
                        if ui
                            .button("Import from Myth II…")
                            .on_hover_text(
                                "Import keybindings and control options from a Myth II preferences/input file",
                            )
                            .clicked()
                        {
                            self.key_capture = None;
                            self.open_import_myth2_controls_modal();
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Layout:")
                            .strong()
                            .color(palette.secondary_text),
                    );
                    let current_preset = self.controls.profile(self.controls_profile).preset;
                    if ui
                        .selectable_label(
                            current_preset == LayoutPreset::RightHanded,
                            "Right Handed (WASD)",
                        )
                        .clicked()
                    {
                        self.key_capture = None;
                        self.controls
                            .profile_mut(self.controls_profile)
                            .apply_layout_preset(LayoutPreset::RightHanded);
                        changed = true;
                    }
                    if ui
                        .selectable_label(
                            current_preset == LayoutPreset::LeftHanded,
                            "Left Handed (Keypad)",
                        )
                        .clicked()
                    {
                        self.key_capture = None;
                        self.controls
                            .profile_mut(self.controls_profile)
                            .apply_layout_preset(LayoutPreset::LeftHanded);
                        changed = true;
                    }
                });
            });

        let active_profile = self.controls_profile;
        let options_table_label = match active_profile {
            ControlsProfile::Myth2 => "Mouse & camera behavior stored in [controls.options].",
            ControlsProfile::Tfl => "Mouse & camera behavior stored in [tfl.controls.options].",
        };
        let bindings_table_label = match active_profile {
            ControlsProfile::Myth2 => {
                "Stored in [controls.bindings]. Click any key button to rebind, or press Esc to cancel."
            }
            ControlsProfile::Tfl => {
                "Stored in [tfl.controls.bindings]. Click any key button to rebind, or press Esc to cancel."
            }
        };

        ui.add_space(8.0);
        Self::section_frame(
            ui,
            "Mouse & Behavior Options",
            Some(options_table_label),
            |ui| {
                let opts = &mut self.controls.profile_mut(active_profile).options;
                changed |= ui
                    .checkbox(
                        &mut opts.modern_mouse_controls,
                        RichText::new("Modern mouse controls").strong(),
                    )
                    .on_hover_text(
                        "modern_mouse_controls: left click/drag selects and band-selects units; \
                         right click moves/attacks, right drag sets facing. Overrides Right Click \
                         and Left click doesn't gesture.",
                    )
                    .changed();
                ui.label(
                    RichText::new(
                        "Left click/drag selects; right click moves/attacks, right drag sets facing.",
                    )
                    .small()
                    .color(palette.secondary_text),
                );
                ui.add_space(6.0);
                let modern_mouse = opts.modern_mouse_controls;
                egui::Grid::new(("controls_options_dropdowns", active_profile))
                    .num_columns(4)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Right Click");
                        ui.add_enabled_ui(!modern_mouse, |ui| {
                            changed |= enum_combo_width(
                                ui,
                                "ctrl_right_click",
                                185.0,
                                &mut opts.right_click,
                                RightClickOption::ALL,
                                RightClickOption::label,
                            );
                        })
                        .response
                        .on_disabled_hover_text("Overridden by Modern mouse controls");
                        ui.label("Mouse Wheel");
                        changed |= enum_combo_width(
                            ui,
                            "ctrl_mouse_wheel",
                            185.0,
                            &mut opts.mouse_wheel,
                            MouseWheelOption::ALL,
                            MouseWheelOption::label,
                        );
                        ui.end_row();

                        ui.label("Caps Lock");
                        changed |= enum_combo_width(
                            ui,
                            "ctrl_caps_lock",
                            185.0,
                            &mut opts.caps_lock,
                            CapsLockOption::ALL,
                            CapsLockOption::label,
                        );
                        ui.label("Horiz. Mouse Movement");
                        changed |= enum_combo_width(
                            ui,
                            "ctrl_horiz_mouse",
                            185.0,
                            &mut opts.horiz_mouse_movement,
                            HorizMouseMovementOption::ALL,
                            HorizMouseMovementOption::label,
                        );
                        ui.end_row();
                    });

                ui.add_space(8.0);
                egui::Grid::new(("controls_options_checks", active_profile))
                    .num_columns(3)
                    .spacing([20.0, 4.0])
                    .min_col_width(220.0)
                    .show(ui, |ui| {
                        changed |= ui
                            .checkbox(&mut opts.enable_mouse_movement, "Edge scrolling")
                            .on_hover_text("enable_mouse_movement")
                            .changed();
                        changed |= ui
                            .add_enabled(
                                !modern_mouse,
                                egui::Checkbox::new(
                                    &mut opts.left_click_doesnt_gesture,
                                    "Left click doesn't gesture",
                                ),
                            )
                            .on_hover_text("left_click_doesnt_gesture")
                            .on_disabled_hover_text("Overridden by Modern mouse controls")
                            .changed();
                        changed |= ui
                            .checkbox(&mut opts.right_click_through_ui, "Right click through UI")
                            .on_hover_text("right_click_through_ui")
                            .changed();
                        ui.end_row();

                        changed |= ui
                            .checkbox(
                                &mut opts.top_corners_rotate_camera,
                                "Top corners rotate camera",
                            )
                            .on_hover_text("top_corners_rotate_camera")
                            .changed();
                        changed |= ui
                            .checkbox(&mut opts.tfl_mouse_actions, "TFL mouse actions")
                            .on_hover_text("tfl_mouse_actions")
                            .changed();
                        changed |= ui
                            .checkbox(&mut opts.tilde_ignores_inventory, "Tilde ignores inventory")
                            .on_hover_text("tilde_ignores_inventory")
                            .changed();
                        ui.end_row();

                        changed |= ui
                            .checkbox(
                                &mut opts.bottom_corners_orbit_camera,
                                "Bottom corners orbit camera",
                            )
                            .on_hover_text("bottom_corners_orbit_camera")
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut opts.use_control_bar_inventory,
                                "Use control bar inventory",
                            )
                            .on_hover_text("use_control_bar_inventory")
                            .changed();
                        changed |= ui
                            .checkbox(&mut opts.system_keyboard_layout, "System keyboard layout")
                            .on_hover_text("system_keyboard_layout")
                            .changed();
                        ui.end_row();

                        changed |= ui
                            .checkbox(&mut opts.reverse_axis, "Reverse horizontal axis")
                            .on_hover_text("reverse_axis")
                            .changed();
                        changed |= ui
                            .checkbox(&mut opts.alternate_preset_recall, "Alternate preset recall")
                            .on_hover_text("alternate_preset_recall")
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut opts.alternate_unit_selection,
                                "Alternate unit selection",
                            )
                            .on_hover_text("alternate_unit_selection")
                            .changed();
                        ui.end_row();

                        changed |= ui
                            .checkbox(&mut opts.confine_cursor, "Keep the mouse in the game")
                            .on_hover_text(
                                "confine_cursor: in fullscreen, the mouse stays on the game's \
                                 screen, so edge scrolling works next to another monitor",
                            )
                            .changed();
                        ui.end_row();
                    });
            },
        );

        if Self::matches_builtin_shortcuts_query(&self.controls_search) {
            ui.add_space(8.0);
            Self::section_frame(
                ui,
                "In-Game Console & Built-In Shortcuts",
                Some("Live settings overlay and built-in hotkeys available during gameplay."),
                |ui| {
                    egui::Grid::new("controls_builtin_shortcuts_grid")
                        .num_columns(2)
                        .spacing([16.0, 5.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for (shortcut, description) in [
                                (
                                    "Shift + ~ (Backquote)",
                                    "Toggle floating In-Game Settings Console (F8 also toggles when Show Key Bindings is unbound from F8)",
                                ),
                                ("Ctrl + + / Ctrl + -", "Step in-game UI zoom live"),
                                (
                                    "[ / ] (rebindable below)",
                                    "Step Night Brightness (-50% to +100%)",
                                ),
                            ] {
                                ui.label(
                                    RichText::new(shortcut)
                                        .monospace()
                                        .strong()
                                        .color(palette.heading_text),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(description).color(palette.body_text),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                        });
                },
            );
        }

        ui.add_space(8.0);
        let duplicates = self.controls.profile(active_profile).duplicate_bindings();
        let mut start_capture: Option<ControlAction> = None;
        let mut cancel_capture = false;
        let mut unbind_action: Option<ControlAction> = None;
        let mut reset_action: Option<ControlAction> = None;

        Self::section_frame(ui, "Key Bindings", Some(bindings_table_label), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Filter:").color(palette.secondary_text));
                let filter_width = (ui.available_width() - 75.0).max(160.0);
                let search_resp = ui.add_sized(
                    Vec2::new(filter_width, 26.0),
                    egui::TextEdit::singleline(&mut self.controls_search)
                        .hint_text("Search actions or keys (e.g. zoom, preset, F7, Ctrl+Q)..."),
                );
                if search_resp.gained_focus() {
                    cancel_capture = true;
                }
                if ui
                    .add_enabled(!self.controls_search.is_empty(), egui::Button::new("Clear"))
                    .clicked()
                {
                    self.controls_search.clear();
                }
            });

            if !duplicates.is_empty() {
                ui.add_space(8.0);
                egui::Frame::group(ui.style())
                    .fill(palette.warn_banner_bg)
                    .stroke(Stroke::new(1.0, palette.warn_banner_border))
                    .inner_margin(Margin::same(8))
                    .corner_radius(CornerRadius::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let summary = duplicates
                            .iter()
                            .map(|(binding, actions)| {
                                let names = actions
                                    .iter()
                                    .map(|a| a.label())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                format!("{binding} ({names})")
                            })
                            .collect::<Vec<_>>()
                            .join("  |  ");
                        ui.label(
                            RichText::new(format!("Duplicate bindings: {summary}"))
                                .small()
                                .color(palette.warn_banner_text),
                        );
                    });
            }

            let query = self.controls_search.trim().to_ascii_lowercase();
            let cfg = self.controls.profile(active_profile);
            let mut matched_any = false;

            for group in ActionGroup::ALL {
                let actions: Vec<ControlAction> = ControlAction::ALL
                    .iter()
                    .copied()
                    .filter(|&a| a.group() == group)
                    .filter(|&a| {
                        if query.is_empty() {
                            return true;
                        }
                        let binding_text =
                            format_binding_list(cfg.bindings(a)).to_ascii_lowercase();
                        a.label().to_ascii_lowercase().contains(&query)
                            || a.config_name().contains(&query)
                            || group.label().to_ascii_lowercase().contains(&query)
                            || binding_text.contains(&query)
                    })
                    .collect();

                if actions.is_empty() {
                    continue;
                }
                matched_any = true;
                ui.add_space(10.0);
                ui.label(
                    RichText::new(group.label())
                        .size(13.5)
                        .strong()
                        .color(palette.accent_text),
                );
                ui.separator();

                egui::Grid::new(("controls_group_grid", active_profile, group as u8))
                    .num_columns(4)
                    .spacing([12.0, 5.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for action in actions {
                            let bindings = cfg.bindings(action);
                            let is_capturing = self
                                .key_capture
                                .is_some_and(|c| c.profile == active_profile && c.action == action);
                            let conflicts = cfg.conflicts_for(action);
                            let is_default = cfg.is_action_default(action);

                            ui.add_sized(
                                Vec2::new(230.0, 24.0),
                                egui::Label::new(
                                    RichText::new(action.label()).color(palette.body_text),
                                )
                                .halign(egui::Align::LEFT),
                            )
                            .on_hover_text(action.config_name());

                            let btn_text = if is_capturing {
                                RichText::new("Press a key... (Esc cancel)")
                                    .strong()
                                    .color(palette.capture_text)
                            } else if bindings.is_empty() {
                                RichText::new("(Unbound)")
                                    .italics()
                                    .color(palette.muted_text)
                            } else {
                                RichText::new(format_binding_list(bindings))
                                    .monospace()
                                    .color(palette.body_text)
                            };

                            let mut btn =
                                egui::Button::new(btn_text).min_size(Vec2::new(210.0, 25.0));
                            if is_capturing {
                                btn = btn
                                    .fill(palette.capture_bg)
                                    .stroke(Stroke::new(1.5, palette.capture_border));
                            } else if !conflicts.is_empty() {
                                btn = btn.stroke(Stroke::new(1.0, palette.warn_banner_border));
                            }

                            if ui.add(btn).clicked() {
                                if is_capturing {
                                    cancel_capture = true;
                                } else {
                                    start_capture = Some(action);
                                }
                            }

                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!bindings.is_empty(), egui::Button::new("Unbind"))
                                    .clicked()
                                {
                                    unbind_action = Some(action);
                                }
                                if ui
                                    .add_enabled(!is_default, egui::Button::new("Reset"))
                                    .clicked()
                                {
                                    reset_action = Some(action);
                                }
                            });

                            if !conflicts.is_empty() {
                                let detail = conflicts
                                    .iter()
                                    .map(|(k, others)| {
                                        let list = others
                                            .iter()
                                            .map(|a| a.label())
                                            .collect::<Vec<_>>()
                                            .join(", ");
                                        format!("{k} is also bound to: {list}")
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                egui::Frame::new()
                                    .fill(palette.warn_banner_bg)
                                    .stroke(Stroke::new(1.0, palette.warn_banner_border))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .corner_radius(CornerRadius::same(8))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("Duplicate")
                                                .small()
                                                .strong()
                                                .color(palette.warn_banner_text),
                                        )
                                        .on_hover_text(detail);
                                    });
                            } else {
                                ui.label("");
                            }

                            ui.end_row();
                        }
                    });
            }

            if !matched_any {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("No bindings match your search filter.")
                        .italics()
                        .color(palette.muted_text),
                );
            }
        });

        if cancel_capture {
            self.key_capture = None;
        }
        if let Some(action) = start_capture {
            self.key_capture = Some(KeyCaptureState {
                profile: active_profile,
                action,
                pending_modifier: None,
            });
            ui.ctx().memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        if let Some(action) = unbind_action {
            self.key_capture = None;
            self.controls.profile_mut(active_profile).unbind(action);
            changed = true;
        }
        if let Some(action) = reset_action {
            self.key_capture = None;
            self.controls
                .profile_mut(active_profile)
                .reset_action(action);
            changed = true;
        }

        if changed {
            self.on_controls_edited(active_profile);
        }
    }
}
