use std::path::PathBuf;

use mandrake_tag::tfl::Game;
use winit::event::KeyEvent;

use crate::dev_console::host_common::{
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

use super::game_scene::{GameView, LiveGame};
use super::shell::TflApp;

impl TflApp {
    pub(super) fn sync_dev_console_initial(&mut self) {
        let initial_fps_cap = crate::startup::fps_cap_wanted(&self.args).0;
        let ao_config = self
            .tfl_look()
            .map_or(self.view.ao_config, |l| l.view.ao_config);
        let r = &mut self.dev_console.registry;
        r.set_controls_options_table(&["tfl", "controls", "options"]);
        let night = self
            .game
            .as_ref()
            .and_then(GameView::current_night_brightness)
            .or(self.args.night_brightness)
            .unwrap_or(crate::lighting::NIGHT_BRIGHTNESS_DEFAULT);
        r.sync_initial("display.night_brightness", CvarValue::Int(i32::from(night)));
        let zoom = self.ui.and_then(|u| u.zoom).unwrap_or(100);
        r.sync_initial("display.ui_zoom", CvarValue::Int(i32::from(zoom)));
        r.sync_initial("display.fps_cap", fps_cap_to_cvar(initial_fps_cap));
        r.sync_initial(
            "display.frame_budget",
            CvarValue::Bool(self.args.frame_budget.is_some()),
        );
        r.sync_initial(
            "render.sampling",
            CvarValue::enum_val(
                sampling_to_cvar(self.view.sampling),
                crate::dev_console::cvar::SAMPLING_CHOICES,
            ),
        );
        r.sync_initial(
            "render.sprites",
            CvarValue::enum_val(
                sprite_filter_to_cvar(self.view.sprite_filter),
                crate::dev_console::cvar::SPRITE_FILTER_CHOICES,
            ),
        );
        r.sync_initial(
            "render.lighting",
            CvarValue::Bool(self.view.extras.lighting),
        );
        r.sync_initial("render.fog", CvarValue::Bool(self.view.extras.fog));
        r.sync_initial(
            "render.water",
            CvarValue::enum_val(
                water_mode_to_cvar(self.view.water, &self.view.water_maps),
                crate::dev_console::cvar::WATER_CHOICES,
            ),
        );
        r.sync_initial(
            "render.fire",
            CvarValue::enum_val("off", crate::dev_console::cvar::FIRE_CHOICES),
        );
        sync_ao_cvars(r, ao_config);
        r.sync_initial(
            "render.resolution_scale",
            CvarValue::Float(self.view.resolution_scale),
        );
        sync_audio_cvars(
            r,
            self.audio.as_ref(),
            self.args.sound_3d_enabled(),
            self.args.hrtf_enabled(),
            self.args.reverb_mode(),
        );
        sync_camera_cvars(r, &self.controls.options);
        sync_stream_cvars(r, self.view.async_streaming, self.view.stream_budget_mb);
        self.sync_tfl_map_console_cvars();
    }

    pub(super) fn sync_tfl_map_console_cvars(&mut self) {
        let tfl_sun = self
            .tfl_look()
            .and_then(|l| l.lighting.as_ref())
            .and_then(|l| l.sun);
        let tfl_water = self.tfl_look().and_then(|l| l.water);
        sync_sun_cvars_initial(&mut self.dev_console.registry, tfl_sun);
        sync_water_swell_cvars(&mut self.dev_console.registry, tfl_water.as_ref());
    }

    pub(super) fn sync_tfl_sun_live(&mut self) {
        if self.tfl_look().is_none() {
            return;
        }
        let tfl_sun = self
            .tfl_look()
            .and_then(|l| l.lighting.as_ref())
            .and_then(|l| l.sun);
        sync_sun_cvars_live(&mut self.dev_console.registry, tfl_sun, false);
    }

    pub(super) fn clear_console_mouse_buttons(&mut self) {
        if let Some(game) = self.game.as_mut() {
            game.film_mouse.left = false;
            game.film_mouse.right = false;
            game.film_mouse.left_pressed = false;
            game.film_mouse.right_pressed = false;
            game.film_mouse.press_cursor = None;
            game.film_mouse.center_held = false;
            if let Some(live) = game.live.as_mut() {
                live.mouse.left = false;
                live.mouse.right = false;
                live.mouse.left_pressed = false;
                live.mouse.right_pressed = false;
                live.mouse.press_cursor = None;
                live.mouse.center_held = false;
            }
            if let Some(hud) = game.hud.as_mut().filter(|h| h.tracking()) {
                let _ = hud.release((640, 480), i32::MIN, i32::MIN);
            }
            if let Some(theater) = game.replay_theater.as_mut() {
                theater.state.on_pointer_up();
            }
        }
    }

    pub(super) fn sync_system_cursor_visibility(&self) {
        if let Some(window) = self.window.as_ref() {
            let visible = self.system_arrow || self.dev_console.is_open();
            window.set_cursor_visible(visible);
        }
    }

    pub(super) fn handle_dev_console_key(&mut self, event: &KeyEvent) -> bool {
        if self.game.as_ref().is_some_and(GameView::modal) {
            return false;
        }
        let text_active = self
            .game
            .as_ref()
            .and_then(|g| g.live.as_ref())
            .is_some_and(|l| l.selection.input.typing());
        let action = gameplay_console_key_action(
            &mut self.dev_console,
            event,
            self.winit_modifiers,
            self.keys.modifiers(),
            &self.controls,
            text_active,
        );
        match action {
            DevConsoleAction::Ignored => false,
            DevConsoleAction::Opened => {
                self.keys = crate::controls::HeldKeys::default();
                self.wheel.clear();
                self.wheel_notches.clear();
                if let Some(game) = self.game.as_mut() {
                    game.observer.stop();
                    game.volume_adjust.reset();
                    game.presses.clear();
                }
                self.clear_console_mouse_buttons();
                self.sync_system_cursor_visibility();
                true
            }
            DevConsoleAction::Closed => {
                self.sync_system_cursor_visibility();
                true
            }
            DevConsoleAction::Consumed => true,
            DevConsoleAction::Submit(line) => {
                let mut console = std::mem::take(&mut self.dev_console);
                console.execute(&line, self);
                self.dev_console = console;
                self.sync_tfl_sun_live();
                true
            }
        }
    }

    fn tfl_look_mut(&mut self) -> Option<&mut super::scene::TflLook> {
        let game = self.game.as_mut()?;
        if let Some(scene) = game.scene.as_mut() {
            Some(scene.look_mut())
        } else {
            game.look.as_mut()
        }
    }

    fn tfl_look(&self) -> Option<&super::scene::TflLook> {
        let game = self.game.as_ref()?;
        if let Some(scene) = game.scene.as_ref() {
            Some(scene.look())
        } else {
            game.look.as_ref()
        }
    }

    fn ensure_tfl_sun_mut(&mut self) -> Option<&mut DirectionalSun> {
        let saved = self.saved_sun;
        let look = self.tfl_look_mut()?;
        let lighting = look.lighting.get_or_insert_with(Default::default);
        if lighting.sun.is_none() {
            lighting.sun = Some(saved.unwrap_or(DirectionalSun {
                elevation: DEFAULT_SUN_ELEVATION,
                azimuth: DEFAULT_SUN_AZIMUTH,
                color: DEFAULT_SUN_COLOR,
                intensity: 0.6,
                shadow_strength: 0.5,
                softness: mandrake_render::DEFAULT_SUN_SOFTNESS,
            }));
        }
        lighting.sun.as_mut()
    }

    fn apply_tfl_sound_config(&mut self) {
        let sound_3d = self.args.sound_3d_enabled();
        let reverb = self.args.reverb_mode();
        if let Some(game) = self.game.as_mut() {
            if let Some(film_sound) = game.film_sound.as_mut() {
                film_sound.apply_sound_config(sound_3d, reverb);
            }
            if let Some(live) = game.live.as_mut() {
                live.sound.apply_sound_config(sound_3d, reverb);
            }
        }
    }
}

fn tfl_plugin_name_matches(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    fn stem(s: &str) -> &str {
        let p = std::path::Path::new(s);
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gor") || e.eq_ignore_ascii_case("tag"))
        {
            p.file_stem().and_then(|st| st.to_str()).unwrap_or(s)
        } else {
            s
        }
    }
    stem(a).eq_ignore_ascii_case(stem(b))
}

fn push_unique_tfl_plugin(out: &mut Vec<PluginInfo>, candidate: PluginInfo) {
    if candidate.name.trim().is_empty() {
        return;
    }
    let already = out.iter().any(|existing| {
        (candidate.checksum != 0 && existing.checksum == candidate.checksum)
            || tfl_plugin_name_matches(&existing.name, &candidate.name)
    });
    if !already {
        out.push(candidate);
    }
}

fn read_vfs_plugin_header(path: &std::path::Path) -> Option<(String, String, u32)> {
    let vfs = mandrake_common::game_vfs();
    let path_str = path.to_string_lossy();
    if !vfs.is_file(&path_str) {
        return None;
    }
    let file_name = path.file_name()?.to_str()?.to_owned();
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".toml")
        || lower.ends_with(".txt")
        || lower.ends_with(".json")
        || lower.ends_with(".md")
        || lower.ends_with(".part")
    {
        return None;
    }
    let mut reader = vfs.open_reader(&path_str).ok()?;
    if let Ok(header) = mandrake_tag::SBMonoHeader::read(&mut reader)
        && (header.signature == mandrake_tag::SBMonoHeader::SIG_DNG2
            || header.signature == mandrake_tag::SBMonoHeader::SIG_MTH2)
        && matches!(
            header.r#type,
            mandrake_tag::tag_files::TYPE_PLUGIN | mandrake_tag::tag_files::TYPE_ADDON
        )
    {
        let raw_cs = u32::from_be_bytes(header.checksum);
        let checksum = if raw_cs == u32::MAX { 0 } else { raw_cs };
        let hdr_name = header.name_as_str().trim().to_owned();
        return Some((file_name, hdr_name, checksum));
    }
    let _ = std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(0));
    if let Ok(Some((gor, file_len))) = mandrake_tag::tfl::read_gor_header(&mut reader)
        && !mandrake_tag::TFL_STOCK_GOR_FILES
            .iter()
            .any(|s| file_name.eq_ignore_ascii_case(s))
        && gor.is_valid_external_plugin(file_len)
    {
        return Some((file_name, gor.name.trim().to_owned(), gor.checksum));
    }
    None
}

fn collect_tfl_archive_plugins(archive: &mandrake_tag::TagArchive, out: &mut Vec<PluginInfo>) {
    for (layer_idx, layer) in archive.layers().enumerate() {
        let file_name = layer
            .path()
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str());
        let header = layer.header();
        let hdr_name = header.name_as_str();
        let hdr_trimmed = hdr_name.trim();
        match layer.format() {
            mandrake_tag::ArchiveFormat::TflGor => {
                if let Some(fname) = file_name {
                    if mandrake_tag::TFL_STOCK_GOR_FILES
                        .iter()
                        .any(|s| fname.eq_ignore_ascii_case(s))
                    {
                        continue;
                    }
                } else if (layer_idx == 0
                    && (hdr_trimmed.is_empty() || hdr_trimmed.eq_ignore_ascii_case("public.gor")))
                    || mandrake_tag::TFL_STOCK_GOR_FILES
                        .iter()
                        .any(|s| hdr_trimmed.eq_ignore_ascii_case(s))
                {
                    continue;
                }
                let name = if !hdr_trimmed.is_empty() {
                    hdr_trimmed.to_owned()
                } else if let Some(fname) = file_name {
                    std::path::Path::new(fname)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(fname)
                        .to_owned()
                } else {
                    continue;
                };
                let checksum = u32::from_be_bytes(header.checksum);
                push_unique_tfl_plugin(out, PluginInfo { name, checksum });
            }
            mandrake_tag::ArchiveFormat::Myth2Monolith => {
                if !matches!(
                    header.r#type,
                    mandrake_tag::tag_files::TYPE_PLUGIN | mandrake_tag::tag_files::TYPE_ADDON
                ) {
                    continue;
                }
                let name = if !hdr_trimmed.is_empty() {
                    hdr_trimmed.to_owned()
                } else if let Some(fname) = file_name {
                    fname.to_owned()
                } else {
                    continue;
                };
                let raw_cs = u32::from_be_bytes(header.checksum);
                let checksum = if raw_cs == u32::MAX { 0 } else { raw_cs };
                push_unique_tfl_plugin(out, PluginInfo { name, checksum });
            }
            mandrake_tag::ArchiveFormat::TflLoose => {}
        }
    }
}

impl DevConsoleHost for TflApp {
    fn apply_cvar(&mut self, name: &str, value: &CvarValue) -> Result<Option<String>, String> {
        {
            let mut common = CommonConsoleContext {
                fps_cap_override: &mut self.fps_cap_override,
                resolution_scale: &mut self.view.resolution_scale,
                ao_config: &mut self.view.ao_config,
                audio_link: self.audio.as_ref(),
                control_options: &mut self.controls.options,
            };
            if let Some(res) = common.try_apply(name, value) {
                let note = res?;
                if name == "camera.modern_mouse" {
                    let modern = self.controls.options.modern_mouse_controls;
                    if let Some(live) = self.game.as_mut().and_then(|g| g.live.as_mut()) {
                        live.selection.machine.modern_mouse_controls = modern;
                    }
                } else if name == "render.resolution_scale" {
                    let scale = self.view.resolution_scale;
                    if let Some(look) = self.tfl_look_mut() {
                        look.view.resolution_scale = scale;
                    }
                } else if matches!(
                    name,
                    "render.ao" | "render.ao_radius" | "render.ao_strength"
                ) {
                    let ao_config = self.view.ao_config;
                    if let Some(look) = self.tfl_look_mut() {
                        look.view.ao_config = ao_config;
                    }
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
                self.args.night_brightness = Some(clamped);
                if let Some(game) = self.game.as_mut() {
                    game.apply_night_brightness(clamped);
                }
                return Ok(None);
            }
            "display.ui_zoom" => {
                let (level, note) = compute_snapped_ui_zoom(value, self.size)?;
                self.ui_zoom_override = Some(level);
                return Ok(note);
            }
            "display.frame_budget" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                if let Some(hud) = self.game.as_mut().and_then(|g| g.hud.as_mut()) {
                    hud.fps.set_shown(on);
                }
                return Ok(None);
            }
            "render.sampling" => {
                let s = parse_sampling_cvar(
                    value.as_str().ok_or_else(|| "expected string".to_owned())?,
                )?;
                self.view.sampling = s;
                if let Some(look) = self.tfl_look_mut() {
                    look.view.sampling = s;
                }
                return Ok(None);
            }
            "render.sprites" => {
                let f = parse_sprite_filter_cvar(
                    value.as_str().ok_or_else(|| "expected string".to_owned())?,
                )?;
                self.view.sprite_filter = Some(f);
                if let Some(look) = self.tfl_look_mut() {
                    look.view.sprite_filter = Some(f);
                }
                return Ok(None);
            }
            "render.lighting" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.view.extras.lighting = on;
                if let Some(look) = self.tfl_look_mut() {
                    look.view.extras.lighting = on;
                    look.point_shadows = on;
                    if let Some(lighting) = look.lighting.as_mut() {
                        lighting.point_shadows = on;
                        if on {
                            if lighting.base_ambient_tint != [1.0, 1.0, 1.0] {
                                lighting.enabled = true;
                                lighting.set_night_brightness(lighting.night_brightness);
                            }
                        } else {
                            lighting.enabled = false;
                            lighting.ambient_tint = [1.0, 1.0, 1.0];
                        }
                    }
                }
                return Ok(None);
            }
            "render.sun_shadows" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                if on {
                    if let Some(sun) = self.ensure_tfl_sun_mut()
                        && sun.intensity <= 0.0
                        && sun.shadow_strength <= 0.0
                    {
                        sun.intensity = 0.6;
                        sun.shadow_strength = 0.5;
                    }
                } else if let Some(sun) = self
                    .tfl_look_mut()
                    .and_then(|l| l.lighting.as_mut())
                    .and_then(|l| l.sun.take())
                {
                    self.saved_sun = Some(sun);
                }
                return Ok(None);
            }
            "render.fog" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.view.extras.fog = on;
                if let Some(look) = self.tfl_look_mut() {
                    look.view.extras.fog = on;
                    if let Some(fog) = look.fog.as_mut() {
                        fog.set_enabled(on);
                    }
                }
                return Ok(None);
            }
            "render.water" => {
                let mode = value.as_str().ok_or_else(|| "expected string".to_owned())?;
                let (water, maps) = parse_water_mode_cvar(mode, &self.view.water_maps)?;
                self.view.water = water;
                self.view.water_maps = maps;
                return Ok(Some("takes effect on next map load".to_owned()));
            }
            "render.fire" => {
                return Ok(Some("enhanced fire is not supported in TFL".to_owned()));
            }
            "lighting.sun_azimuth" => {
                let az = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(sun) = self.ensure_tfl_sun_mut() {
                    sun.azimuth = az;
                }
                return Ok(None);
            }
            "lighting.sun_elevation" => {
                let el = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(sun) = self.ensure_tfl_sun_mut() {
                    sun.elevation = el;
                }
                return Ok(None);
            }
            "lighting.sun_intensity" => {
                let v = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(sun) = self.ensure_tfl_sun_mut() {
                    sun.intensity = v;
                }
                return Ok(None);
            }
            "lighting.sun_shadow_strength" => {
                let v = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(sun) = self.ensure_tfl_sun_mut() {
                    sun.shadow_strength = v;
                }
                return Ok(None);
            }
            "lighting.sun_softness" => {
                let v = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(sun) = self.ensure_tfl_sun_mut() {
                    sun.softness = v;
                }
                return Ok(None);
            }
            "fog.density" => {
                let density = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(fog) = self.tfl_look_mut().and_then(|l| l.fog.as_mut()) {
                    fog.set_density(density);
                }
                return Ok(None);
            }
            "fog.height" => {
                let height = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(fog) = self.tfl_look_mut().and_then(|l| l.fog.as_mut()) {
                    fog.set_height_base(height);
                }
                return Ok(None);
            }
            "water.swell_height"
            | "water.swell_wavelength"
            | "water.swell_steepness"
            | "water.shore_waves" => {
                let v = value
                    .as_float()
                    .ok_or_else(|| "expected number".to_owned())?;
                if let Some(look) = self.tfl_look_mut()
                    && let Some(settings) = look.water.as_mut()
                {
                    match name {
                        "water.swell_height" => settings.swell_height = v.max(0.0),
                        "water.swell_wavelength" => settings.swell_wavelength = v.max(2.0),
                        "water.swell_steepness" => settings.swell_steepness = v.clamp(0.0, 1.0),
                        "water.shore_waves" => settings.shore_waves = v.clamp(0.0, 1.0),
                        _ => {}
                    }
                    look.water_settings_dirty = true;
                    return Ok(None);
                }
                return Ok(Some(
                    "takes effect when enhanced water is active".to_owned(),
                ));
            }
            "audio.sound_3d" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.args.sound_3d = Some(if on {
                    crate::args::Sound3d::On
                } else {
                    crate::args::Sound3d::Off
                });
                self.apply_tfl_sound_config();
                return Ok(None);
            }
            "audio.reverb" => {
                let mode =
                    parse_reverb_cvar(value.as_str().ok_or_else(|| "expected string".to_owned())?)?;
                self.args.reverb = Some(mode);
                self.apply_tfl_sound_config();
                return Ok(None);
            }
            "audio.hrtf" => {
                let sound_3d = self.args.sound_3d_enabled();
                return apply_hrtf_cvar(
                    value,
                    self.audio.as_ref(),
                    sound_3d,
                    Some(&mut self.args.hrtf),
                );
            }
            "stream.enabled" => {
                let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
                self.view.async_streaming = on;
                if let Some(scene) = self.game.as_mut().and_then(|g| g.scene.as_mut()) {
                    scene.streamer.set_enabled(on);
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
                self.view.stream_budget_mb = mb;
                if let Some(scene) = self.game.as_mut().and_then(|g| g.scene.as_mut()) {
                    scene.streamer.set_budget_mb(mb);
                }
                return Ok(None);
            }
            _ => {}
        }
        Ok(None)
    }

    fn stats(&self) -> ConsoleStats {
        let (map_id, map_name, tick, speed_str, hud_fps) = match self.game.as_ref() {
            Some(g) => {
                let t = match g.live.as_ref() {
                    Some(live) => live.game.tick(),
                    None => g
                        .replay
                        .as_ref()
                        .map_or(0, crate::tfl_game::TflReplay::tick),
                };
                let ratio = f32::from(g.speed.speed()) / 256.0;
                let s = if g.paused {
                    format!("{ratio:.2}x (paused)")
                } else {
                    format!("{ratio:.2}x")
                };
                let fps = g.hud.as_ref().map_or(0.0, |h| h.fps.rate());
                (
                    g.map.mesh.mesh_id.as_str().to_owned(),
                    g.map.mesh_name.clone(),
                    t,
                    s,
                    fps,
                )
            }
            None => (
                "menu".to_owned(),
                "Menus".to_owned(),
                0,
                "1.00x".to_owned(),
                0.0,
            ),
        };
        let scene_resolution = self
            .scene_scale
            .as_ref()
            .map_or(self.size, mandrake_render::SceneScaleTarget::size);
        let fps = if hud_fps > 0.0 {
            hud_fps
        } else {
            self.frame_timing.fps()
        };
        ConsoleStats {
            game: "TFL",
            map_id,
            map_name,
            tick,
            game_speed: speed_str,
            fps,
            frame_ms: self.frame_timing.frame_ms(),
            resolution: self.size,
            scene_resolution,
            frame_budget_enabled: self.args.frame_budget.is_some(),
            frame_budget_detail: None,
        }
    }

    fn plugins(&self) -> Vec<PluginInfo> {
        let mut out = Vec::new();
        let active_archive = self
            .game
            .as_ref()
            .map(|g| &g.map.archive)
            .or_else(|| self.menus.as_ref().map(|m| m.net.active_archive().as_ref()))
            .or(self.tfl_tags.as_deref());
        if let Some(archive) = active_archive {
            collect_tfl_archive_plugins(archive, &mut out);
        }
        if let Some(ap) = self
            .game
            .as_ref()
            .and_then(|g| g.map.active_plugin.as_ref())
        {
            push_unique_tfl_plugin(
                &mut out,
                PluginInfo {
                    name: ap.name.clone(),
                    checksum: ap.checksum.unwrap_or(0),
                },
            );
        }
        if !self.args.plugin.is_empty() {
            let vfs = mandrake_common::game_vfs();
            let mut dirs = Vec::new();
            if let Some(tfl_dir) = crate::tfl_game::chosen_game(&self.args).1 {
                dirs.push(tfl_dir.join("plugins"));
                dirs.push(tfl_dir.join("tags").join("plugins"));
            }
            if let Some(m2_dir) = self.args.archive.parent().and_then(std::path::Path::parent) {
                let m2_plugins = m2_dir.join("plugins");
                if !dirs.contains(&m2_plugins) {
                    dirs.push(m2_plugins);
                }
            }
            let mut scanned = Vec::new();
            for dir in dirs {
                let mut entries = vfs.list_dir(&dir.to_string_lossy());
                entries.sort();
                for entry in entries {
                    if let Some(info) = read_vfs_plugin_header(std::path::Path::new(&entry)) {
                        scanned.push(info);
                    }
                }
            }
            for requested in &self.args.plugin {
                if let Some((file_name, hdr_name, checksum)) =
                    scanned.iter().find(|(file_name, hdr_name, _)| {
                        tfl_plugin_name_matches(file_name, requested)
                            || (!hdr_name.is_empty()
                                && tfl_plugin_name_matches(hdr_name, requested))
                    })
                {
                    let name = if !hdr_name.is_empty() {
                        hdr_name.clone()
                    } else {
                        file_name.clone()
                    };
                    push_unique_tfl_plugin(
                        &mut out,
                        PluginInfo {
                            name,
                            checksum: *checksum,
                        },
                    );
                }
            }
        }
        out
    }

    fn sync_status(&self) -> SyncHealth {
        let Some(game) = self.game.as_ref() else {
            return SyncHealth::NotApplicable;
        };
        if let Some(live) = game.live.as_ref() {
            if let LiveGame::Net(net) = &live.game
                && let Some(oos) = net.play.net.out_of_sync.first()
            {
                return SyncHealth::OutOfSync { tick: oos.tick };
            }
            return SyncHealth::Ok {
                tick: live.game.tick(),
            };
        }
        let Some(sim) = game
            .replay
            .as_ref()
            .and_then(crate::tfl_game::TflReplay::sim)
        else {
            return SyncHealth::NotApplicable;
        };
        SyncHealth::Ok { tick: sim.tick }
    }

    fn preset_dump_data(&self) -> PresetDumpData {
        let mesh_id = self.game.as_ref().map_or_else(
            || "none".to_owned(),
            |g| g.map.mesh.mesh_id.as_str().to_owned(),
        );
        let look = self.tfl_look();
        PresetDumpData {
            game: Game::Tfl,
            mesh_id,
            lighting: look.and_then(|l| l.lighting),
            fog: look
                .and_then(|l| l.fog.as_ref())
                .and_then(crate::fog::MapFog::current_settings),
            fog_enabled: look
                .and_then(|l| l.fog.as_ref())
                .is_some_and(|f| f.is_enabled()),
            water_enhanced: look.is_some_and(|l| l.water.is_some()),
            water: look.and_then(|l| l.water),
        }
    }

    fn save_path(&self) -> Option<PathBuf> {
        self.game
            .as_ref()
            .and_then(|g| g.settings_path.clone())
            .or_else(crate::conf::in_use)
    }

    fn stream_stats(&self) -> ConsoleStreamStats {
        if let Some(scene) = self.game.as_ref().and_then(|g| g.scene.as_ref()) {
            ConsoleStreamStats {
                enabled: scene.streamer.is_enabled(),
                budget_mb: scene.streamer.budget_mb(),
                stats: scene.streamer.stats(),
            }
        } else {
            ConsoleStreamStats {
                enabled: self.view.async_streaming,
                budget_mb: self.view.stream_budget_mb,
                stats: mandrake_render::upload_budget::StreamingStats::default(),
            }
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
        let (_, _, msg) = plugin_peer_uploads_file_command(self.save_path().as_deref(), args)?;
        Ok(msg)
    }
}
