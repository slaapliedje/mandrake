use std::path::PathBuf;

use mandrake_tag::tfl::Game;
use winit::event::KeyEvent;

use crate::app::ClientApp;
use crate::app::fps_cap::FpsCap;
use crate::args::ReverbMode;
pub(crate) use crate::dev_console::host_common::{
    CommonConsoleContext, apply_hrtf_cvar, compute_snapped_ui_zoom, fps_cap_to_cvar,
    gameplay_console_key_action, parse_reverb_cvar, parse_sampling_cvar, parse_sprite_filter_cvar,
    parse_water_mode_cvar, plugin_peer_uploads_file_command, plugin_registry_file_command,
    sampling_to_cvar, sprite_filter_to_cvar, sync_ao_cvars, sync_audio_cvars, sync_camera_cvars,
    sync_stream_cvars, sync_sun_cvars_initial, sync_sun_cvars_live, sync_water_swell_cvars,
    water_mode_to_cvar,
};
use crate::dev_console::{
    ConsoleStats, ConsoleStreamStats, CvarValue, DevConsoleAction, DevConsoleHost, PluginInfo,
    PresetDumpData, SyncHealth,
};
use crate::lighting::{
    DEFAULT_SUN_AZIMUTH, DEFAULT_SUN_COLOR, DEFAULT_SUN_ELEVATION, DirectionalSun,
};
use crate::ui_scale::UiScaleMode;

impl ClientApp {
    pub(crate) fn sync_dev_console_initial(&mut self, initial_fps_cap: FpsCap) {
        let r = &mut self.dev_console.registry;
        r.sync_initial(
            "display.night_brightness",
            CvarValue::Int(i32::from(self.lighting.night_brightness)),
        );
        r.sync_initial(
            "display.ui_zoom",
            CvarValue::Int(i32::from(self.ui.zoom.unwrap_or(100))),
        );
        r.sync_initial("display.fps_cap", fps_cap_to_cvar(initial_fps_cap));
        r.sync_initial(
            "display.frame_budget",
            CvarValue::Bool(self.frame_budget.is_some()),
        );
        r.sync_initial(
            "render.sampling",
            CvarValue::enum_val(
                sampling_to_cvar(self.sampling),
                crate::dev_console::cvar::SAMPLING_CHOICES,
            ),
        );
        r.sync_initial(
            "render.sprites",
            CvarValue::enum_val(
                sprite_filter_to_cvar(self.sprite_filter),
                crate::dev_console::cvar::SPRITE_FILTER_CHOICES,
            ),
        );
        r.sync_initial(
            "render.lighting",
            CvarValue::Bool(self.lighting.enabled || self.lighting.point_shadows),
        );
        r.sync_initial("render.fog", CvarValue::Bool(self.fog.is_enabled()));
        r.sync_initial(
            "render.water",
            CvarValue::enum_val(
                water_mode_to_cvar(self.console_view_water, &self.console_view_water_maps),
                crate::dev_console::cvar::WATER_CHOICES,
            ),
        );
        r.sync_initial(
            "render.fire",
            CvarValue::enum_val(
                if self.fire_enhanced {
                    "enhanced"
                } else {
                    "off"
                },
                crate::dev_console::cvar::FIRE_CHOICES,
            ),
        );
        sync_ao_cvars(r, self.ao_config);
        r.sync_initial(
            "render.resolution_scale",
            CvarValue::Float(self.resolution_scale),
        );
        sync_sun_cvars_initial(r, self.lighting.sun);
        r.sync_initial("fog.density", CvarValue::Float(self.fog.density()));
        r.sync_initial("fog.height", CvarValue::Float(self.fog.height_base()));
        sync_water_swell_cvars(r, self.water.as_ref());

        let sound_3d = self.map_sound.as_ref().is_none_or(|ms| ms.sound_3d());
        let reverb = self
            .map_sound
            .as_ref()
            .map_or(ReverbMode::Auto, |ms| ms.reverb_mode());
        sync_audio_cvars(r, self.audio.as_ref(), sound_3d, false, reverb);
        sync_camera_cvars(r, &self.controls.options);
        sync_stream_cvars(r, self.async_streaming, self.stream_budget_mb);
    }

    pub(crate) fn handle_dev_console_key(&mut self, event: &KeyEvent) -> bool {
        let text_active = self.chat_typing();
        let action = gameplay_console_key_action(
            &mut self.dev_console,
            event,
            self.winit_modifiers,
            self.held_keys.modifiers(),
            &self.controls,
            text_active,
        );
        match action {
            DevConsoleAction::Ignored => false,
            DevConsoleAction::Opened => {
                self.clear_held_input();
                self.pending_presses.clear();
                self.sync_freecam_cursor();
                true
            }
            DevConsoleAction::Closed => {
                self.sync_freecam_cursor();
                true
            }
            DevConsoleAction::Consumed => true,
            DevConsoleAction::Submit(line) => {
                self.execute_dev_console_line(&line);
                true
            }
        }
    }

    pub(crate) fn execute_dev_console_line(&mut self, line: &str) {
        let mut console = std::mem::take(&mut self.dev_console);
        console.execute(line, self);
        self.dev_console = console;
        sync_sun_cvars_live(&mut self.dev_console.registry, self.lighting.sun, false);
    }

    fn sync_water_sun_light(&mut self) {
        if self.water_explicit_light {
            return;
        }
        if let Some(settings) = self.water.as_mut() {
            settings.light_direction = None;
            crate::water_config::align_with_sun(settings, self.lighting.sun);
            if let Some(gpu) = self.gpu_state.as_mut()
                && let Some(water) = gpu.rig.water.as_mut()
            {
                water.set_light_direction(&gpu.rig.queue, settings.light_direction);
            }
        }
    }

    fn ensure_sun_mut(&mut self) -> &mut DirectionalSun {
        if self.lighting.sun.is_none() {
            let sun = self.saved_sun.unwrap_or(DirectionalSun {
                elevation: DEFAULT_SUN_ELEVATION,
                azimuth: DEFAULT_SUN_AZIMUTH,
                color: DEFAULT_SUN_COLOR,
                intensity: 0.6,
                shadow_strength: 0.5,
                softness: mandrake_render::DEFAULT_SUN_SOFTNESS,
            });
            self.lighting.sun = Some(sun);
        }
        self.lighting.sun.as_mut().expect("sun initialized")
    }
}

impl DevConsoleHost for ClientApp {
    fn apply_cvar(&mut self, name: &str, value: &CvarValue) -> Result<Option<String>, String> {
        {
            let mut common = CommonConsoleContext {
                fps_cap_override: &mut self.fps_cap_override,
                resolution_scale: &mut self.resolution_scale,
                ao_config: &mut self.ao_config,
                audio_link: self.audio.as_ref(),
                control_options: &mut self.controls.options,
            };
            if let Some(res) = common.try_apply(name, value) {
                let note = res?;
                if name == "camera.modern_mouse" {
                    self.selection_machine.modern_mouse_controls =
                        self.controls.options.modern_mouse_controls;
                } else if matches!(
                    name,
                    "render.ao" | "render.ao_radius" | "render.ao_strength"
                ) && let Some(gpu) = self.gpu_state.as_mut()
                {
                    gpu.rig.set_ao_config(self.ao_config);
                }
                return Ok(note);
            }
        }
        match name {
            "display.night_brightness" => {
                let pct = value
                    .as_int()
                    .ok_or_else(|| "expected integer".to_owned())? as i16;
                let clamped = mandrake_conf::clamp_night_brightness(pct);
                self.lighting.set_night_brightness(clamped);
                self.night_brightness_override = Some(clamped);
                return Ok(None);
            }
            "display.ui_zoom" => {
                let (level, note) = compute_snapped_ui_zoom(value, (self.width, self.height))?;
                self.ui_mode = UiScaleMode::from_zoom(level);
                self.set_screen_size(self.width, self.height);
                return Ok(note);
            }
            "display.frame_budget" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                if let Some(hud) = self.hud.as_mut() {
                    hud.fps.set_shown(on);
                }
                return Ok(None);
            }
            "render.sampling" => {
                let s = value.as_str().ok_or_else(|| "expected string".to_owned())?;
                self.sampling = parse_sampling_cvar(s)?;
                return Ok(None);
            }
            "render.sprites" => {
                let s = value.as_str().ok_or_else(|| "expected string".to_owned())?;
                self.sprite_filter = Some(parse_sprite_filter_cvar(s)?);
                return Ok(None);
            }
            "render.lighting" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.lighting.point_shadows = on;
                if on {
                    self.lighting.enabled = self.lighting_base_enabled;
                    self.lighting
                        .set_night_brightness(self.lighting.night_brightness);
                } else {
                    if self.lighting.enabled {
                        self.lighting_base_enabled = true;
                    }
                    self.lighting.enabled = false;
                    self.lighting.ambient_tint = [1.0, 1.0, 1.0];
                }
                return Ok(None);
            }
            "render.sun_shadows" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                if on {
                    let sun = self.ensure_sun_mut();
                    if sun.intensity <= 0.0 && sun.shadow_strength <= 0.0 {
                        sun.intensity = 0.6;
                        sun.shadow_strength = 0.5;
                    }
                    self.sync_water_sun_light();
                } else if let Some(sun) = self.lighting.sun.take() {
                    self.saved_sun = Some(sun);
                    self.sync_water_sun_light();
                }
                return Ok(None);
            }
            "render.fog" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.fog.set_enabled(on);
                return Ok(None);
            }
            "render.water" => {
                let mode = value.as_str().ok_or_else(|| "expected string".to_owned())?;
                let (water, maps) = parse_water_mode_cvar(mode, &self.console_view_water_maps)?;
                self.console_view_water = water;
                self.console_view_water_maps = maps;
                let want_enabled = self.m3_map.is_none()
                    && crate::args::water_on_with_preset(
                        self.console_view_water,
                        &self.console_view_water_maps,
                        self.mesh_tag.mesh_id.as_str(),
                        self.water_preset_has_map,
                    );
                let want_low = self.console_view_water == Some(crate::args::Water::Low);
                if want_enabled
                    && let Some(gpu) = self.gpu_state.as_mut()
                    && let Some(w) = gpu.rig.water.as_ref()
                    && w.is_low_quality() != want_low
                {
                    gpu.rig.set_water_enabled(true);
                    return Ok(Some(
                        "water quality change takes effect on next map load".to_owned(),
                    ));
                }
                let live_ok = self
                    .gpu_state
                    .as_mut()
                    .is_some_and(|gpu| gpu.rig.set_water_enabled(want_enabled));
                if want_enabled && !live_ok {
                    return Ok(Some("takes effect on next map load".to_owned()));
                }
                return Ok(None);
            }
            "render.fire" => {
                let mode = value.as_str().ok_or_else(|| "expected string".to_owned())?;
                let enabled = match mode {
                    "enhanced" => true,
                    "off" => false,
                    _ => return Err(format!("invalid fire mode '{mode}'")),
                };
                self.fire_enhanced = enabled;
                if let Some(gpu) = self.gpu_state.as_mut() {
                    gpu.rig.set_fire_enhanced(enabled);
                }
                return Ok(None);
            }
            "lighting.sun_azimuth" => {
                let az = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.ensure_sun_mut().azimuth = az;
                self.sync_water_sun_light();
                return Ok(None);
            }
            "lighting.sun_elevation" => {
                let el = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.ensure_sun_mut().elevation = el;
                self.sync_water_sun_light();
                return Ok(None);
            }
            "lighting.sun_intensity" => {
                let intensity = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.ensure_sun_mut().intensity = intensity;
                self.sync_water_sun_light();
                return Ok(None);
            }
            "lighting.sun_shadow_strength" => {
                let strength = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.ensure_sun_mut().shadow_strength = strength;
                self.sync_water_sun_light();
                return Ok(None);
            }
            "lighting.sun_softness" => {
                let softness = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.ensure_sun_mut().softness = softness;
                self.sync_water_sun_light();
                return Ok(None);
            }
            "fog.density" => {
                let density = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.fog.set_density(density);
                return Ok(None);
            }
            "fog.height" => {
                let height = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                self.fog.set_height_base(height);
                return Ok(None);
            }
            "water.swell_height"
            | "water.swell_wavelength"
            | "water.swell_steepness"
            | "water.shore_waves" => {
                let v = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(settings) = self.water.as_mut() {
                    match name {
                        "water.swell_height" => settings.swell_height = v.max(0.0),
                        "water.swell_wavelength" => settings.swell_wavelength = v.max(2.0),
                        "water.swell_steepness" => settings.swell_steepness = v.clamp(0.0, 1.0),
                        "water.shore_waves" => settings.shore_waves = v.clamp(0.0, 1.0),
                        _ => {}
                    }
                    if let Some(gpu) = self.gpu_state.as_mut()
                        && let Some(water) = gpu.rig.water.as_mut()
                    {
                        let _ =
                            water.update_settings(&gpu.rig.queue, &self.mesh_tag, 1.0, settings);
                    }
                    return Ok(None);
                }
                return Ok(Some(
                    "takes effect when enhanced water is active".to_owned(),
                ));
            }
            "audio.sound_3d" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                if let (Some(ms), Some(audio)) = (self.map_sound.as_mut(), self.audio.as_ref()) {
                    let reverb = ms.reverb_mode();
                    ms.set_sound_config(on, reverb, &audio.audio);
                    return Ok(None);
                }
                return Ok(Some("takes effect on next map load".to_owned()));
            }
            "audio.hrtf" => {
                let sound_3d = self.map_sound.as_ref().is_none_or(|ms| ms.sound_3d());
                return apply_hrtf_cvar(value, self.audio.as_ref(), sound_3d, None);
            }
            "audio.reverb" => {
                let mode =
                    parse_reverb_cvar(value.as_str().ok_or_else(|| "expected string".to_owned())?)?;
                if let (Some(ms), Some(audio)) = (self.map_sound.as_mut(), self.audio.as_ref()) {
                    let sound_3d = ms.sound_3d();
                    ms.set_sound_config(sound_3d, mode, &audio.audio);
                    return Ok(None);
                }
                return Ok(Some("takes effect on next map load".to_owned()));
            }
            "stream.enabled" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.async_streaming = on;
                if let Some(gpu) = self.gpu_state.as_mut() {
                    gpu.rig.streamer.set_enabled(on);
                    if !on {
                        let local_time = crate::media::local_time(self.sim.current_tick);
                        if let Some(detail) = gpu.rig.drain_streaming_sync(
                            &self.mesh_tag,
                            &self.connectors,
                            local_time,
                            self.render_camera.eye_position(),
                        ) {
                            self.landscape_detail = Some(detail);
                        }
                    }
                }
                return Ok(None);
            }
            "stream.budget_mb" => {
                let mb = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?
                    .clamp(
                        crate::args::MIN_STREAM_BUDGET_MB,
                        crate::args::MAX_STREAM_BUDGET_MB,
                    );
                self.stream_budget_mb = mb;
                if let Some(gpu) = self.gpu_state.as_mut() {
                    gpu.rig.streamer.set_budget_mb(mb);
                }
                return Ok(None);
            }
            _ => {}
        }
        Ok(None)
    }

    fn stats(&self) -> ConsoleStats {
        let resolution = self
            .gpu_state
            .as_ref()
            .map_or((self.width, self.height), |g| {
                (g.surface_config.width, g.surface_config.height)
            });
        let scene_resolution = self
            .gpu_state
            .as_ref()
            .map_or(resolution, |g| g.rig.scene_size(resolution));
        let fps = self
            .hud
            .as_ref()
            .map(|h| h.fps.rate())
            .filter(|&r| r > 0.0)
            .unwrap_or_else(|| self.frame_timing.fps());
        let frame_ms = self.frame_timing.frame_ms();
        let speed_ratio = f32::from(self.game_speed.speed()) / 256.0;
        let game_speed = if self.sim_paused {
            format!("{speed_ratio:.2}x (paused)")
        } else {
            format!("{speed_ratio:.2}x")
        };
        ConsoleStats {
            game: "Myth II",
            map_id: self.mesh_tag.mesh_id.as_str().to_owned(),
            map_name: self.mesh_name.clone(),
            tick: self.sim.current_tick,
            game_speed,
            fps,
            frame_ms,
            resolution,
            scene_resolution,
            frame_budget_enabled: self.frame_budget.is_some(),
            frame_budget_detail: None,
        }
    }

    fn plugins(&self) -> Vec<PluginInfo> {
        self.active_plugins
            .iter()
            .map(|p| PluginInfo {
                name: p.name.clone(),
                checksum: p.checksum.unwrap_or(0),
            })
            .collect()
    }

    fn sync_status(&self) -> SyncHealth {
        if let Some(oos) = self.sim.out_of_sync.first() {
            SyncHealth::OutOfSync { tick: oos.tick }
        } else {
            SyncHealth::Ok {
                tick: self.sim.current_tick,
            }
        }
    }

    fn preset_dump_data(&self) -> PresetDumpData {
        PresetDumpData {
            game: Game::Myth2,
            mesh_id: self.mesh_tag.mesh_id.as_str().to_owned(),
            lighting: Some(self.lighting),
            fog: self.fog.current_settings(),
            fog_enabled: self.fog.is_enabled(),
            water_enhanced: self.water.is_some()
                && self.gpu_state.as_ref().is_none_or(|g| g.rig.water_enabled),
            water: self.water,
        }
    }

    fn save_path(&self) -> Option<PathBuf> {
        self.settings_path.clone().or_else(crate::conf::in_use)
    }

    fn stream_stats(&self) -> ConsoleStreamStats {
        match self.gpu_state.as_ref() {
            Some(gpu) => ConsoleStreamStats {
                enabled: gpu.rig.streamer.is_enabled(),
                budget_mb: gpu.rig.streamer.budget_mb(),
                stats: gpu.rig.streamer.stats(),
            },
            None => ConsoleStreamStats {
                enabled: self.async_streaming,
                budget_mb: self.stream_budget_mb,
                stats: mandrake_render::upload_budget::StreamingStats::default(),
            },
        }
    }

    fn reload_plugins(&mut self) -> Result<String, String> {
        Err(
            "plugins.reload is disabled while a map is active to preserve determinism; exit to the main menu first."
                .to_owned(),
        )
    }

    fn plugin_registry_command(&mut self, args: &[String]) -> Result<String, String> {
        plugin_registry_file_command(self.save_path().as_deref(), args)
    }

    fn plugin_peer_uploads_command(&mut self, args: &[String]) -> Result<String, String> {
        let (changed, cfg, msg) =
            plugin_peer_uploads_file_command(self.save_path().as_deref(), args)?;
        #[cfg(not(target_arch = "wasm32"))]
        if changed
            && let Some(net) = self.net.as_ref()
            && net.is_host()
        {
            if let Some(game_dir) = self.active_game_dir.as_deref() {
                crate::app::shell_net::sync_host_peer_plugins_for_allow_flag(
                    cfg.allow_peer_uploads,
                    game_dir,
                    &self.peer_hash_cache,
                    &net.endpoint,
                    None,
                );
            } else {
                net.endpoint.set_peer_plugin_config(
                    mandrake_net::plugin_transfer::PeerPluginServerConfig {
                        allow_peer_uploads: cfg.allow_peer_uploads,
                        ..mandrake_net::plugin_transfer::PeerPluginServerConfig::default()
                    },
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (changed, cfg);
        Ok(msg)
    }
}
