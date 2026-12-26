use std::path::Path;

use winit::event::KeyEvent;
use winit::keyboard::ModifiersState;

use crate::app::fps_cap::FpsCap;
use crate::args::{HrtfMode, ReverbMode, Water};
use crate::audio_out::AudioLink;
use crate::controls::{ControlOptions, Controls, Modifiers, MouseWheel};
use crate::dev_console::{
    CvarRegistry, CvarValue, DevConsole, DevConsoleAction, DevConsoleKeyEvent,
    f8_bound_to_show_key_bindings,
};
use crate::lighting::{
    DEFAULT_SUN_AZIMUTH, DEFAULT_SUN_COLOR, DEFAULT_SUN_ELEVATION, DirectionalSun,
};
use crate::ui_scale::{Sampling, UiFilter};

pub(crate) fn sampling_to_cvar(s: Sampling) -> &'static str {
    match s {
        Sampling::Software => "nearest",
        Sampling::Linear => "linear",
        Sampling::Bicubic => "bicubic",
        Sampling::Sharp => "sharp",
    }
}

pub(crate) fn parse_sampling_cvar(s: &str) -> Result<Sampling, String> {
    match s {
        "nearest" | "software" => Ok(Sampling::Software),
        "linear" => Ok(Sampling::Linear),
        "bicubic" => Ok(Sampling::Bicubic),
        "sharp" => Ok(Sampling::Sharp),
        _ => Err(format!("unknown sampling mode '{s}'")),
    }
}

pub(crate) fn sprite_filter_to_cvar(f: Option<UiFilter>) -> &'static str {
    match f.unwrap_or(UiFilter::Sharp) {
        UiFilter::Nearest => "nearest",
        UiFilter::Linear => "linear",
        UiFilter::Sharp => "sharp",
        UiFilter::Lanczos2 => "lanczos2",
    }
}

pub(crate) fn parse_sprite_filter_cvar(s: &str) -> Result<UiFilter, String> {
    match s {
        "nearest" => Ok(UiFilter::Nearest),
        "linear" => Ok(UiFilter::Linear),
        "sharp" => Ok(UiFilter::Sharp),
        "lanczos2" => Ok(UiFilter::Lanczos2),
        _ => Err(format!("unknown sprite filter '{s}'")),
    }
}

pub(crate) fn reverb_to_cvar(r: ReverbMode) -> &'static str {
    match r {
        ReverbMode::Auto => "auto",
        ReverbMode::On => "on",
        ReverbMode::Off => "off",
    }
}

pub(crate) fn parse_reverb_cvar(s: &str) -> Result<ReverbMode, String> {
    match s {
        "auto" => Ok(ReverbMode::Auto),
        "on" => Ok(ReverbMode::On),
        "off" => Ok(ReverbMode::Off),
        _ => Err(format!("unknown reverb mode '{s}'")),
    }
}

pub(crate) fn parse_mouse_wheel_cvar(s: &str) -> Result<MouseWheel, String> {
    match s {
        "ignored" => Ok(MouseWheel::Ignored),
        "move" => Ok(MouseWheel::Move),
        "zoom" => Ok(MouseWheel::Zoom),
        "cycle_presets" => Ok(MouseWheel::CyclePresets),
        "cycle_inventory" => Ok(MouseWheel::CycleInventory),
        _ => Err(format!("unknown mouse_wheel mode '{s}'")),
    }
}

pub(crate) fn water_mode_to_cvar(water: Option<Water>, water_maps: &[String]) -> &'static str {
    match water {
        Some(Water::Enhanced) if water_maps.is_empty() => "enhanced",
        Some(Water::Enhanced) => "auto",
        Some(Water::Low) if water_maps.is_empty() => "low",
        Some(Water::Low) => "low-auto",
        Some(Water::Off) | None => "off",
    }
}

pub(crate) fn parse_water_mode_cvar(
    mode: &str,
    default_auto_maps: &[String],
) -> Result<(Option<Water>, Vec<String>), String> {
    let auto_maps = || {
        if default_auto_maps.is_empty() {
            mandrake_conf::shipped_water_map_ids()
        } else {
            default_auto_maps.to_vec()
        }
    };
    match mode {
        "enhanced" => Ok((Some(Water::Enhanced), Vec::new())),
        "low" => Ok((Some(Water::Low), Vec::new())),
        "off" => Ok((Some(Water::Off), Vec::new())),
        "auto" => Ok((Some(Water::Enhanced), auto_maps())),
        "low-auto" => Ok((Some(Water::Low), auto_maps())),
        _ => Err(format!("invalid water mode '{mode}'")),
    }
}

pub(crate) fn fps_cap_to_cvar(cap: FpsCap) -> CvarValue {
    match cap {
        FpsCap::Auto => CvarValue::String("auto".to_owned()),
        FpsCap::Off | FpsCap::Fixed(0) => CvarValue::String("off".to_owned()),
        FpsCap::Fixed(n) => CvarValue::String(n.min(1000).to_string()),
    }
}

pub(crate) fn parse_fps_cap_cvar(value: &CvarValue) -> Result<FpsCap, String> {
    if let Some(v) = value.as_int() {
        return Ok(if v <= 0 {
            FpsCap::Off
        } else {
            FpsCap::Fixed(v as u32)
        });
    }
    let raw = value
        .as_str()
        .ok_or_else(|| "expected 'auto', 'off', 0, or integer FPS".to_owned())?
        .trim();
    if raw.eq_ignore_ascii_case("auto") {
        Ok(FpsCap::Auto)
    } else if raw.eq_ignore_ascii_case("off") || raw == "0" {
        Ok(FpsCap::Off)
    } else {
        let fps: u32 = raw
            .parse()
            .map_err(|_| format!("invalid fps_cap '{raw}'"))?;
        Ok(if fps == 0 {
            FpsCap::Off
        } else {
            FpsCap::Fixed(fps)
        })
    }
}

pub(crate) fn sync_ao_cvars(r: &mut CvarRegistry, cfg: mandrake_render::GtaoConfig) {
    r.sync_initial(
        "render.ao",
        CvarValue::enum_val(cfg.quality.as_str(), crate::dev_console::cvar::AO_CHOICES),
    );
    r.sync_initial("render.ao_radius", CvarValue::Float(cfg.sanitized_radius()));
    r.sync_initial(
        "render.ao_strength",
        CvarValue::Float(cfg.sanitized_strength()),
    );
}

pub(crate) fn sync_stream_cvars(r: &mut CvarRegistry, enabled: bool, budget_mb: f32) {
    r.sync_initial("stream.enabled", CvarValue::Bool(enabled));
    r.sync_initial(
        "stream.budget_mb",
        CvarValue::Float(budget_mb.clamp(
            crate::args::MIN_STREAM_BUDGET_MB,
            crate::args::MAX_STREAM_BUDGET_MB,
        )),
    );
}

pub(crate) fn sync_water_swell_cvars(
    r: &mut CvarRegistry,
    settings: Option<&mandrake_view::water::WaterSettings>,
) {
    let defaults = mandrake_view::water::WaterSettings::default();
    let w = settings.unwrap_or(&defaults);
    r.sync_initial("water.swell_height", CvarValue::Float(w.swell_height));
    r.sync_initial(
        "water.swell_wavelength",
        CvarValue::Float(w.swell_wavelength),
    );
    r.sync_initial("water.swell_steepness", CvarValue::Float(w.swell_steepness));
    r.sync_initial("water.shore_waves", CvarValue::Float(w.shore_waves));
}

pub(crate) fn sync_audio_cvars(
    r: &mut CvarRegistry,
    audio: Option<&AudioLink>,
    sound_3d: bool,
    hrtf_fallback: bool,
    reverb: ReverbMode,
) {
    let volume = audio.map_or(1.0, AudioLink::master_volume).clamp(0.0, 1.5);
    let hrtf = audio.map_or(hrtf_fallback, |a| a.audio.hrtf());
    r.sync_initial("audio.volume", CvarValue::Float(volume));
    r.sync_initial("audio.sound_3d", CvarValue::Bool(sound_3d));
    r.sync_initial("audio.hrtf", CvarValue::Bool(hrtf));
    r.sync_initial(
        "audio.reverb",
        CvarValue::enum_val(
            reverb_to_cvar(reverb),
            crate::dev_console::cvar::REVERB_CHOICES,
        ),
    );
}

pub(crate) fn sync_camera_cvars(r: &mut CvarRegistry, options: &ControlOptions) {
    r.sync_initial(
        "camera.edge_scroll",
        CvarValue::Bool(options.enable_mouse_movement),
    );
    r.sync_initial(
        "camera.confine_cursor",
        CvarValue::Bool(options.confine_cursor),
    );
    r.sync_initial(
        "camera.mouse_wheel",
        CvarValue::enum_val(
            options.mouse_wheel.as_str(),
            crate::dev_console::cvar::MOUSE_WHEEL_CHOICES,
        ),
    );
    r.sync_initial(
        "camera.modern_mouse",
        CvarValue::Bool(options.modern_mouse_controls),
    );
}

pub(crate) fn sync_sun_cvars_initial(r: &mut CvarRegistry, active_sun: Option<DirectionalSun>) {
    let sun = active_sun.unwrap_or(DirectionalSun {
        elevation: DEFAULT_SUN_ELEVATION,
        azimuth: DEFAULT_SUN_AZIMUTH,
        color: DEFAULT_SUN_COLOR,
        intensity: 0.0,
        shadow_strength: 0.0,
        softness: mandrake_render::DEFAULT_SUN_SOFTNESS,
    });
    r.sync_initial("render.sun_shadows", CvarValue::Bool(active_sun.is_some()));
    r.sync_initial("lighting.sun_azimuth", CvarValue::Float(sun.azimuth));
    r.sync_initial("lighting.sun_elevation", CvarValue::Float(sun.elevation));
    r.sync_initial("lighting.sun_intensity", CvarValue::Float(sun.intensity));
    r.sync_initial(
        "lighting.sun_shadow_strength",
        CvarValue::Float(sun.shadow_strength),
    );
    r.sync_initial("lighting.sun_softness", CvarValue::Float(sun.softness));
}

pub(crate) fn sync_sun_cvars_live(
    r: &mut CvarRegistry,
    active_sun: Option<DirectionalSun>,
    clear_when_disabled: bool,
) {
    r.sync_live("render.sun_shadows", CvarValue::Bool(active_sun.is_some()));
    if let Some(sun) = active_sun {
        r.sync_live("lighting.sun_azimuth", CvarValue::Float(sun.azimuth));
        r.sync_live("lighting.sun_elevation", CvarValue::Float(sun.elevation));
        r.sync_live("lighting.sun_intensity", CvarValue::Float(sun.intensity));
        r.sync_live(
            "lighting.sun_shadow_strength",
            CvarValue::Float(sun.shadow_strength),
        );
        r.sync_live("lighting.sun_softness", CvarValue::Float(sun.softness));
    } else if clear_when_disabled {
        r.sync_live(
            "lighting.sun_azimuth",
            CvarValue::Float(DEFAULT_SUN_AZIMUTH),
        );
        r.sync_live(
            "lighting.sun_elevation",
            CvarValue::Float(DEFAULT_SUN_ELEVATION),
        );
        r.sync_live("lighting.sun_intensity", CvarValue::Float(0.0));
        r.sync_live("lighting.sun_shadow_strength", CvarValue::Float(0.0));
        r.sync_live(
            "lighting.sun_softness",
            CvarValue::Float(mandrake_render::DEFAULT_SUN_SOFTNESS),
        );
    }
}

pub(crate) fn apply_ao_cvar(
    cfg: &mut mandrake_render::GtaoConfig,
    name: &str,
    value: &CvarValue,
) -> Option<Result<(), String>> {
    match name {
        "render.ao" => {
            let Some(mode) = value.as_str() else {
                return Some(Err("expected string".to_owned()));
            };
            let Some(quality) = mandrake_render::AoQuality::parse(mode) else {
                return Some(Err(format!("invalid ao mode '{mode}'")));
            };
            cfg.quality = quality;
            Some(Ok(()))
        }
        "render.ao_radius" => {
            let Some(radius) = value.as_float() else {
                return Some(Err("expected number".to_owned()));
            };
            cfg.radius = radius.clamp(
                mandrake_render::AO_RADIUS_MIN,
                mandrake_render::AO_RADIUS_MAX,
            );
            Some(Ok(()))
        }
        "render.ao_strength" => {
            let Some(strength) = value.as_float() else {
                return Some(Err("expected number".to_owned()));
            };
            cfg.strength = strength.clamp(
                mandrake_render::AO_STRENGTH_MIN,
                mandrake_render::AO_STRENGTH_MAX,
            );
            Some(Ok(()))
        }
        _ => None,
    }
}

pub(crate) fn compute_snapped_ui_zoom(
    value: &CvarValue,
    viewport_size: (u32, u32),
) -> Result<(u16, Option<String>), String> {
    let raw = value
        .as_int()
        .ok_or_else(|| "expected integer".to_owned())?;
    let snapped = mandrake_conf::snap_zoom_pct(i64::from(raw));
    let level = if viewport_size.0 > 0 && viewport_size.1 > 0 {
        crate::ui_scale::effective_zoom(snapped, viewport_size, crate::ui_scale::ZOOM_REFERENCE)
    } else {
        snapped
    };
    let note = if level != snapped {
        Some(format!("snapped to {level}% for current viewport"))
    } else if i32::from(snapped) != raw {
        Some(format!("snapped to {snapped}%"))
    } else {
        None
    };
    Ok((level, note))
}

pub(crate) fn apply_hrtf_cvar(
    value: &CvarValue,
    audio_link: Option<&AudioLink>,
    sound_3d_active: bool,
    args_hrtf: Option<&mut Option<HrtfMode>>,
) -> Result<Option<String>, String> {
    let on = value.as_bool().ok_or_else(|| "expected bool".to_owned())?;
    if let Some(slot) = args_hrtf {
        *slot = Some(if on { HrtfMode::On } else { HrtfMode::Off });
    }
    if let Some(audio) = audio_link {
        audio.audio.set_hrtf(on);
        if on && !sound_3d_active {
            return Ok(Some(
                "HRTF enabled, but audio.sound_3d is false — enable audio.sound_3d to hear binaural 3D audio"
                    .to_owned(),
            ));
        }
        return Ok(None);
    }
    Ok(Some("audio device unavailable".to_owned()))
}

pub(crate) struct CommonConsoleContext<'a> {
    pub fps_cap_override: &'a mut Option<FpsCap>,
    pub resolution_scale: &'a mut f32,
    pub ao_config: &'a mut mandrake_render::GtaoConfig,
    pub audio_link: Option<&'a AudioLink>,
    pub control_options: &'a mut ControlOptions,
}

impl CommonConsoleContext<'_> {
    pub fn try_apply(
        &mut self,
        name: &str,
        value: &CvarValue,
    ) -> Option<Result<Option<String>, String>> {
        match name {
            "display.fps_cap" => match parse_fps_cap_cvar(value) {
                Ok(cap) => {
                    *self.fps_cap_override = Some(cap);
                    Some(Ok(None))
                }
                Err(e) => Some(Err(e)),
            },
            "render.resolution_scale" => match value.as_float() {
                Some(scale) => {
                    *self.resolution_scale = scale.clamp(0.25, 2.0);
                    Some(Ok(None))
                }
                None => Some(Err("expected number".to_owned())),
            },
            "render.ao" | "render.ao_radius" | "render.ao_strength" => {
                apply_ao_cvar(self.ao_config, name, value).map(|r| r.map(|()| None))
            }
            "audio.volume" => match value.as_float() {
                Some(vol) => {
                    let clamped = vol.clamp(0.0, 1.5);
                    if let Some(audio) = self.audio_link {
                        audio.set_master_volume(clamped);
                        Some(Ok(None))
                    } else {
                        Some(Ok(Some("audio device unavailable".to_owned())))
                    }
                }
                None => Some(Err("expected number".to_owned())),
            },
            "camera.edge_scroll" => match value.as_bool() {
                Some(on) => {
                    self.control_options.enable_mouse_movement = on;
                    Some(Ok(None))
                }
                None => Some(Err("expected bool".to_owned())),
            },
            "camera.confine_cursor" => match value.as_bool() {
                Some(on) => {
                    self.control_options.confine_cursor = on;
                    Some(Ok(None))
                }
                None => Some(Err("expected bool".to_owned())),
            },
            "camera.mouse_wheel" => match value.as_str() {
                Some(raw) => Some(parse_mouse_wheel_cvar(raw).map(|mode| {
                    self.control_options.mouse_wheel = mode;
                    None
                })),
                None => Some(Err("expected string".to_owned())),
            },
            "camera.modern_mouse" => match value.as_bool() {
                Some(on) => {
                    self.control_options.modern_mouse_controls = on;
                    Some(Ok(None))
                }
                None => Some(Err("expected bool".to_owned())),
            },
            _ => None,
        }
    }
}

pub(crate) fn modifiers_from_winit(winit_modifiers: ModifiersState, held: Modifiers) -> Modifiers {
    Modifiers {
        ctrl: winit_modifiers.control_key() || held.ctrl,
        shift: winit_modifiers.shift_key() || held.shift,
        alt: winit_modifiers.alt_key() || winit_modifiers.super_key() || held.alt,
    }
}

pub(crate) fn gameplay_console_key_action(
    console: &mut DevConsole,
    event: &KeyEvent,
    winit_modifiers: ModifiersState,
    held: Modifiers,
    controls: &Controls,
    text_input_active: bool,
) -> DevConsoleAction {
    let mods = modifiers_from_winit(winit_modifiers, held);
    let ev = DevConsoleKeyEvent::from_winit(event, mods);
    let f8_can_open = !text_input_active && !f8_bound_to_show_key_bindings(controls);
    console.handle_key_with_context(ev, text_input_active, f8_can_open)
}

pub(crate) fn plugin_registry_file_command(
    save_path: Option<&Path>,
    args: &[String],
) -> Result<String, String> {
    let target = crate::conf::plugins_settings_path(save_path);
    #[cfg(not(target_arch = "wasm32"))]
    let mut cfg = target
        .as_deref()
        .map(mandrake_conf::plugin_settings::read_plugins_settings_file)
        .unwrap_or_default();
    #[cfg(target_arch = "wasm32")]
    let mut cfg = mandrake_conf::plugin_settings::PluginsSettings::default();
    match crate::plugin_fetch::apply_plugins_registry_args(
        &mut cfg,
        target.as_deref(),
        args,
        false,
    )? {
        crate::plugin_fetch::RegistryCommandOutcome::Status(msg)
        | crate::plugin_fetch::RegistryCommandOutcome::Updated(msg) => Ok(msg),
        crate::plugin_fetch::RegistryCommandOutcome::RefreshRequested => {
            Err("plugins.registry refresh is only available from the main menu".to_owned())
        }
    }
}

pub(crate) fn plugin_peer_uploads_file_command(
    save_path: Option<&Path>,
    args: &[String],
) -> Result<
    (
        bool,
        mandrake_conf::plugin_settings::PluginsSettings,
        String,
    ),
    String,
> {
    let target = crate::conf::plugins_settings_path(save_path);
    #[cfg(not(target_arch = "wasm32"))]
    let mut cfg = target
        .as_deref()
        .map(mandrake_conf::plugin_settings::read_plugins_settings_file)
        .unwrap_or_default();
    #[cfg(target_arch = "wasm32")]
    let mut cfg = mandrake_conf::plugin_settings::PluginsSettings::default();
    let (changed, msg) =
        crate::plugin_fetch::apply_plugins_peer_uploads_args(&mut cfg, target.as_deref(), args)?;
    Ok((changed, cfg, msg))
}
