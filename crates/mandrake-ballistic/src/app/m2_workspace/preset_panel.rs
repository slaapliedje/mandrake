use egui::RichText;
use mandrake_render::{AO_RADIUS_MAX, AO_RADIUS_MIN, AO_STRENGTH_MAX, AO_STRENGTH_MIN, AoQuality};
use mandrake_view::water::WaterColorMode;

use crate::app::{BallisticApp, badge};
use crate::m2_studio::preset::{
    M2PresetFogMode, M2PresetState, NIGHT_BRIGHTNESS_MAX, NIGHT_BRIGHTNESS_MIN, PresetSeverity,
};
use crate::theme::BallisticPalette;

impl BallisticApp {
    pub(crate) fn render_m2_preset_studio_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        let mut preset_changed = false;
        let mut client_preview_changed = false;

        ui.horizontal(|ui| {
            ui.heading("Preset Studio");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let report = self.m2_studio.preset_report.as_ref();
                let (errs, warns) = report.map_or((0, 0), |r| (r.error_count(), r.warning_count()));
                let (text, bg) = if errs > 0 {
                    (format!("Invalid ({errs}E)"), palette.badge_invalid_bg)
                } else if warns > 0 {
                    (format!("Valid ({warns}W)"), palette.badge_unconfigured_bg)
                } else {
                    ("Valid (Strict)".to_owned(), palette.badge_valid_bg)
                };
                badge(ui, &text, bg, palette.badge_text);
            });
        });

        ui.horizontal_wrapped(|ui| {
            let map_id = self
                .m2_studio
                .selected_map
                .unwrap_or(self.m2_studio.preset.mesh_id);
            let plugin = self.m2_studio.preset.plugin.clone();
            if ui.small_button("Golden Hour").clicked() {
                let author = self.m2_studio.preset.author.clone();
                let checksums = self.m2_studio.preset.checksums.clone();
                let mut next = M2PresetState::golden_hour_preset(map_id, &plugin);
                next.author = author;
                next.checksums = checksums;
                self.m2_studio.preset = next;
                preset_changed = true;
            }
            if ui.small_button("Night Ambience").clicked() {
                let author = self.m2_studio.preset.author.clone();
                let checksums = self.m2_studio.preset.checksums.clone();
                let mut next = M2PresetState::night_preset(map_id, &plugin);
                next.author = author;
                next.checksums = checksums;
                self.m2_studio.preset = next;
                preset_changed = true;
            }
            if ui.small_button("Reset").clicked() {
                self.m2_studio.preset = M2PresetState::new_for_map(map_id, &plugin);
                preset_changed = true;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("m2_preset_studio_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let p = &mut self.m2_studio.preset;

                egui::CollapsingHeader::new(RichText::new("Metadata & Scope").strong())
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new("m2_preset_meta_grid")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("Author");
                                preset_changed |= ui.text_edit_singleline(&mut p.author).changed();
                                ui.end_row();

                                ui.label("Plugin");
                                preset_changed |= ui.text_edit_singleline(&mut p.plugin).changed();
                                ui.end_row();

                                ui.label("Version");
                                preset_changed |= ui.text_edit_singleline(&mut p.version).changed();
                                ui.end_row();

                                ui.label("Notes");
                                preset_changed |= ui.text_edit_singleline(&mut p.notes).changed();
                                ui.end_row();
                            });
                    });

                egui::CollapsingHeader::new(RichText::new("Directional Sun & Shadows").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        preset_changed |= ui
                            .checkbox(&mut p.sun_enabled, "Enable Directional Sun")
                            .changed();
                        ui.add_enabled_ui(p.sun_enabled, |ui| {
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.sun_elevation, 3.0..=89.0)
                                        .text("Elevation"),
                                )
                                .changed();
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.sun_azimuth, -180.0..=180.0)
                                        .text("Azimuth"),
                                )
                                .changed();
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.sun_intensity, 0.0..=3.0)
                                        .text("Intensity"),
                                )
                                .changed();
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.sun_shadow_strength, 0.0..=1.0)
                                        .text("Shadows"),
                                )
                                .changed();
                            ui.horizontal(|ui| {
                                ui.label("Sun Color");
                                preset_changed |=
                                    ui.color_edit_button_rgb(&mut p.sun_color).changed();
                            });
                        });
                    });

                egui::CollapsingHeader::new(RichText::new("Lighting & Night Ambience").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        if ui
                            .checkbox(&mut p.lighting_enabled, "Enable Custom Ambient")
                            .changed()
                        {
                            p.preserve_zero_darkness = false;
                            preset_changed = true;
                        }
                        preset_changed |= ui
                            .checkbox(&mut p.dynamic_point_lights, "Dynamic Point Lights")
                            .changed();
                        ui.add_enabled_ui(p.lighting_enabled, |ui| {
                            preset_changed |= ui
                                .add(egui::Slider::new(&mut p.darkness, 0.0..=1.0).text("Darkness"))
                                .changed();
                            ui.horizontal(|ui| {
                                ui.label("Ambient");
                                preset_changed |=
                                    ui.color_edit_button_rgb(&mut p.ambient_color).changed();
                            });
                        });
                        if ui
                            .add(
                                egui::Slider::new(&mut p.light_intensity, 0.0..=10.0)
                                    .text("Light Intensity"),
                            )
                            .changed()
                        {
                            p.has_light_intensity_override = true;
                            preset_changed = true;
                        }
                    });

                egui::CollapsingHeader::new(RichText::new("Height Fog").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Mode");
                            egui::ComboBox::from_id_salt("m2_fog_mode")
                                .selected_text(p.fog_mode.label())
                                .show_ui(ui, |ui| {
                                    for mode in M2PresetFogMode::ALL {
                                        if ui
                                            .selectable_value(&mut p.fog_mode, mode, mode.label())
                                            .changed()
                                        {
                                            p.has_fog_override =
                                                mode == M2PresetFogMode::HeightFog;
                                            preset_changed = true;
                                        }
                                    }
                                });
                        });
                        if p.fog_mode == M2PresetFogMode::HeightFog {
                            preset_changed |= ui
                                .checkbox(&mut p.has_fog_override, "Emit [fog.map] Override")
                                .changed();
                        }
                        ui.add_enabled_ui(p.fog_mode == M2PresetFogMode::HeightFog, |ui| {
                            let mut fog_param_changed = false;
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_opacity, 0.0..=0.999)
                                        .text("Opacity"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_falloff, 0.02..=2.0)
                                        .text("Falloff"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_base, -8.0..=16.0)
                                        .text("Base Height"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_patchiness, 0.0..=1.0)
                                        .text("Patchiness"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_patch_size, 0.5..=24.0)
                                        .text("Patch Size"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(egui::Slider::new(&mut p.fog_speed, -2.0..=2.0).text("Speed"))
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_coverage, 0.0..=1.0)
                                        .text("Coverage"),
                                )
                                .changed();
                            fog_param_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.fog_softness, 0.02..=1.0)
                                        .text("Softness"),
                                )
                                .changed();
                            ui.horizontal(|ui| {
                                fog_param_changed |= ui
                                    .checkbox(&mut p.fog_use_custom_color, "Custom Color")
                                    .changed();
                                if p.fog_use_custom_color {
                                    fog_param_changed |=
                                        ui.color_edit_button_rgb(&mut p.fog_color).changed();
                                }
                            });
                            if fog_param_changed {
                                p.has_fog_override = true;
                                preset_changed = true;
                            }
                        });
                    });

                egui::CollapsingHeader::new(RichText::new("Enhanced Water").strong())
                    .default_open(false)
                    .show(ui, |ui| {
                        preset_changed |= ui
                            .checkbox(&mut p.water_enabled, "Enable Enhanced Water")
                            .changed();
                        ui.add_enabled_ui(p.water_enabled, |ui| {
                            preset_changed |= ui
                                .checkbox(&mut p.water.physical, "Physical Optics")
                                .changed();
                            ui.horizontal(|ui| {
                                ui.label("Color Mode");
                                for (mode, label) in [
                                    (WaterColorMode::Map, "Map"),
                                    (WaterColorMode::Color, "Color"),
                                ] {
                                    if ui
                                        .selectable_label(p.water.color_mode == mode, label)
                                        .clicked()
                                    {
                                        p.water.color_mode = mode;
                                        preset_changed = true;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Water Tint");
                                preset_changed |=
                                    ui.color_edit_button_rgb(&mut p.water.water_color).changed();
                            });
                            if p.water.physical {
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.turbidity, 0.0..=2.0)
                                            .text("Turbidity"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(
                                            &mut p.water.subsurface_scattering,
                                            0.0..=1.5,
                                        )
                                        .text("Subsurface"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .checkbox(&mut p.water.caustics, "Shallow Caustics")
                                    .changed();
                                if p.water.caustics {
                                    preset_changed |= ui
                                        .add(
                                            egui::Slider::new(
                                                &mut p.water.caustics_strength,
                                                0.0..=1.5,
                                            )
                                            .text("Caustics"),
                                        )
                                        .changed();
                                }
                            } else {
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.shallow_tint, 0.0..=1.0)
                                            .text("Shallow Tint"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.deep_max, 0.0..=1.0)
                                            .text("Deep Max"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.surface_opacity, 0.0..=1.0)
                                            .text("Surface Opacity"),
                                    )
                                    .changed();
                            }
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.water.specular, 0.0..=3.0)
                                        .text("Specular"),
                                )
                                .changed();
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.water.reflection_strength, 0.0..=1.5)
                                        .text("Reflections"),
                                )
                                .changed();
                            if p.water.physical {
                                preset_changed |= ui
                                    .checkbox(&mut p.water.ssr, "Terrain Reflections (SSR)")
                                    .changed();
                                if p.water.ssr {
                                    preset_changed |= ui
                                        .add(
                                            egui::Slider::new(&mut p.water.ssr_strength, 0.0..=2.0)
                                                .text("SSR Strength"),
                                        )
                                        .changed();
                                }
                            }
                            preset_changed |= ui
                                .add(
                                    egui::Slider::new(&mut p.water.shore_swash, 0.0..=1.5)
                                        .text("Shore Swash"),
                                )
                                .changed();
                            preset_changed |= ui
                                .checkbox(&mut p.water.foam, "Surf & Wake Foam")
                                .changed();
                            if p.water.foam {
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.foam_strength, 0.0..=2.0)
                                            .text("Foam Strength"),
                                    )
                                    .changed();
                            }
                            preset_changed |= ui
                                .checkbox(&mut p.water.flow, "Channel Flow Advection")
                                .changed();
                            if p.water.flow {
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.flow_speed, 0.0..=1.5)
                                            .text("Flow Speed"),
                                    )
                                    .changed();
                            }
                            preset_changed |= ui
                                .checkbox(&mut p.water.wind_ripples, "Wind Waves (FFT)")
                                .changed();
                            if p.water.wind_ripples {
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.choppiness, 0.0..=2.0)
                                            .text("Choppiness"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.swell_height, 0.0..=0.8)
                                            .text("Swell Height (m)"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(
                                            &mut p.water.swell_wavelength,
                                            3.0..=30.0,
                                        )
                                        .text("Swell Wavelength (m)"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.swell_steepness, 0.0..=1.0)
                                            .text("Swell Steepness"),
                                    )
                                    .changed();
                                preset_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut p.water.shore_waves, 0.0..=1.0)
                                            .text("Shore-Concentric Waves"),
                                    )
                                    .changed();
                            }
                            preset_changed |= ui
                                .checkbox(&mut p.water.ripples, "Surface Ripples")
                                .changed();
                            preset_changed |= ui
                                .checkbox(&mut p.water.wet_sand, "Wet Shoreline Sand")
                                .changed();
                        });
                    });

                egui::CollapsingHeader::new(
                    RichText::new("Client Preview Settings (mandrake.toml)").strong(),
                )
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "Viewport & Test-in-Mandrake display settings (mandrake.toml [display], not exported to *.preset.toml).",
                        )
                        .small()
                        .color(palette.muted_text),
                    );
                    ui.add_space(2.0);
                    ui.add_enabled_ui(p.lighting_enabled, |ui| {
                        let mut nb = i32::from(p.night_brightness);
                        if ui
                            .add(
                                egui::Slider::new(
                                    &mut nb,
                                    i32::from(NIGHT_BRIGHTNESS_MIN)
                                        ..=i32::from(NIGHT_BRIGHTNESS_MAX),
                                )
                                .text("Night %"),
                            )
                            .changed()
                        {
                            p.night_brightness = nb as i16;
                            client_preview_changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("GTAO Quality");
                        for q in [AoQuality::Off, AoQuality::Low, AoQuality::High] {
                            if ui.selectable_label(p.ao_quality == q, q.as_str()).clicked() {
                                p.ao_quality = q;
                                client_preview_changed = true;
                            }
                        }
                    });
                    ui.add_enabled_ui(p.ao_quality.is_enabled(), |ui| {
                        client_preview_changed |= ui
                            .add(
                                egui::Slider::new(&mut p.ao_radius, AO_RADIUS_MIN..=AO_RADIUS_MAX)
                                    .text("AO Radius"),
                            )
                            .changed();
                        client_preview_changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut p.ao_strength,
                                    AO_STRENGTH_MIN..=AO_STRENGTH_MAX,
                                )
                                .text("AO Strength"),
                            )
                            .changed();
                    });
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copy TOML").clicked() {
                        let toml = self.m2_studio.preset.to_preset_toml();
                        ctx.copy_text(toml);
                        self.status_message = "Copied *.preset.toml to clipboard".to_owned();
                    }
                    if ui.button("Export *.preset.toml...").clicked() {
                        self.trigger_save_m2_preset(&ctx);
                    }
                });

                if let Some(report) = &self.m2_studio.preset_report
                    && !report.diagnostics.is_empty()
                {
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "Strict Diagnostics ({}E / {}W)",
                            report.error_count(),
                            report.warning_count()
                        ))
                        .color(if report.error_count() > 0 {
                            palette.status_error_text
                        } else {
                            palette.status_warn_text
                        }),
                    )
                    .default_open(
                        self.m2_studio.preset_diagnostics_open || report.error_count() > 0,
                    )
                    .show(ui, |ui| {
                        for d in &report.diagnostics {
                            let c = match d.severity {
                                PresetSeverity::Error => palette.status_error_text,
                                PresetSeverity::Warning => palette.status_warn_text,
                            };
                            let line = d.line.map_or(String::new(), |l| format!("L{l}: "));
                            ui.label(
                                RichText::new(format!("{line}{}", d.message))
                                    .small()
                                    .color(c),
                            );
                        }
                    });
                }
            });

        if preset_changed {
            self.m2_studio.preset.dirty = true;
            self.m2_studio.preset_report = Some(self.m2_studio.preset.validate());
            self.viewport.sync_m2_preset(&self.m2_studio.preset);
        } else if client_preview_changed {
            self.viewport.sync_m2_preset(&self.m2_studio.preset);
        }
    }
}
