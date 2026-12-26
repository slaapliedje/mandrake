use crate::args::Lighting;
use crate::conf::layered::{Field, Layer, Layered, LayeredFile};
use crate::conf::presets::{ActivePlugin, PluginPresets, discover_presets};
#[cfg(test)]
use crate::conf::presets::{
    myth2_plugins_dir, resolve_active_plugins, sidecar_config_dir, tfl_plugins_dir,
};
use crate::controls::Diagnostic;
use crate::fog_config::Game;
use crate::landscape_override::{LandscapeSource, PresetOrigin};
use crate::scenery_billboards::ObjectShadow;
use crate::sprite_manager::ClientSpriteManager;
use mandrake_render::PointLight;
use mandrake_sim::Simulation;
use mandrake_tag::MeshTag;
use mandrake_view::landscape::OverlayMode;
use mandrake_view::model_surfaces::WorldFrame;
use std::path::{Path, PathBuf};
use tracing::info;

pub(crate) mod projectiles;
pub(crate) mod tfl;

pub(crate) use mandrake_conf::{NIGHT_BRIGHTNESS_DEFAULT, NIGHT_BRIGHTNESS_STEP};
#[cfg(test)]
pub(crate) use mandrake_conf::{NIGHT_BRIGHTNESS_MAX, NIGHT_BRIGHTNESS_MIN};
pub(crate) use projectiles::{
    DAYTIME_BOUNCE_SCALE, LightningLightSpec, ProjectileLightResolution, ProjectileLightSpec,
    ProjectileLightingConfig,
};

pub(crate) const DAYTIME_RADIUS_SCALE: f32 = 0.60;
pub(crate) const DAYTIME_RADIUS_MIN: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LightScaleMode {
    Night(f32),
    Daytime,
    Blended { blend: f32, map_intensity: f32 },
}

impl LightScaleMode {
    pub(crate) fn projectile_intensity(self, spec: &ProjectileLightSpec) -> f32 {
        match self {
            Self::Night(map_intensity) => spec.intensity * map_intensity,
            Self::Daytime => spec.effective_daytime_intensity(),
            Self::Blended {
                blend,
                map_intensity,
            } => crate::fire_fx::lerp_f32(
                spec.effective_daytime_intensity(),
                spec.intensity * map_intensity,
                blend.clamp(0.0, 1.0),
            ),
        }
    }

    pub(crate) fn lightning_intensity(self, spec: &LightningLightSpec) -> f32 {
        match self {
            Self::Night(map_intensity) => spec.intensity * map_intensity,
            Self::Daytime => spec.effective_daytime_intensity(),
            Self::Blended {
                blend,
                map_intensity,
            } => crate::fire_fx::lerp_f32(
                spec.effective_daytime_intensity(),
                spec.intensity * map_intensity,
                blend.clamp(0.0, 1.0),
            ),
        }
    }

    pub(crate) fn heuristic_intensity(self, base: f32) -> f32 {
        match self {
            Self::Night(map_intensity) => base * map_intensity,
            Self::Daytime => base * DAYTIME_BOUNCE_SCALE,
            Self::Blended {
                blend,
                map_intensity,
            } => crate::fire_fx::lerp_f32(
                base * DAYTIME_BOUNCE_SCALE,
                base * map_intensity,
                blend.clamp(0.0, 1.0),
            ),
        }
    }

    pub(crate) fn radius(self, night_radius: f32) -> f32 {
        let day_radius = (night_radius * DAYTIME_RADIUS_SCALE)
            .max(DAYTIME_RADIUS_MIN)
            .min(night_radius);
        match self {
            Self::Night(_) => night_radius,
            Self::Daytime => day_radius,
            Self::Blended { blend, .. } => {
                crate::fire_fx::lerp_f32(day_radius, night_radius, blend.clamp(0.0, 1.0))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedSceneAmbient {
    pub(crate) ambient_tint: [f32; 3],
    pub(crate) ambient_blend: f32,
}

pub(crate) fn apply_ambient_pulse(
    base_ambient_tint: [f32; 3],
    base_enabled: bool,
    pulse: Option<crate::fire_fx::AmbientPulse>,
) -> ResolvedSceneAmbient {
    let Some(pulse) = pulse else {
        return ResolvedSceneAmbient {
            ambient_tint: base_ambient_tint,
            ambient_blend: if base_enabled { 1.0 } else { 0.0 },
        };
    };
    let d = pulse.darkness.clamp(0.0, 1.0);
    if d <= 0.0 {
        return ResolvedSceneAmbient {
            ambient_tint: base_ambient_tint,
            ambient_blend: if base_enabled { 1.0 } else { 0.0 },
        };
    }
    let blend = (d * (2.0 - d)).clamp(0.0, 1.0);
    let night_scale = 1.0 - 0.75 * d;
    let pulse_night_tint = [
        (pulse.color[0] * night_scale).clamp(0.0, 1.0),
        (pulse.color[1] * night_scale).clamp(0.0, 1.0),
        (pulse.color[2] * night_scale).clamp(0.0, 1.0),
    ];
    if !base_enabled {
        return ResolvedSceneAmbient {
            ambient_tint: pulse_night_tint,
            ambient_blend: blend,
        };
    }
    let pulse_unlit = [
        1.0 + (pulse_night_tint[0] - 1.0) * blend,
        1.0 + (pulse_night_tint[1] - 1.0) * blend,
        1.0 + (pulse_night_tint[2] - 1.0) * blend,
    ];
    let peak = pulse.color[0].max(pulse.color[1]).max(pulse.color[2]);
    let tint_norm = if peak > 1.0e-4 {
        [
            pulse.color[0] / peak,
            pulse.color[1] / peak,
            pulse.color[2] / peak,
        ]
    } else {
        [0.0, 0.0, 0.0]
    };
    let deepen_scale = 1.0 - 0.35 * d;
    let factor_mix = d * 0.65;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let factor = 1.0 + (tint_norm[c] * deepen_scale - 1.0) * factor_mix;
        out[c] = (base_ambient_tint[c] * factor)
            .min(pulse_unlit[c])
            .min(base_ambient_tint[c])
            .clamp(0.0, 1.0);
    }
    ResolvedSceneAmbient {
        ambient_tint: out,
        ambient_blend: 1.0,
    }
}

pub(crate) const NIGHT_BRIGHTNESS_HUD_PREFIX: &[u8] = b"Night Brightness: ";

pub fn apply_night_brightness(base_ambient_tint: [f32; 3], pct: i16) -> [f32; 3] {
    let pct = mandrake_conf::clamp_night_brightness(pct);
    if pct == 0 {
        return base_ambient_tint;
    }
    if pct > 0 {
        let s = (f32::from(pct) / 100.0) * 0.75;
        base_ambient_tint.map(|c| (c + (1.0 - c) * s).clamp(0.0, 1.0))
    } else {
        let s = (f32::from(-pct) / 100.0) * 0.8;
        base_ambient_tint.map(|c| (c * (1.0 - s)).clamp(0.0, 1.0))
    }
}

pub fn night_brightness_hud_message(pct: i16, map_lit: bool) -> String {
    let pct = mandrake_conf::clamp_night_brightness(pct);
    match (pct, map_lit) {
        (0, true) => "Night Brightness: 0% (Default)".to_owned(),
        (0, false) => "Night Brightness: 0% (Default, night maps)".to_owned(),
        (v, true) if v > 0 => format!("Night Brightness: +{v}%"),
        (v, false) if v > 0 => format!("Night Brightness: +{v}% (night maps)"),
        (v, true) => format!("Night Brightness: {v}%"),
        (v, false) => format!("Night Brightness: {v}% (night maps)"),
    }
}

pub(crate) fn initial_night_brightness(args: &crate::args::Args, headless: bool) -> i16 {
    if let Some(pct) = args.night_brightness {
        return mandrake_conf::clamp_night_brightness(pct);
    }
    crate::conf::to_read(args.conf.as_deref(), headless)
        .and_then(|path| crate::settings::load_night_brightness(&path).ok().flatten())
        .map_or(
            NIGHT_BRIGHTNESS_DEFAULT,
            mandrake_conf::clamp_night_brightness,
        )
}

pub static DEFAULT_LIGHTING_TOML: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::conf::shipped_table(&["lighting"]));

pub const DEFAULT_LIGHT_INTENSITY: f32 = 1.125;

pub const DEFAULT_SUN_ELEVATION: f32 = 25.0;
pub const DEFAULT_SUN_AZIMUTH: f32 = -134.3;
pub const DEFAULT_SUN_COLOR: [f32; 3] = [1.0, 0.85, 0.65];
pub const DEFAULT_SUN_SOFTNESS: f32 = mandrake_render::DEFAULT_SUN_SOFTNESS;

pub const MAX_ACTIVE_LIGHTS: usize = mandrake_render::MAX_LIGHTS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalSun {
    pub elevation: f32,
    pub azimuth: f32,
    pub color: [f32; 3],
    pub intensity: f32,
    pub shadow_strength: f32,
    pub softness: f32,
}

impl DirectionalSun {
    pub fn direction(self) -> [f32; 3] {
        mandrake_view::water::light_from_angles(self.elevation, self.azimuth)
    }

    pub fn to_sun_shadow_config_from_bounds(
        self,
        bounds: mandrake_render::SunShadowBounds,
    ) -> mandrake_render::SunShadowConfig {
        mandrake_render::SunShadowConfig {
            sun_dir: self.direction(),
            sun_color: self.color,
            sun_intensity: self.intensity,
            sun_shadow_strength: self.shadow_strength,
            sun_softness: self.softness,
            focus: bounds.focus,
            half_x: bounds.half_x,
            half_y: bounds.half_y,
            cam_right_xz: bounds.cam_right_xz,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LightingLayer {
    pub darkness: Option<f32>,
    pub ambient_color: Option<[f32; 3]>,
    pub light_intensity: Option<f32>,
    pub sun_elevation: Option<f32>,
    pub sun_azimuth: Option<f32>,
    pub sun_color: Option<[f32; 3]>,
    pub sun_intensity: Option<f32>,
    pub sun_shadow_strength: Option<f32>,
    pub sun_softness: Option<f32>,
    pub neutral_landscape_shading: Option<bool>,
    pub landscape: Option<LandscapeSource>,
}

impl LightingLayer {
    fn has_illumination_fields(&self) -> bool {
        self.darkness.is_some()
            || self.ambient_color.is_some()
            || self.light_intensity.is_some()
            || self.sun_intensity.is_some()
            || self.sun_shadow_strength.is_some()
    }

    fn only_has_landscape_fields(&self) -> bool {
        !self.has_illumination_fields()
            && (self.landscape.is_some() || self.neutral_landscape_shading.is_some())
    }
}

impl Layer for LightingLayer {
    const FIELDS: &'static [Field<Self>] = &[
        Field::Number {
            key: "darkness",
            slot: |l| &mut l.darkness,
            allowed: |v| (0.0..=1.0).contains(&v),
            range: "from 0 to 1",
        },
        Field::Number {
            key: "light_intensity",
            slot: |l| &mut l.light_intensity,
            allowed: |v| (0.0..=20.0).contains(&v),
            range: "from 0 to 20",
        },
        Field::Color {
            key: "ambient_color",
            slot: |l| &mut l.ambient_color,
            example: "[0.25, 0.32, 0.45]",
            maps_only: false,
        },
        Field::Number {
            key: "sun_elevation",
            slot: |l| &mut l.sun_elevation,
            allowed: |v| (3.0..=89.0).contains(&v),
            range: "from 3 to 89",
        },
        Field::Number {
            key: "sun_azimuth",
            slot: |l| &mut l.sun_azimuth,
            allowed: |v| (-360.0..=360.0).contains(&v),
            range: "from -360 to 360",
        },
        Field::Color {
            key: "sun_color",
            slot: |l| &mut l.sun_color,
            example: "[1.0, 0.56, 0.24]",
            maps_only: false,
        },
        Field::Number {
            key: "sun_intensity",
            slot: |l| &mut l.sun_intensity,
            allowed: |v| (0.0..=3.0).contains(&v),
            range: "from 0 to 3",
        },
        Field::Number {
            key: "sun_shadow_strength",
            slot: |l| &mut l.sun_shadow_strength,
            allowed: |v| (0.0..=1.0).contains(&v),
            range: "from 0 to 1",
        },
        Field::Number {
            key: "sun_softness",
            slot: |l| &mut l.sun_softness,
            allowed: |v| (0.0..=3.0).contains(&v),
            range: "from 0 to 3",
        },
        Field::Bool {
            key: "neutral_landscape_shading",
            slot: |l| &mut l.neutral_landscape_shading,
            maps_only: false,
        },
        Field::LandscapeTag {
            key: "landscape_tag",
            slot: |l| &mut l.landscape,
        },
        Field::LandscapeFile {
            key: "landscape_file",
            slot: |l| &mut l.landscape,
        },
    ];
    const EXPECTED: [&'static str; 2] = [
        "darkness, ambient_color, light_intensity, sun_elevation, sun_azimuth, sun_color, sun_intensity, sun_shadow_strength, sun_softness, or neutral_landscape_shading",
        "darkness, ambient_color, light_intensity, sun_elevation, sun_azimuth, sun_color, sun_intensity, sun_shadow_strength, sun_softness, neutral_landscape_shading, landscape_tag, or landscape_file",
    ];
    const LOWERCASE_TAGS: bool = true;
}

#[derive(Clone, Debug, PartialEq)]
pub struct LightingConfig {
    layered: Layered<LightingLayer>,
    sidecars: Vec<LayeredFile<LightingLayer>>,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl LightingConfig {
    pub fn defaults() -> Self {
        Self {
            layered: Layered::of_shipped(&DEFAULT_LIGHTING_TOML, "lighting"),
            sidecars: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        Self::with_override_from_dir(text, source, None)
    }

    pub(crate) fn with_override_from_dir(
        text: &str,
        source: &str,
        base_dir: Option<&Path>,
    ) -> (Self, Vec<Diagnostic>) {
        let (layered, diags) = Layered::of_shipped(&DEFAULT_LIGHTING_TOML, "lighting")
            .with_user_origin(text, source, PresetOrigin::Filesystem(base_dir));
        (
            Self {
                layered,
                sidecars: Vec::new(),
            },
            diags,
        )
    }

    pub(crate) fn with_sidecars(self, sidecars: Vec<LayeredFile<LightingLayer>>) -> Self {
        Self { sidecars, ..self }
    }

    pub fn has_map(&self, mesh_tag: &str) -> bool {
        self.has_map_in(Game::Myth2, mesh_tag)
    }

    pub fn has_map_in(&self, game: Game, mesh_tag: &str) -> bool {
        let key = Layered::<LightingLayer>::key(game, mesh_tag);
        self.layered.has_map_in(game, mesh_tag)
            || self.sidecars.iter().any(|s| s.maps.contains_key(&key))
    }

    fn map_only_has_landscape_fields_in(&self, game: Game, mesh_tag: &str) -> bool {
        let key = Layered::<LightingLayer>::key(game, mesh_tag);
        let mut found = false;
        for file in std::iter::once(&self.layered.shipped)
            .chain(self.sidecars.iter())
            .chain(std::iter::once(&self.layered.user))
        {
            if let Some(m) = file.maps.get(&key) {
                found = true;
                if !m.only_has_landscape_fields() {
                    return false;
                }
            }
        }
        found
    }

    pub(crate) fn resolve_layer_in(
        &self,
        game: Game,
        mesh_tag: &str,
        flags: &LightingLayer,
    ) -> LightingLayer {
        self.layered
            .resolve_layer_with_sidecars(&self.sidecars, game, mesh_tag, flags)
    }

    pub(crate) fn resolved_map_layer_in(
        &self,
        game: Game,
        mesh_id: &str,
        mesh_name: &str,
        flags: &LightingLayer,
    ) -> LightingLayer {
        let table = match game {
            Game::Myth2 => map_table(self, mesh_id, mesh_name),
            Game::Tfl | Game::Myth3 => mesh_id,
        };
        self.resolve_layer_in(game, table, flags)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapLighting {
    pub enabled: bool,
    pub ambient_tint: [f32; 3],
    pub base_ambient_tint: [f32; 3],
    pub night_brightness: i16,
    pub light_intensity: f32,
    pub point_shadows: bool,
    pub sun: Option<DirectionalSun>,
}

impl Default for MapLighting {
    fn default() -> Self {
        Self {
            enabled: false,
            ambient_tint: [1.0, 1.0, 1.0],
            base_ambient_tint: [1.0, 1.0, 1.0],
            night_brightness: NIGHT_BRIGHTNESS_DEFAULT,
            light_intensity: DEFAULT_LIGHT_INTENSITY,
            point_shadows: false,
            sun: None,
        }
    }
}

impl MapLighting {
    pub(crate) fn tracks_blast_pulses(&self) -> bool {
        self.enabled || self.point_shadows
    }

    pub fn set_night_brightness(&mut self, pct: i16) {
        let clamped = mandrake_conf::clamp_night_brightness(pct);
        self.night_brightness = clamped;
        self.ambient_tint = if self.enabled {
            apply_night_brightness(self.base_ambient_tint, clamped)
        } else {
            self.base_ambient_tint
        };
    }

    pub fn step_night_brightness(&mut self, delta: i16) -> i16 {
        let next = mandrake_conf::step_night_brightness(self.night_brightness, delta);
        self.set_night_brightness(next);
        next
    }

    #[cfg(test)]
    pub(crate) fn at_map_load(
        args: &crate::args::Args,
        mesh_tag: &MeshTag,
        mesh_name: &str,
    ) -> Self {
        let plugins_dir = myth2_plugins_dir(&args.archive);
        let active = resolve_active_plugins(&args.plugin, plugins_dir.as_deref());
        let conf_path = crate::conf::to_read(args.conf.as_deref(), false);
        let config_dir = sidecar_config_dir(args.conf.as_deref(), conf_path.as_deref(), false);
        let presets = discover_presets(
            Game::Myth2,
            plugins_dir.as_deref(),
            config_dir.as_deref(),
            &active,
        );
        Self::at_map_load_with_presets(args, mesh_tag, mesh_name, &presets)
    }

    pub(crate) fn at_map_load_with_presets(
        args: &crate::args::Args,
        mesh_tag: &MeshTag,
        mesh_name: &str,
        presets: &PluginPresets,
    ) -> Self {
        let (config, path, diagnostics) =
            load_native_with_presets(args.conf.as_deref(), false, presets);
        for d in &diagnostics {
            eprintln!("lighting: {d}");
        }
        if let Some(path) = &path {
            info!(
                "Lighting: {} merged over the shipped settings",
                path.display()
            );
        }
        let tag = map_table(&config, mesh_tag.mesh_id.as_str(), mesh_name);
        let mut resolved = resolve_lighting(
            args.lighting.unwrap_or_default(),
            &config,
            &flag_layer(args),
            tag,
        );
        resolved.point_shadows = args.lighting != Some(Lighting::Off);
        resolved.set_night_brightness(initial_night_brightness(args, false));
        resolved
    }

    #[cfg(test)]
    pub(crate) fn at_map_load_headless(
        args: &crate::args::Args,
        mesh_tag: &MeshTag,
        mesh_name: &str,
    ) -> Self {
        let plugins_dir = myth2_plugins_dir(&args.archive);
        let active = resolve_active_plugins(&args.plugin, plugins_dir.as_deref());
        let conf_path = crate::conf::to_read(args.conf.as_deref(), true);
        let config_dir = sidecar_config_dir(args.conf.as_deref(), conf_path.as_deref(), true);
        let presets = discover_presets(
            Game::Myth2,
            plugins_dir.as_deref(),
            config_dir.as_deref(),
            &active,
        );
        Self::at_map_load_headless_with_presets(args, mesh_tag, mesh_name, &presets)
    }

    pub(crate) fn at_map_load_headless_with_presets(
        args: &crate::args::Args,
        mesh_tag: &MeshTag,
        mesh_name: &str,
        presets: &PluginPresets,
    ) -> Self {
        let (config, _, diagnostics) =
            load_native_with_presets(args.conf.as_deref(), true, presets);
        for d in &diagnostics {
            eprintln!("lighting: {d}");
        }
        let tag = map_table(&config, mesh_tag.mesh_id.as_str(), mesh_name);
        let mut resolved = resolve_lighting(
            args.lighting.unwrap_or_default(),
            &config,
            &flag_layer(args),
            tag,
        );
        resolved.point_shadows = args.lighting == Some(Lighting::On);
        resolved.set_night_brightness(initial_night_brightness(args, true));
        resolved
    }
}

#[derive(Debug)]
pub(crate) struct LightingReload {
    watch: crate::config_watch::FileWatch,
    preset_watch: crate::conf::presets::PresetWatch,
    game: Game,
    mode: Lighting,
    flags: LightingLayer,
    mesh_id: String,
    mesh_name: String,
    plugins_dir: Option<std::path::PathBuf>,
    config_dir: Option<std::path::PathBuf>,
    active_plugins: Vec<ActivePlugin>,
    last_file_night_brightness: Option<i16>,
}

impl LightingReload {
    pub(crate) fn at_map_load_with_active_plugins(
        args: &crate::args::Args,
        mesh_tag: &MeshTag,
        mesh_name: &str,
        plugins_dir: Option<std::path::PathBuf>,
        active_plugins: Vec<ActivePlugin>,
    ) -> Option<Self> {
        if args.lighting.unwrap_or_default() == Lighting::Off {
            return None;
        }
        let path = args.conf.clone().or_else(crate::conf::default_path)?;
        let config_dir = path
            .parent()
            .map(std::path::Path::to_path_buf)
            .or_else(crate::user_dirs::config_dir);
        let last_file_night_brightness =
            crate::settings::load_night_brightness(&path).ok().flatten();
        let preset_watch = crate::conf::presets::PresetWatch::new(
            Game::Myth2,
            plugins_dir.as_deref(),
            config_dir.as_deref(),
        );
        Some(Self {
            watch: crate::config_watch::FileWatch::new(path)?,
            preset_watch,
            game: Game::Myth2,
            mode: args.lighting.unwrap_or_default(),
            flags: flag_layer(args),
            mesh_id: mesh_tag.mesh_id.as_str().to_owned(),
            mesh_name: mesh_name.to_owned(),
            plugins_dir,
            config_dir,
            active_plugins,
            last_file_night_brightness,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_tfl(args: &crate::args::Args, mesh_id: &str) -> Option<Self> {
        let plugins_dir = tfl_plugins_dir(args);
        let active_plugins = resolve_active_plugins(&args.plugin, Some(&plugins_dir));
        Self::for_tfl_with_active_plugins(args, mesh_id, plugins_dir, active_plugins)
    }

    pub(crate) fn for_tfl_with_active_plugins(
        args: &crate::args::Args,
        mesh_id: &str,
        plugins_dir: std::path::PathBuf,
        active_plugins: Vec<ActivePlugin>,
    ) -> Option<Self> {
        let path = args.conf.clone().or_else(crate::conf::default_path)?;
        let config_dir = path
            .parent()
            .map(std::path::Path::to_path_buf)
            .or_else(crate::user_dirs::config_dir);
        let last_file_night_brightness =
            crate::settings::load_night_brightness(&path).ok().flatten();
        let preset_watch = crate::conf::presets::PresetWatch::new(
            Game::Tfl,
            Some(&plugins_dir),
            config_dir.as_deref(),
        );
        Some(Self {
            watch: crate::config_watch::FileWatch::new(path)?,
            preset_watch,
            game: Game::Tfl,
            mode: Lighting::On,
            flags: flag_layer(args),
            mesh_id: mesh_id.to_owned(),
            mesh_name: mesh_id.to_owned(),
            plugins_dir: Some(plugins_dir),
            config_dir,
            active_plugins,
            last_file_night_brightness,
        })
    }

    #[cfg(test)]
    pub(crate) fn poll(&mut self, lighting: &mut MapLighting) {
        let mut unused = std::sync::Arc::clone(&projectiles::DEFAULT_PROJECTILE_LIGHTING_CONFIG);
        self.poll_with_projectiles(lighting, &mut unused);
    }

    pub(crate) fn poll_with_projectiles(
        &mut self,
        lighting: &mut MapLighting,
        projectile_lighting: &mut std::sync::Arc<ProjectileLightingConfig>,
    ) -> bool {
        let conf_read = self.watch.poll();
        let preset_changed = self.preset_watch.poll();
        if conf_read.is_none() && preset_changed.is_none() {
            return false;
        }
        let conf_source = self.watch.path().display().to_string();
        let (source, text) = match (conf_read, preset_changed) {
            (Some(Ok(text)), _) => (conf_source, text),
            (Some(Err(e)), None) => {
                eprintln!("lighting: {conf_source}: {e}; keeping the last values");
                return false;
            }
            (Some(Err(_)), Some(sidecar)) => (sidecar.display().to_string(), String::new()),
            (None, Some(sidecar)) => (
                sidecar.display().to_string(),
                std::fs::read_to_string(self.watch.path()).unwrap_or_default(),
            ),
            (None, None) => return false,
        };
        let file_night_brightness = crate::settings::parse_night_brightness(&text)
            .ok()
            .flatten();
        let night_brightness = if file_night_brightness != self.last_file_night_brightness {
            self.last_file_night_brightness = file_night_brightness;
            file_night_brightness.unwrap_or(lighting.night_brightness)
        } else {
            lighting.night_brightness
        };
        let presets = discover_presets(
            self.game,
            self.plugins_dir.as_deref(),
            self.config_dir.as_deref(),
            &self.active_plugins,
        );
        for d in presets.diagnostics.for_lighting() {
            eprintln!("lighting: {d}");
        }
        let lighting_text = crate::conf::table_text(&text, &["lighting"]);
        let (config, diagnostics) = LightingConfig::with_override_from_dir(
            &lighting_text,
            &source,
            self.watch.path().parent(),
        );
        if !diagnostics.is_empty() {
            for d in &diagnostics {
                eprintln!("lighting: {d}");
            }
            eprintln!("lighting: {source} not applied; keeping the last good values");
        } else {
            let config = config.with_sidecars(presets.lighting);
            let table = match self.game {
                Game::Myth2 => map_table(&config, &self.mesh_id, &self.mesh_name),
                Game::Tfl | Game::Myth3 => self.mesh_id.as_str(),
            };
            let mut new = resolve_lighting_in(self.game, self.mode, &config, &self.flags, table);
            new.point_shadows = lighting.point_shadows;
            new.set_night_brightness(night_brightness);
            let describe = |l: &MapLighting| match (l.enabled, l.sun) {
                (true, Some(s)) => format!(
                    "ambient {:?}, light intensity {}, sun elev {:.1} az {:.1} int {:.2} shadow {:.2} soft {:.2}",
                    l.ambient_tint,
                    l.light_intensity,
                    s.elevation,
                    s.azimuth,
                    s.intensity,
                    s.shadow_strength,
                    s.softness
                ),
                (true, None) => format!(
                    "ambient {:?}, light intensity {}",
                    l.ambient_tint, l.light_intensity
                ),
                (false, Some(s)) => format!(
                    "daytime sun elev {:.1} az {:.1} int {:.2} shadow {:.2} soft {:.2}",
                    s.elevation, s.azimuth, s.intensity, s.shadow_strength, s.softness
                ),
                (false, None) => "unlit".to_owned(),
            };
            if new == *lighting {
                eprintln!(
                    "lighting: {source} reloaded for {}: no change",
                    self.mesh_id
                );
            } else {
                eprintln!(
                    "lighting: {source} reloaded for {}: {} -> {}",
                    self.mesh_id,
                    describe(lighting),
                    describe(&new)
                );
            }
            *lighting = new;
        }

        let (new_proj, proj_diags) = if self.active_plugins == projectile_lighting.active_plugins()
        {
            for d in presets.diagnostics.for_projectiles() {
                eprintln!("projectile_lighting: {d}");
            }
            projectile_lighting.reload_from_user_toml_with_sidecars(
                &text,
                &source,
                presets.projectile_lighting,
                Vec::new(),
            )
        } else {
            let proj_presets = discover_presets(
                self.game,
                self.plugins_dir.as_deref(),
                self.config_dir.as_deref(),
                projectile_lighting.active_plugins(),
            );
            for d in proj_presets.diagnostics.for_projectiles() {
                eprintln!("projectile_lighting: {d}");
            }
            projectile_lighting.reload_from_user_toml_with_sidecars(
                &text,
                &source,
                proj_presets.projectile_lighting,
                Vec::new(),
            )
        };
        if !proj_diags.is_empty() {
            for d in &proj_diags {
                eprintln!("projectile_lighting: {d}");
            }
            eprintln!("projectile_lighting: {source} not applied; keeping the last good values");
            return false;
        }
        if new_proj != **projectile_lighting {
            eprintln!("projectile_lighting: {source} reloaded");
            *projectile_lighting = std::sync::Arc::new(new_proj);
            return true;
        }
        false
    }
}

pub(crate) fn flag_layer(args: &crate::args::Args) -> LightingLayer {
    LightingLayer {
        darkness: args.lighting_darkness,
        ambient_color: args.lighting_ambient_color,
        light_intensity: args.lighting_light_intensity,
        sun_softness: args.lighting_sun_softness,
        ..Default::default()
    }
}

fn map_table<'a>(config: &LightingConfig, mesh_id: &'a str, mesh_name: &'a str) -> &'a str {
    if config.has_map(mesh_id) {
        mesh_id
    } else {
        mesh_name
    }
}

pub(crate) fn resolve_lighting(
    lighting: Lighting,
    config: &LightingConfig,
    flags: &LightingLayer,
    mesh_name: &str,
) -> MapLighting {
    resolve_lighting_in(Game::Myth2, lighting, config, flags, mesh_name)
}

pub(crate) fn resolve_lighting_in(
    game: Game,
    lighting: Lighting,
    config: &LightingConfig,
    flags: &LightingLayer,
    mesh_name: &str,
) -> MapLighting {
    if lighting == Lighting::Off {
        return MapLighting::default();
    }

    let has_config = config.has_map_in(game, mesh_name);
    let has_cli_override = flags.darkness.is_some() || flags.ambient_color.is_some();
    let layer = config.resolve_layer_in(game, mesh_name, flags);
    let sun_intensity = layer.sun_intensity.unwrap_or(0.0);
    let sun_shadow_strength = layer.sun_shadow_strength.unwrap_or(0.0);
    let sun_softness = layer
        .sun_softness
        .unwrap_or(DEFAULT_SUN_SOFTNESS)
        .clamp(0.0, 3.0);
    let sun = (sun_intensity > 0.0 || sun_shadow_strength > 0.0).then(|| DirectionalSun {
        elevation: layer.sun_elevation.unwrap_or(DEFAULT_SUN_ELEVATION),
        azimuth: layer.sun_azimuth.unwrap_or(DEFAULT_SUN_AZIMUTH),
        color: layer.sun_color.unwrap_or(DEFAULT_SUN_COLOR),
        intensity: sun_intensity,
        shadow_strength: sun_shadow_strength,
        softness: sun_softness,
    });

    if !has_config && !has_cli_override {
        return MapLighting {
            sun,
            ..MapLighting::default()
        };
    }

    if !has_cli_override
        && flags.light_intensity.is_none()
        && sun.is_none()
        && layer.darkness.is_none()
        && layer.ambient_color.is_none()
        && config.map_only_has_landscape_fields_in(game, mesh_name)
    {
        return MapLighting {
            light_intensity: layer.light_intensity.unwrap_or(DEFAULT_LIGHT_INTENSITY),
            sun,
            ..MapLighting::default()
        };
    }

    let daytime_sun_only = sun.is_some()
        && (layer.darkness == Some(0.0)
            || (layer.darkness.is_none() && layer.ambient_color.is_none()));
    if daytime_sun_only {
        return MapLighting {
            light_intensity: layer.light_intensity.unwrap_or(DEFAULT_LIGHT_INTENSITY),
            sun,
            ..MapLighting::default()
        };
    }

    let darkness = layer.darkness.unwrap_or(0.4);
    let ambient_color = layer.ambient_color.unwrap_or([1.0, 1.0, 1.0]);
    let light_intensity = layer.light_intensity.unwrap_or(DEFAULT_LIGHT_INTENSITY);

    let ambient_tint = [
        ambient_color[0] * darkness,
        ambient_color[1] * darkness,
        ambient_color[2] * darkness,
    ];

    MapLighting {
        enabled: true,
        ambient_tint,
        base_ambient_tint: ambient_tint,
        night_brightness: NIGHT_BRIGHTNESS_DEFAULT,
        light_intensity,
        point_shadows: false,
        sun,
    }
}

#[cfg(test)]
pub(crate) fn resolve_ambient(
    lighting: Lighting,
    darkness: Option<f32>,
    ambient_color: Option<[f32; 3]>,
    mesh_name: &str,
) -> ([f32; 3], bool) {
    let config = LightingConfig::defaults();
    let flags = LightingLayer {
        darkness,
        ambient_color,
        ..Default::default()
    };
    let resolved = resolve_lighting(lighting, &config, &flags, mesh_name);
    (resolved.ambient_tint, resolved.enabled)
}

#[cfg(test)]
pub(crate) fn resolve_ambient_with_config(
    lighting: Lighting,
    config: &LightingConfig,
    darkness: Option<f32>,
    ambient_color: Option<[f32; 3]>,
    mesh_name: &str,
) -> ([f32; 3], bool) {
    let flags = LightingLayer {
        darkness,
        ambient_color,
        ..Default::default()
    };
    let resolved = resolve_lighting(lighting, config, &flags, mesh_name);
    (resolved.ambient_tint, resolved.enabled)
}

pub(crate) fn load_native_with_presets(
    conf: Option<&Path>,
    headless: bool,
    presets: &PluginPresets,
) -> (LightingConfig, Option<PathBuf>, Vec<Diagnostic>) {
    let conf_path = crate::conf::to_read(conf, headless);
    let base_dir = conf_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let (config, used_path, diags) = crate::conf::load_table(
        conf_path,
        &["lighting"],
        LightingConfig::defaults,
        |text, source| LightingConfig::with_override_from_dir(text, source, base_dir.as_deref()),
    );
    (
        config.with_sidecars(presets.lighting.clone()),
        used_path,
        diags,
    )
}

pub(crate) fn extract_torch_lights_into(
    shadows: &[ObjectShadow],
    sim: &Simulation,
    frame: WorldFrame,
    out: &mut Vec<PointLight>,
) {
    extract_torch_lights_with(shadows, frame, |x, y| sim.mesh_height_at(x, y), out);
}

fn extract_torch_lights_with(
    shadows: &[ObjectShadow],
    frame: WorldFrame,
    height_at: impl Fn(i32, i32) -> i32,
    out: &mut Vec<PointLight>,
) {
    for shadow in shadows {
        if shadow.overlay().mode == OverlayMode::Lighten {
            let (ox, oy) = shadow.origin();
            let world_z = height_at(ox, oy) + 512;
            out.push(torch_light(frame, [ox, oy, world_z]));
        }
    }
}

pub(crate) fn extract_static_torch_lights(
    static_shadows: &[ObjectShadow],
    sim: &Simulation,
    mesh_tag: &MeshTag,
) -> Vec<PointLight> {
    let mut lights: Vec<PointLight> = Vec::new();
    let frame = WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height);
    extract_torch_lights_into(static_shadows, sim, frame, &mut lights);
    lights
}

pub(crate) const FIRE_LIGHT_RADIUS: f32 = 12.5;
pub(crate) const FLAMING_PROJECTILE_FLAG: u32 = 0x1_0000;
const AIRBORNE_FIRE_INTENSITY_MULT: f32 = 2.2;
const LIGHTNING_SPARK_LIGHT_RADIUS: f32 = 4.0;
const LIGHTNING_SPARK_LIGHT_INTENSITY_MULT: f32 = 0.30;
const LIGHTNING_SPARK_DEDUP_RADIUS_SQ: f32 = 3.0 * 3.0;

pub(crate) fn fire_light_at(world_pos: [f32; 3], light_intensity: f32) -> PointLight {
    PointLight {
        pos: [world_pos[0], world_pos[1], world_pos[2], FIRE_LIGHT_RADIUS],
        color: [1.0, 0.55, 0.15, light_intensity],
    }
}

pub(crate) fn fire_light(frame: WorldFrame, engine: [i32; 3], light_intensity: f32) -> PointLight {
    let world_pos = frame.from_engine(engine.map(|c| c as f32));
    fire_light_at(world_pos, light_intensity)
}

pub(crate) fn collect_configured_projectile_lights(
    sim: &Simulation,
    objects: &[crate::object_sprites::DrawnObject],
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    config: &ProjectileLightingConfig,
) -> Vec<PointLight> {
    let in_flight = sim.projectiles_in_flight();
    configured_projectile_lights_from(
        &in_flight,
        |def| {
            sim.combat
                .definitions
                .projectiles
                .get(&def)
                .or_else(|| sim.engine.catalog.projectiles.get(&def))
                .is_some_and(|d| d.flags & FLAMING_PROJECTILE_FLAG != 0)
        },
        objects,
        frame,
        scale,
        time_seconds,
        config,
    )
}

pub(crate) fn configured_projectile_lights_from(
    projectiles: &[mandrake_sim::ProjectileView],
    is_flaming: impl Fn(mandrake_common::FourCC) -> bool,
    objects: &[crate::object_sprites::DrawnObject],
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    config: &ProjectileLightingConfig,
) -> Vec<PointLight> {
    let mut lights: Vec<PointLight> = Vec::new();
    if projectiles.is_empty() {
        return lights;
    }
    let mut proj_objects: std::collections::HashMap<i32, (bool, [f32; 3])> =
        std::collections::HashMap::new();
    for o in objects {
        if o.kind == crate::object_sprites::ObjectKind::Projectile {
            proj_objects
                .entry(o.object)
                .or_insert((o.hidden, o.position));
        }
    }
    for p in projectiles {
        if p.hidden {
            continue;
        }
        let pos = match proj_objects.get(&p.object) {
            Some(&(true, _)) => continue,
            Some(&(false, pos)) => pos,
            None => frame.from_engine(p.world.map(|c| c as f32)),
        };
        let emitted = match config.resolve_projectile(Game::Myth2, p.definition) {
            ProjectileLightResolution::Disabled | ProjectileLightResolution::Configured(None) => {
                None
            }
            ProjectileLightResolution::Configured(Some(spec)) => {
                let base_intensity = scale.projectile_intensity(&spec);
                if base_intensity == 0.0 {
                    None
                } else {
                    let flick = if spec.flicker > 0.0 {
                        let phase = crate::fire_fx::hash_f32(p.id) * core::f32::consts::TAU;
                        crate::fire_fx::flicker_factor(time_seconds, phase, spec.flicker).max(0.25)
                    } else {
                        1.0
                    };
                    Some(PointLight {
                        pos: [pos[0], pos[1], pos[2], scale.radius(spec.radius)],
                        color: [
                            spec.color[0],
                            spec.color[1],
                            spec.color[2],
                            base_intensity * flick,
                        ],
                    })
                }
            }
            ProjectileLightResolution::Heuristic => match scale {
                LightScaleMode::Night(_) if is_flaming(p.definition) => {
                    let intensity = scale.heuristic_intensity(AIRBORNE_FIRE_INTENSITY_MULT);
                    Some(fire_light_at(pos, intensity))
                }
                LightScaleMode::Night(_)
                | LightScaleMode::Daytime
                | LightScaleMode::Blended { .. } => None,
            },
        };
        if let Some(light) = emitted {
            if let Some(existing) = lights.iter_mut().find(|other| {
                let dx = other.pos[0] - light.pos[0];
                let dy = other.pos[1] - light.pos[1];
                let dz = other.pos[2] - light.pos[2];
                dx * dx + dy * dy + dz * dz <= 3.0 * 3.0 && other.color[3] * light.color[3] > 0.0
            }) {
                if light.color[3].abs() > existing.color[3].abs() {
                    *existing = light;
                }
            } else {
                lights.push(light);
            }
        }
    }
    lights
}

#[cfg(test)]
fn flaming_projectile_lights_from(
    projectiles: &[mandrake_sim::ProjectileView],
    is_flaming: impl Fn(mandrake_common::FourCC) -> bool,
    objects: &[crate::object_sprites::DrawnObject],
    frame: WorldFrame,
    light_intensity: f32,
) -> Vec<PointLight> {
    configured_projectile_lights_from(
        projectiles,
        is_flaming,
        objects,
        frame,
        LightScaleMode::Night(light_intensity),
        0.0,
        &ProjectileLightingConfig::defaults(),
    )
}

struct LightningBoltGeometry {
    origin: [i32; 3],
    mid1: [i32; 3],
    mid2: [i32; 3],
    end: [i32; 3],
    tip: [i32; 3],
    state: i16,
    state_ticks: i32,
    fade_ticks: i32,
    seed: u32,
}

fn emit_lightning_bolt_lights(
    bolt: LightningBoltGeometry,
    spec: LightningLightSpec,
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    out: &mut Vec<PointLight>,
) {
    let fade = if bolt.state == 2 {
        let denom = bolt.fade_ticks.max(1) as f32 + 1.0;
        (1.0 - (bolt.state_ticks.max(0) as f32) / denom).clamp(0.10, 1.0)
    } else {
        1.0
    };
    let flick = if spec.flicker > 0.0 {
        let phase = crate::fire_fx::hash_f32(bolt.seed) * core::f32::consts::TAU;
        crate::fire_fx::flicker_factor(time_seconds, phase, spec.flicker).max(0.25)
    } else {
        1.0
    };
    let intensity = scale.lightning_intensity(&spec) * fade * flick;
    if intensity == 0.0 {
        return;
    }
    let tip = frame.from_engine(bolt.tip.map(|c| c as f32));
    out.push(PointLight {
        pos: [tip[0], tip[1], tip[2], scale.radius(spec.radius)],
        color: [spec.color[0], spec.color[1], spec.color[2], intensity],
    });
    let mid_engine = if bolt.state == 0 {
        std::array::from_fn(|i| ((i64::from(bolt.origin[i]) + i64::from(bolt.tip[i])) / 2) as f32)
    } else {
        std::array::from_fn(|i| {
            ((i64::from(bolt.origin[i])
                + i64::from(bolt.mid1[i])
                + i64::from(bolt.mid2[i])
                + i64::from(bolt.end[i]))
                / 4) as f32
        })
    };
    let mid = frame.from_engine(mid_engine);
    let dx = tip[0] - mid[0];
    let dy = tip[1] - mid[1];
    let dz = tip[2] - mid[2];
    if dx * dx + dy * dy + dz * dz >= 1.5 * 1.5 {
        out.push(PointLight {
            pos: [mid[0], mid[1], mid[2], scale.radius(spec.radius * 0.90)],
            color: [
                spec.color[0],
                spec.color[1],
                spec.color[2],
                intensity * 0.85,
            ],
        });
    }
}

pub(crate) fn collect_lightning_lights(
    sim: &Simulation,
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    config: &ProjectileLightingConfig,
) -> Vec<PointLight> {
    lightning_lights_from(
        &sim.engine.lightning.records,
        |tag| {
            sim.engine
                .catalog
                .lightnings
                .get(&tag)
                .map_or(8, |d| d.state_2_ticks)
        },
        frame,
        scale,
        time_seconds,
        config,
    )
}

pub(crate) fn lightning_lights_from(
    records: &[mandrake_sim::lightning::LightningRecord],
    fade_ticks_for: impl Fn(mandrake_common::FourCC) -> i32,
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    config: &ProjectileLightingConfig,
) -> Vec<PointLight> {
    let mut lights: Vec<PointLight> = Vec::new();
    for r in records {
        if r.segments <= 0 {
            continue;
        }
        let Some(spec) = config.resolve_lightning(Game::Myth2, r.system) else {
            continue;
        };
        let tip = if r.state == 0 { r.head } else { r.end };
        let seed = ((r.index as u32) << 16) ^ (r.identifier as u32 & 0xffff);
        emit_lightning_bolt_lights(
            LightningBoltGeometry {
                origin: r.origin,
                mid1: r.mid1,
                mid2: r.mid2,
                end: r.end,
                tip,
                state: r.state,
                state_ticks: r.state_ticks,
                fade_ticks: fade_ticks_for(r.system),
                seed,
            },
            spec,
            frame,
            scale,
            time_seconds,
            &mut lights,
        );
    }
    lights
}

pub(crate) fn tfl_lightning_lights_from<'a>(
    bolts: impl IntoIterator<Item = &'a mandrake_tfl_sim::lightning::TflLightning>,
    fade_ticks_for: impl Fn(mandrake_common::FourCC) -> i32,
    frame: WorldFrame,
    scale: LightScaleMode,
    time_seconds: f32,
    config: &ProjectileLightingConfig,
) -> Vec<PointLight> {
    let mut lights: Vec<PointLight> = Vec::new();
    for b in bolts {
        if b.identifier == 0 || b.length <= 0 {
            continue;
        }
        let Some(spec) = config.resolve_lightning(Game::Tfl, b.definition) else {
            continue;
        };
        let tip = if b.state == 0 { b.tip } else { b.end };
        let seed = (b.identifier as u32) ^ u32::from_be_bytes(b.definition.0);
        emit_lightning_bolt_lights(
            LightningBoltGeometry {
                origin: b.start,
                mid1: b.control[0],
                mid2: b.control[1],
                end: b.end,
                tip,
                state: b.state,
                state_ticks: b.state_ticks,
                fade_ticks: fade_ticks_for(b.definition),
                seed,
            },
            spec,
            frame,
            scale,
            time_seconds,
            &mut lights,
        );
    }
    lights
}

fn torch_light(frame: WorldFrame, engine: [i32; 3]) -> PointLight {
    let world_pos = frame.from_engine(engine.map(|c| c as f32));
    PointLight {
        pos: [world_pos[0], world_pos[1], world_pos[2], 10.5],
        color: [1.0, 0.65, 0.2, 1.35],
    }
}

pub(crate) fn collect_scene_lights(
    projectile_surfaces: &[crate::projectile_local::LocalSurface],
    sprite_mgr: &ClientSpriteManager,
    mesh_tag: &MeshTag,
    focus: [f32; 3],
    static_lights: &[PointLight],
    light_intensity: f32,
    projectile_config: Option<&ProjectileLightingConfig>,
) -> Vec<PointLight> {
    scene_lights_with_config(
        projectile_surfaces,
        &sprite_mgr.local_projectile_sprites,
        WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height),
        focus,
        static_lights,
        light_intensity,
        Game::Myth2,
        projectile_config,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn scene_lights_with_config(
    projectile_surfaces: &[crate::projectile_local::LocalSurface],
    sprites: &crate::projectile_local::LocalSprites,
    frame: WorldFrame,
    focus: [f32; 3],
    static_lights: &[PointLight],
    light_intensity: f32,
    game: Game,
    projectile_config: Option<&ProjectileLightingConfig>,
) -> Vec<PointLight> {
    let mut lights: Vec<PointLight> =
        Vec::with_capacity(projectile_surfaces.len() + static_lights.len());

    for s in projectile_surfaces {
        if s.reflection.is_some() || s.media_surface {
            continue;
        }
        if projectile_config.is_some_and(|c| c.is_projectile_disabled(game, s.collection_reference))
        {
            continue;
        }
        let has_light_overlay = usize::try_from(s.frame)
            .ok()
            .is_some_and(|f| sprites.is_lighten_overlay(&(s.collection_reference, s.sequence), f));

        let kind = crate::fire_fx::classify_local_surface(
            s.collection_reference,
            s.sequence,
            has_light_overlay,
        );
        if kind == crate::fire_fx::FireKind::Smoke {
            continue;
        }
        if kind == crate::fire_fx::FireKind::LightningGlow {
            if has_light_overlay {
                let world_pos = frame.from_engine(s.world.map(|c| c as f32));
                let already_covered = lights.iter().any(|other| {
                    let dx = other.pos[0] - world_pos[0];
                    let dy = other.pos[1] - world_pos[1];
                    let dz = other.pos[2] - world_pos[2];
                    dx * dx + dy * dy + dz * dz <= LIGHTNING_SPARK_DEDUP_RADIUS_SQ
                });
                if !already_covered {
                    let color = projectiles::DEFAULT_LIGHTNING_COLOR;
                    lights.push(PointLight {
                        pos: [
                            world_pos[0],
                            world_pos[1],
                            world_pos[2],
                            LIGHTNING_SPARK_LIGHT_RADIUS,
                        ],
                        color: [
                            color[0],
                            color[1],
                            color[2],
                            light_intensity * LIGHTNING_SPARK_LIGHT_INTENSITY_MULT,
                        ],
                    });
                }
            }
            continue;
        }

        let fourcc_bytes = s.collection_reference.0;
        let is_fire_tag = fourcc_bytes.starts_with(b"dw")
            || fourcc_bytes.starts_with(b"fire")
            || fourcc_bytes.starts_with(b"fb")
            || fourcc_bytes.starts_with(b"ex");

        if has_light_overlay || is_fire_tag {
            lights.push(fire_light(frame, s.world, light_intensity));
        }
    }

    lights.extend_from_slice(static_lights);

    lights.sort_by(|a, b| {
        let da = (a.pos[0] - focus[0]).powi(2)
            + (a.pos[1] - focus[1]).powi(2)
            + (a.pos[2] - focus[2]).powi(2);
        let db = (b.pos[0] - focus[0]).powi(2)
            + (b.pos[1] - focus[1]).powi(2)
            + (b.pos[2] - focus[2]).powi(2);
        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
    });

    lights.truncate(MAX_ACTIVE_LIGHTS);
    lights
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tfl_reload_reads_tfls_tables() {
        let dir = std::env::temp_dir().join(format!("m2-lighting-tfl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mandrake.toml");
        std::fs::write(&path, "[lighting.map.00tm]\ndarkness = 0.5\n").unwrap();
        let args = <crate::args::Args as clap::Parser>::parse_from([
            "mandrake",
            "--conf",
            path.to_str().unwrap(),
        ]);
        let mut reload = LightingReload::for_tfl(&args, "00tm").unwrap();
        let mut lighting = MapLighting::default();
        let settle = |reload: &mut LightingReload, lighting: &mut MapLighting| {
            for _ in 0..3 {
                std::thread::sleep(crate::config_watch::INTERVAL);
                reload.poll(lighting);
            }
        };
        std::fs::write(&path, "[lighting.map.00tm]\ndarkness = 0.6\n").unwrap();
        settle(&mut reload, &mut lighting);
        assert!(!lighting.enabled, "Myth II's 00tm lit TFL's");
        std::fs::write(
            &path,
            "[lighting.map.00tm]\ndarkness = 0.6\n[lighting.tfl.map.00tm]\ndarkness = 0.5\nambient_color = [1, 0.5, 0.25]\n",
        )
        .unwrap();
        settle(&mut reload, &mut lighting);
        assert!(lighting.enabled);
        assert_eq!(lighting.ambient_tint, [0.5, 0.25, 0.125]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_ambient_respects_lighting_mode() {
        let (amb, enabled) = resolve_ambient(Lighting::Off, Some(0.4), None, "cr01");
        assert!(!enabled);
        assert_eq!(amb, [1.0, 1.0, 1.0]);

        let (amb, enabled) = resolve_ambient(Lighting::On, None, None, "cr01");
        assert!(enabled);
        assert_eq!(amb, [0.50 * 0.65, 0.58 * 0.65, 0.74 * 0.65]);

        let (amb, enabled) = resolve_ambient(Lighting::On, Some(0.4), None, "cr01");
        assert!(enabled);
        assert_eq!(amb, [0.50 * 0.4, 0.58 * 0.4, 0.74 * 0.4]);

        let (amb, enabled) = resolve_ambient(Lighting::On, None, None, "00tm");
        assert!(!enabled);
        assert_eq!(amb, [1.0, 1.0, 1.0]);

        let (amb, enabled) = resolve_ambient(Lighting::On, Some(0.3), None, "00tm");
        assert!(enabled);
        assert_eq!(amb, [0.3, 0.3, 0.3]);

        let (amb, enabled) =
            resolve_ambient(Lighting::On, Some(0.5), Some([0.2, 0.4, 0.6]), "other");
        assert!(enabled);
        assert_eq!(amb, [0.1, 0.2, 0.3]);
    }

    #[test]
    fn user_config_override_enables_new_map() {
        let user_toml = r#"
[map.00tm]
darkness = 0.5
ambient_color = [0.1, 0.2, 0.3]
light_intensity = 2.0
"#;
        let (config, diags) = LightingConfig::with_override(user_toml, "test.toml");
        assert_eq!(diags, []);
        assert!(config.has_map("00tm"));

        let (amb, enabled) = resolve_ambient_with_config(Lighting::On, &config, None, None, "00tm");
        assert!(enabled);
        assert_eq!(amb, [0.05, 0.1, 0.15]);

        let resolved = resolve_lighting(Lighting::On, &config, &LightingLayer::default(), "00tm");
        assert_eq!(resolved.light_intensity, 2.0);
    }

    #[test]
    fn default_light_intensity_value() {
        assert_eq!(DEFAULT_LIGHT_INTENSITY, 1.125);
    }

    #[test]
    fn max_active_lights_cap() {
        assert_eq!(MAX_ACTIVE_LIGHTS, mandrake_render::MAX_LIGHTS);
        assert_eq!(MAX_ACTIVE_LIGHTS, 16);
    }

    #[test]
    fn extract_torch_lights_uses_origin_and_filters_lighten() {
        use crate::unit_anim::ShadowSprite;
        use std::sync::Arc;

        let frame = WorldFrame::new(64, 64);
        let lighten_sprite = ShadowSprite {
            flags: 1,
            offset_x: 40 << 16,
            offset_y: 28 << 16,
            width: 80,
            height: 56,
            pixels: Arc::from([255u8; 4]),
        };
        let darken_sprite = ShadowSprite {
            flags: 0,
            offset_x: 16 << 16,
            offset_y: 16 << 16,
            width: 32,
            height: 32,
            pixels: Arc::from([255u8; 4]),
        };
        let shadows = vec![
            ObjectShadow::at((10_240, 15_360), 0x8000, &lighten_sprite),
            ObjectShadow::at((20_480, 25_600), 0x8000, &darken_sprite),
        ];

        let mut lights: Vec<PointLight> = Vec::new();
        extract_torch_lights_with(
            &shadows,
            frame,
            |x, y| {
                assert_eq!((x, y), (10_240, 15_360));
                1024
            },
            &mut lights,
        );

        assert_eq!(lights.len(), 1);
        let expected = frame.from_engine([10_240.0, 15_360.0, 1536.0]);
        assert_eq!(
            [lights[0].pos[0], lights[0].pos[1], lights[0].pos[2]],
            expected
        );
        assert_eq!(lights[0].pos[3], 10.5);
        assert_eq!(lights[0].color[3], 1.35);
    }

    #[test]
    fn toml_syntax_error_reported() {
        let (config, diags) = LightingConfig::with_override("[map\n", "test.toml");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("TOML syntax error"), "{diags:?}");
        assert_eq!(config, LightingConfig::defaults());
    }

    fn test_mesh(tag: &[u8; 4]) -> MeshTag {
        let id = mandrake_common::FourCC::new(*tag);
        MeshTag {
            mesh_id: id,
            landscape_tag: id,
            media_tag: mandrake_common::FourCC::new(*b"    "),
            submesh_w: 1,
            submesh_h: 1,
            cell_width: 8,
            cell_height: 8,
            total_cells: 64,
            mesh_offset: 0,
            mesh_size: 0,
            cells: Vec::new(),
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: Default::default(),
            reverb: None,
        }
    }

    #[test]
    fn point_shadows_toggle_policy_windowed_vs_headless() {
        use clap::Parser;

        let cr01 = test_mesh(b"cr01");
        let day = test_mesh(b"00tm");

        let default_args = crate::args::Args::parse_from(["mandrake"]);
        let on_args = crate::args::Args::parse_from(["mandrake", "--lighting", "on"]);
        let off_args = crate::args::Args::parse_from(["mandrake", "--lighting", "off"]);

        let win_default_night = MapLighting::at_map_load(&default_args, &cr01, "Salvation");
        assert!(win_default_night.enabled);
        assert!(win_default_night.point_shadows);

        let win_default_day = MapLighting::at_map_load(&default_args, &day, "Down a Broken Path");
        assert!(!win_default_day.enabled);
        assert!(win_default_day.point_shadows);

        let win_off_night = MapLighting::at_map_load(&off_args, &cr01, "Salvation");
        assert!(!win_off_night.enabled);
        assert!(!win_off_night.point_shadows);

        let win_off_day = MapLighting::at_map_load(&off_args, &day, "Down a Broken Path");
        assert!(!win_off_day.enabled);
        assert!(!win_off_day.point_shadows);

        let hl_default_night = MapLighting::at_map_load_headless(&default_args, &cr01, "Salvation");
        assert!(hl_default_night.enabled);
        assert!(!hl_default_night.point_shadows);

        let hl_on_night = MapLighting::at_map_load_headless(&on_args, &cr01, "Salvation");
        assert!(hl_on_night.enabled);
        assert!(hl_on_night.point_shadows);

        let hl_on_day = MapLighting::at_map_load_headless(&on_args, &day, "Down a Broken Path");
        assert!(!hl_on_day.enabled);
        assert!(hl_on_day.point_shadows);

        let hl_off_night = MapLighting::at_map_load_headless(&off_args, &cr01, "Salvation");
        assert!(!hl_off_night.enabled);
        assert!(!hl_off_night.point_shadows);
    }

    #[test]
    fn fire_light_uses_expanded_arc_radius() {
        let frame = WorldFrame::new(64, 64);
        let light = fire_light(frame, [5120, 5120, 2048], 0.8);
        assert_eq!(light.pos[3], 12.5);
        assert_eq!(light.color, [1.0, 0.55, 0.15, 0.8]);
    }

    #[test]
    fn flaming_projectile_lights_from_filters_hidden_and_unlit_and_uses_interpolated_pos() {
        use mandrake_common::FourCC;

        let dwbl = FourCC(*b"dwbl");
        let dwbu = FourCC(*b"dwbu");
        let make_view = |def: FourCC, object: i32, hidden: bool| mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id: object as u32,
            record: object,
            object,
            definition: def,
            owner: 0,
            target: None,
            world: [5120, 5120, 2560],
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [10, 0, 5],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: FourCC(*b"dwm2"),
            sequence: 22,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };

        let views = [
            make_view(dwbl, 10, false),
            make_view(dwbl, 11, true),
            make_view(dwbu, 12, false),
        ];
        let interp_pos = [12.25, 5.5, 13.75];
        let objects = [crate::object_sprites::DrawnObject {
            kind: crate::object_sprites::ObjectKind::Projectile,
            object: 10,
            world: [5120, 5120, 2560],
            position: interp_pos,
            velocity: [10, 0, 5],
            facing: 0,
            collection: FourCC(*b"dwm2"),
            sequence: 22,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            player: -1,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
            monster: None,
        }];

        let frame = WorldFrame::new(64, 64);
        let lights = flaming_projectile_lights_from(&views, |d| d == dwbl, &objects, frame, 0.65);
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].pos, [12.25, 5.5, 13.75, FIRE_LIGHT_RADIUS]);
        assert!(lights[0].color[3] > 0.65);
    }

    #[test]
    fn configured_projectile_lights_fireball_and_disabled_suppression() {
        use mandrake_common::FourCC;

        let make_view = |def: FourCC, object: i32| mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id: object as u32,
            record: object,
            object,
            definition: def,
            owner: 0,
            target: None,
            world: [5120, 5120, 2560],
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [10, 0, 5],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: FourCC(*b"ma02"),
            sequence: 10,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };

        let frame = WorldFrame::new(64, 64);
        let default_cfg = ProjectileLightingConfig::defaults();
        let views = [make_view(FourCC(*b"maeb"), 1)];
        let lights = configured_projectile_lights_from(
            &views,
            |_| false,
            &[],
            frame,
            LightScaleMode::Night(0.8),
            0.0,
            &default_cfg,
        );
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].pos[3], 14.0);
        assert!(lights[0].color[0] > lights[0].color[2]);

        let (disabled_cfg, diags) =
            ProjectileLightingConfig::with_override("[proj.dwbl]\nenabled = false\n", "test.toml");
        assert_eq!(diags, []);
        let views = [make_view(FourCC(*b"dwbl"), 2)];
        let suppressed = configured_projectile_lights_from(
            &views,
            |_| true,
            &[],
            frame,
            LightScaleMode::Night(0.8),
            0.0,
            &disabled_cfg,
        );
        assert!(suppressed.is_empty());
    }

    #[test]
    fn fetch_lightning_sparks_emit_subtle_electric_light_not_fire_floodlight() {
        use mandrake_common::FourCC;

        let view = mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id: 977,
            record: 977,
            object: 977,
            definition: FourCC(*b"feep"),
            owner: 0,
            target: None,
            world: [34000, 42000, -2200],
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [10, 0, 5],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: FourCC(*b"ligh"),
            sequence: 3,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };
        let frame = WorldFrame::new(128, 128);
        let cfg = ProjectileLightingConfig::defaults();
        let lights = configured_projectile_lights_from(
            &[view],
            |d| d == FourCC(*b"feep"),
            &[],
            frame,
            LightScaleMode::Night(0.90),
            0.0,
            &cfg,
        );
        assert_eq!(lights.len(), 1);
        assert!(lights[0].pos[3] <= 4.0, "radius was {}", lights[0].pos[3]);
        assert!(lights[0].pos[3] < FIRE_LIGHT_RADIUS * 0.5);
        assert!(
            lights[0].color[2] > lights[0].color[0],
            "expected electric blue-white color, got {:?}",
            lights[0].color
        );
        assert!(
            lights[0].color[3] < 0.5,
            "expected subtle intensity, got {}",
            lights[0].color[3]
        );
    }

    #[test]
    fn myth2_and_tfl_lightning_emit_blue_white_tip_and_mid_lights_and_fade() {
        use mandrake_common::FourCC;

        let frame = WorldFrame::new(64, 64);
        let cfg = ProjectileLightingConfig::defaults();

        let make_m2 = |state: i16, state_ticks: i32, segments: i16| {
            mandrake_sim::lightning::LightningRecord {
                index: 1,
                identifier: 0x1001,
                system: FourCC(*b"feli"),
                source: (0, 0),
                target: (1, 1),
                origin: [2048, 2048, 512],
                end: [10240, 2048, 512],
                mid1: [4608, 2560, 1024],
                mid2: [7680, 1536, 1024],
                last: [6144, 2048, 768],
                ticks: 3,
                state_ticks,
                travel_ticks: 6,
                segments,
                state,
                head: [6144, 2048, 768],
            }
        };

        let traveling = lightning_lights_from(
            &[make_m2(0, 1, 8)],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(traveling.len(), 2);
        assert!(traveling[0].color[2] > traveling[0].color[0]);
        let expected_head = frame.from_engine([6144.0, 2048.0, 768.0]);
        assert_eq!(
            [
                traveling[0].pos[0],
                traveling[0].pos[1],
                traveling[0].pos[2]
            ],
            expected_head
        );

        let arrived = lightning_lights_from(
            &[make_m2(1, 0, 8)],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        let expected_end = frame.from_engine([10240.0, 2048.0, 512.0]);
        assert_eq!(
            [arrived[0].pos[0], arrived[0].pos[1], arrived[0].pos[2]],
            expected_end
        );

        let fading = lightning_lights_from(
            &[make_m2(2, 6, 8)],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert!(fading[0].color[3] < arrived[0].color[3]);

        let inactive = lightning_lights_from(
            &[make_m2(0, 0, 0)],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert!(inactive.is_empty());

        let (off_cfg, _) =
            ProjectileLightingConfig::with_override("[ligh.feli]\nenabled = false\n", "t.toml");
        assert!(
            lightning_lights_from(
                &[make_m2(1, 0, 8)],
                |_| 8,
                frame,
                LightScaleMode::Night(1.0),
                0.0,
                &off_cfg,
            )
            .is_empty()
        );

        let make_tfl = |def: &[u8; 4], state: i16, state_ticks: i32| {
            mandrake_tfl_sim::lightning::TflLightning {
                identifier: 7,
                definition: FourCC(*def),
                source: 0,
                source_id: 1,
                target: 2,
                target_id: 3,
                start: [2048, 2048, 512],
                end: [10240, 2048, 512],
                control: [[4608, 2560, 1024], [7680, 1536, 1024]],
                last: [6144, 2048, 768],
                age: 4,
                state_ticks,
                duration: 6,
                length: 16,
                state,
                tip: [6144, 2048, 768],
            }
        };

        let tfl_bolt = make_tfl(b"weba", 1, 0);
        let tfl_lights = tfl_lightning_lights_from(
            [&tfl_bolt],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(tfl_lights.len(), 2);
        assert!(tfl_lights[0].color[2] > tfl_lights[0].color[0]);

        let tfl_fade = make_tfl(b"weba", 2, 6);
        let tfl_fading = tfl_lightning_lights_from(
            [&tfl_fade],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert!(tfl_fading[0].color[3] < tfl_lights[0].color[3]);
    }

    #[test]
    fn night_brightness_math_clamping_zero_drift_and_unlit_maps() {
        let cr01 = resolve_lighting(
            Lighting::On,
            &LightingConfig::defaults(),
            &LightingLayer::default(),
            "cr01",
        );
        assert!(cr01.enabled);
        let base = cr01.base_ambient_tint;
        assert_eq!(cr01.ambient_tint, base);
        assert_eq!(apply_night_brightness(base, 0), base);

        let lift50 = apply_night_brightness(base, 50);
        for c in 0..3 {
            let expected = base[c] + (1.0 - base[c]) * (0.5 * 0.75);
            assert!((lift50[c] - expected).abs() < 1e-6);
        }
        assert!(lift50[2] > lift50[1] && lift50[1] > lift50[0]);

        let lift100 = apply_night_brightness(base, 100);
        for c in 0..3 {
            let expected = base[c] + (1.0 - base[c]) * 0.75;
            assert!((lift100[c] - expected).abs() < 1e-6);
        }

        let dark50 = apply_night_brightness(base, -50);
        for c in 0..3 {
            let expected = base[c] * (1.0 - 0.5 * 0.8);
            assert!((dark50[c] - expected).abs() < 1e-6);
        }

        let mut ml = cr01;
        for _ in 0..20 {
            ml.step_night_brightness(NIGHT_BRIGHTNESS_STEP);
        }
        assert_eq!(ml.night_brightness, NIGHT_BRIGHTNESS_MAX);
        assert_eq!(ml.ambient_tint, lift100);
        for _ in 0..30 {
            ml.step_night_brightness(-NIGHT_BRIGHTNESS_STEP);
        }
        assert_eq!(ml.night_brightness, NIGHT_BRIGHTNESS_MIN);
        assert_eq!(ml.ambient_tint, dark50);
        for _ in 0..5 {
            ml.step_night_brightness(NIGHT_BRIGHTNESS_STEP);
        }
        assert_eq!(ml.night_brightness, 0);
        assert_eq!(ml.ambient_tint, base);

        let mut day = resolve_lighting(
            Lighting::On,
            &LightingConfig::defaults(),
            &LightingLayer::default(),
            "00tm",
        );
        assert!(!day.enabled);
        assert_eq!(day.step_night_brightness(20), 20);
        assert_eq!(day.ambient_tint, [1.0, 1.0, 1.0]);
        assert_eq!(
            night_brightness_hud_message(20, true),
            "Night Brightness: +20%"
        );
        assert_eq!(
            night_brightness_hud_message(0, true),
            "Night Brightness: 0% (Default)"
        );
        assert_eq!(
            night_brightness_hud_message(-10, true),
            "Night Brightness: -10%"
        );
        assert_eq!(
            night_brightness_hud_message(20, false),
            "Night Brightness: +20% (night maps)"
        );
    }

    #[test]
    fn daytime_scale_mode_applies_bounce_scale_and_daytime_intensity_override() {
        use mandrake_common::FourCC;

        let frame = WorldFrame::new(64, 64);
        let toml = r#"
[proj.maeb]
flicker = 0.0

[proj.cust]
color = [0.3, 0.7, 1.0]
radius = 12.0
intensity = 2.0
daytime_intensity = 1.6
flicker = 0.0

[proj.nody]
color = [1.0, 0.5, 0.1]
radius = 12.0
intensity = 2.0
daytime_intensity = 0.0
flicker = 0.0

[ligh.feli]
flicker = 0.0

[ligh.fe2l]
daytime_intensity = 1.4
flicker = 0.0

[tfl.ligh.weba]
flicker = 0.0

[tfl.ligh.wewb]
daytime_intensity = 0.0
flicker = 0.0
"#;
        let (cfg, diags) = ProjectileLightingConfig::with_override(toml, "day.toml");
        assert_eq!(diags, []);

        let make_view = |def: FourCC, id: u32| mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id,
            record: id as i32,
            object: id as i32,
            definition: def,
            owner: 0,
            target: None,
            world: [4096, 4096, 512],
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [128, 0, 0],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: FourCC(*b"ma02"),
            sequence: 10,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };

        let maeb_day = configured_projectile_lights_from(
            &[make_view(FourCC(*b"maeb"), 1)],
            |_| false,
            &[],
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(maeb_day.len(), 1);
        assert!((maeb_day[0].color[3] - 2.5 * DAYTIME_BOUNCE_SCALE).abs() < 1e-5);

        let cust_day = configured_projectile_lights_from(
            &[make_view(FourCC(*b"cust"), 2)],
            |_| false,
            &[],
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(cust_day.len(), 1);
        assert!((cust_day[0].color[3] - 1.6).abs() < 1e-5);

        let nody_day = configured_projectile_lights_from(
            &[make_view(FourCC(*b"nody"), 3)],
            |_| false,
            &[],
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert!(nody_day.is_empty());
        let nody_night = configured_projectile_lights_from(
            &[make_view(FourCC(*b"nody"), 3)],
            |_| false,
            &[],
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(nody_night.len(), 1);
        assert!((nody_night[0].color[3] - 2.0).abs() < 1e-5);

        let make_m2_bolt = |system: FourCC| mandrake_sim::lightning::LightningRecord {
            index: 1,
            identifier: 0x1001,
            system,
            source: (0, 0),
            target: (1, 1),
            origin: [2048, 2048, 512],
            end: [10240, 2048, 512],
            mid1: [4608, 2560, 1024],
            mid2: [7680, 1536, 1024],
            last: [6144, 2048, 768],
            ticks: 3,
            state_ticks: 0,
            travel_ticks: 6,
            segments: 8,
            state: 1,
            head: [6144, 2048, 768],
        };

        let feli_day = lightning_lights_from(
            &[make_m2_bolt(FourCC(*b"feli"))],
            |_| 8,
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(feli_day.len(), 2);
        assert!((feli_day[0].color[3] - 2.0 * DAYTIME_BOUNCE_SCALE).abs() < 1e-5);

        let fe2l_day = lightning_lights_from(
            &[make_m2_bolt(FourCC(*b"fe2l"))],
            |_| 8,
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(fe2l_day.len(), 2);
        assert!((fe2l_day[0].color[3] - 1.4).abs() < 1e-5);

        let make_tfl_bolt = |def: &[u8; 4]| mandrake_tfl_sim::lightning::TflLightning {
            identifier: 7,
            definition: FourCC(*def),
            source: 0,
            source_id: 1,
            target: 2,
            target_id: 3,
            start: [2048, 2048, 512],
            end: [10240, 2048, 512],
            control: [[4608, 2560, 1024], [7680, 1536, 1024]],
            last: [6144, 2048, 768],
            age: 4,
            state_ticks: 0,
            duration: 6,
            length: 16,
            state: 1,
            tip: [6144, 2048, 768],
        };

        let weba = make_tfl_bolt(b"weba");
        let weba_day =
            tfl_lightning_lights_from([&weba], |_| 8, frame, LightScaleMode::Daytime, 0.0, &cfg);
        assert_eq!(weba_day.len(), 2);
        assert!((weba_day[0].color[3] - 2.0 * DAYTIME_BOUNCE_SCALE).abs() < 1e-5);

        let wewb = make_tfl_bolt(b"wewb");
        let wewb_day =
            tfl_lightning_lights_from([&wewb], |_| 8, frame, LightScaleMode::Daytime, 0.0, &cfg);
        assert!(wewb_day.is_empty());

        assert!((maeb_day[0].pos[3] - 14.0 * DAYTIME_RADIUS_SCALE).abs() < 1e-5);
        assert!((feli_day[0].pos[3] - 14.0 * DAYTIME_RADIUS_SCALE).abs() < 1e-5);
        assert!((feli_day[1].pos[3] - 14.0 * 0.90 * DAYTIME_RADIUS_SCALE).abs() < 1e-5);
        assert!((weba_day[0].pos[3] - 14.0 * DAYTIME_RADIUS_SCALE).abs() < 1e-5);
        assert!((nody_night[0].pos[3] - 12.0).abs() < 1e-5);
    }

    #[test]
    fn daytime_skips_heuristic_flaming_debris_and_clamps_tightened_radii() {
        use mandrake_common::FourCC;

        let frame = WorldFrame::new(64, 64);
        let cfg = ProjectileLightingConfig::defaults();

        let debris = mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id: 42,
            record: 42,
            object: 42,
            definition: FourCC(*b"shrp"),
            owner: 0,
            target: None,
            world: [4096, 4096, 512],
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [128, 0, 0],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: FourCC(*b"dwm2"),
            sequence: 24,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };

        let day_debris = configured_projectile_lights_from(
            std::slice::from_ref(&debris),
            |_| true,
            &[],
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert!(day_debris.is_empty());

        let night_debris = configured_projectile_lights_from(
            std::slice::from_ref(&debris),
            |_| true,
            &[],
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(night_debris.len(), 1);
        assert!((night_debris[0].pos[3] - FIRE_LIGHT_RADIUS).abs() < 1e-5);
        assert!((night_debris[0].color[3] - AIRBORNE_FIRE_INTENSITY_MULT).abs() < 1e-5);

        assert!((LightScaleMode::Daytime.radius(12.5) - 7.5).abs() < 1e-5);
        assert!((LightScaleMode::Daytime.radius(3.5) - DAYTIME_RADIUS_MIN).abs() < 1e-5);
        assert!((LightScaleMode::Daytime.radius(2.0) - 2.0).abs() < 1e-5);
        assert!((LightScaleMode::Night(1.0).radius(12.5) - 12.5).abs() < 1e-5);
    }

    #[test]
    fn negative_projectile_and_lightning_lights_emit_and_preserve_polarity() {
        let toml = r#"
[proj.void]
color = [1.0, 1.0, 1.0]
radius = 12.0
intensity = -2.0

[proj.vbig]
color = [1.0, 1.0, 0.2]
radius = 14.0
intensity = -4.5

[proj.fire]
color = [1.0, 0.55, 0.15]
radius = 12.0
intensity = 2.5

[ligh.dlgh]
color = [1.0, 1.0, 1.0]
radius = 13.0
intensity = -3.0

[tfl.ligh.tdlg]
color = [1.0, 1.0, 0.4]
radius = 11.0
intensity = -2.4
"#;
        let (cfg, diags) = ProjectileLightingConfig::with_override(toml, "neg.toml");
        assert_eq!(diags, []);

        let frame = WorldFrame::new(64, 64);
        let mk_proj = |id: u32, tag: &[u8; 4], world: [i32; 3]| mandrake_sim::ProjectileView {
            kind: crate::object_sprites::ObjectKind::Projectile,
            id,
            record: id as i32,
            object: id as i32,
            definition: mandrake_common::FourCC(*tag),
            owner: 0,
            target: None,
            world,
            position: mandrake_math::Vec3Fixed::ZERO,
            velocity: [0, 0, 0],
            facing: 0,
            elevation: 0,
            heading: 0,
            pitch: 0,
            launched_tick: 0,
            collection: mandrake_common::FourCC(*b"dwm2"),
            sequence: 22,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
        };
        let projs = [
            mk_proj(1, b"void", [5120, 5120, 1024]),
            mk_proj(2, b"vbig", [5300, 5120, 1024]),
            mk_proj(3, b"fire", [5200, 5120, 1024]),
        ];

        let night = configured_projectile_lights_from(
            &projs,
            |_| false,
            &[],
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(
            night.len(),
            2,
            "same-polarity negative lights dedup while opposite polarity stays separate: {night:?}"
        );
        let neg = night
            .iter()
            .find(|l| l.color[3] < 0.0)
            .expect("negative light");
        let pos = night
            .iter()
            .find(|l| l.color[3] > 0.0)
            .expect("positive light");
        assert!((neg.color[3] - (-4.5)).abs() < 1e-5, "got {}", neg.color[3]);
        assert!((pos.color[3] - 2.5).abs() < 1e-5, "got {}", pos.color[3]);

        let day = configured_projectile_lights_from(
            &projs,
            |_| false,
            &[],
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(day.len(), 2);
        let day_neg = day.iter().find(|l| l.color[3] < 0.0).expect("day negative");
        assert!((day_neg.color[3] - (-4.5 * DAYTIME_BOUNCE_SCALE)).abs() < 1e-5);

        let record = mandrake_sim::lightning::LightningRecord {
            index: 1,
            identifier: 7,
            system: mandrake_common::FourCC(*b"dlgh"),
            source: (0, 0),
            target: (1, 1),
            origin: [4096, 4096, 1024],
            mid1: [4608, 4608, 1280],
            mid2: [5632, 5632, 1280],
            end: [6144, 6144, 1024],
            head: [6144, 6144, 1024],
            last: [6144, 6144, 1024],
            segments: 8,
            state: 1,
            state_ticks: 0,
            travel_ticks: 6,
            ticks: 4,
        };
        let night_bolt = lightning_lights_from(
            &[record],
            |_| 8,
            frame,
            LightScaleMode::Night(1.0),
            0.0,
            &cfg,
        );
        assert_eq!(night_bolt.len(), 2);
        assert!(night_bolt.iter().all(|l| l.color[3] < 0.0));

        let day_bolt =
            lightning_lights_from(&[record], |_| 8, frame, LightScaleMode::Daytime, 0.0, &cfg);
        assert_eq!(day_bolt.len(), 2);
        assert!(day_bolt.iter().all(|l| l.color[3] < 0.0));

        let tfl_bolt = mandrake_tfl_sim::lightning::TflLightning {
            identifier: 3,
            definition: mandrake_common::FourCC(*b"tdlg"),
            source: 0,
            source_id: 1,
            target: 2,
            target_id: 3,
            start: [4096, 4096, 1024],
            control: [[4608, 4608, 1280], [5632, 5632, 1280]],
            end: [6144, 6144, 1024],
            last: [6144, 6144, 1024],
            tip: [6144, 6144, 1024],
            age: 4,
            duration: 6,
            length: 4,
            state: 1,
            state_ticks: 0,
        };
        let tfl_day = tfl_lightning_lights_from(
            [&tfl_bolt],
            |_| 8,
            frame,
            LightScaleMode::Daytime,
            0.0,
            &cfg,
        );
        assert_eq!(tfl_day.len(), 2);
        assert!(tfl_day.iter().all(|l| l.color[3] < 0.0));
    }

    #[test]
    fn apply_ambient_pulse_daytime_and_night_never_brightens() {
        let pulse_color = [0.40, 0.48, 0.78];

        let day_none = apply_ambient_pulse([1.0, 1.0, 1.0], false, None);
        assert_eq!(day_none.ambient_blend, 0.0);
        assert_eq!(day_none.ambient_tint, [1.0, 1.0, 1.0]);

        let day_low = apply_ambient_pulse(
            [1.0, 1.0, 1.0],
            false,
            Some(crate::fire_fx::AmbientPulse {
                darkness: 0.25,
                color: pulse_color,
            }),
        );
        let day_mid = apply_ambient_pulse(
            [1.0, 1.0, 1.0],
            false,
            Some(crate::fire_fx::AmbientPulse {
                darkness: 0.60,
                color: pulse_color,
            }),
        );
        let day_max = apply_ambient_pulse(
            [1.0, 1.0, 1.0],
            false,
            Some(crate::fire_fx::AmbientPulse {
                darkness: 1.0,
                color: pulse_color,
            }),
        );
        assert!(day_low.ambient_blend > 0.0 && day_low.ambient_blend < day_mid.ambient_blend);
        assert!(day_mid.ambient_blend < day_max.ambient_blend && day_max.ambient_blend == 1.0);
        let eff_unlit = |r: ResolvedSceneAmbient| {
            [
                1.0 + (r.ambient_tint[0] - 1.0) * r.ambient_blend,
                1.0 + (r.ambient_tint[1] - 1.0) * r.ambient_blend,
                1.0 + (r.ambient_tint[2] - 1.0) * r.ambient_blend,
            ]
        };
        let u_low = eff_unlit(day_low);
        let u_mid = eff_unlit(day_mid);
        let u_max = eff_unlit(day_max);
        for c in 0..3 {
            assert!(1.0 > u_low[c] && u_low[c] > u_mid[c] && u_mid[c] > u_max[c]);
        }
        assert!(u_mid[2] > u_mid[0] && u_mid[2] > u_mid[1]);

        for base in [
            [0.325, 0.377, 0.481],
            [0.12, 0.14, 0.18],
            [0.85, 0.663, 0.527],
        ] {
            let night_pulsed = apply_ambient_pulse(
                base,
                true,
                Some(crate::fire_fx::AmbientPulse {
                    darkness: 0.60,
                    color: pulse_color,
                }),
            );
            assert_eq!(night_pulsed.ambient_blend, 1.0);
            for c in 0..3 {
                assert!(
                    night_pulsed.ambient_tint[c] <= base[c] + 1e-6,
                    "night map must never brighten on channel {c}: base={base:?} pulsed={:?}",
                    night_pulsed.ambient_tint
                );
            }
        }

        let spec = ProjectileLightSpec {
            color: [0.45, 0.78, 1.0],
            radius: 12.0,
            intensity: 2.0,
            daytime_intensity: None,
            flicker: 0.0,
            glow: None,
            spark_style: projectiles::SparkStyle::None,
        };
        let b0 = LightScaleMode::Blended {
            blend: 0.0,
            map_intensity: 1.0,
        };
        let b5 = LightScaleMode::Blended {
            blend: 0.5,
            map_intensity: 1.0,
        };
        let b1 = LightScaleMode::Blended {
            blend: 1.0,
            map_intensity: 1.0,
        };
        assert_eq!(
            b0.projectile_intensity(&spec),
            LightScaleMode::Daytime.projectile_intensity(&spec)
        );
        assert_eq!(
            b1.projectile_intensity(&spec),
            LightScaleMode::Night(1.0).projectile_intensity(&spec)
        );
        assert!(
            b5.projectile_intensity(&spec) > b0.projectile_intensity(&spec)
                && b5.projectile_intensity(&spec) < b1.projectile_intensity(&spec)
        );
        assert!(b5.radius(12.0) > b0.radius(12.0) && b5.radius(12.0) < b1.radius(12.0));
    }

    #[test]
    fn directional_sun_keys_parse_validate_and_resolve() {
        let toml = r#"
[map.lots]
darkness = 0.58
ambient_color = [0.72, 0.46, 0.42]
light_intensity = 0.85
sun_elevation = 14.0
sun_azimuth = -134.3
sun_color = [1.0, 0.56, 0.24]
sun_intensity = 0.65
sun_shadow_strength = 0.60
sun_softness = 1.75

[map.days]
darkness = 0.0
sun_elevation = 45.0
sun_shadow_strength = 0.50

[map.idle]
darkness = 0.65
sun_elevation = 14.0
sun_intensity = 0.0
sun_shadow_strength = 0.0
"#;
        let (cfg, diags) = LightingConfig::with_override(toml, "sun.toml");
        assert_eq!(diags, []);

        let lots = resolve_lighting(Lighting::On, &cfg, &LightingLayer::default(), "lots");
        assert!(lots.enabled);
        let sun = lots.sun.expect("lots must activate directional sun");
        assert_eq!(sun.elevation, 14.0);
        assert_eq!(sun.azimuth, -134.3);
        assert_eq!(sun.color, [1.0, 0.56, 0.24]);
        assert_eq!(sun.intensity, 0.65);
        assert_eq!(sun.shadow_strength, 0.60);
        assert_eq!(sun.softness, 1.75);
        assert_eq!(
            sun.direction(),
            mandrake_view::water::light_from_angles(14.0, -134.3)
        );
        let cli_override = LightingLayer {
            sun_softness: Some(0.0),
            ..Default::default()
        };
        let lots_sharp = resolve_lighting(Lighting::On, &cfg, &cli_override, "lots");
        assert_eq!(lots_sharp.sun.expect("sun").softness, 0.0);

        let lots_off = resolve_lighting(Lighting::Off, &cfg, &LightingLayer::default(), "lots");
        assert!(!lots_off.enabled);
        assert!(lots_off.sun.is_none());

        let days = resolve_lighting(Lighting::On, &cfg, &LightingLayer::default(), "days");
        assert!(
            !days.enabled,
            "darkness = 0.0 with sun stays on daytime path"
        );
        assert_eq!(days.ambient_tint, [1.0, 1.0, 1.0]);
        let day_sun = days.sun.expect("days must activate directional sun");
        assert_eq!(day_sun.elevation, 45.0);
        assert_eq!(day_sun.azimuth, DEFAULT_SUN_AZIMUTH);
        assert_eq!(day_sun.color, DEFAULT_SUN_COLOR);
        assert_eq!(day_sun.intensity, 0.0);
        assert_eq!(day_sun.shadow_strength, 0.50);
        assert_eq!(day_sun.softness, DEFAULT_SUN_SOFTNESS);

        let idle = resolve_lighting(Lighting::On, &cfg, &LightingLayer::default(), "idle");
        assert!(idle.enabled);
        assert!(idle.sun.is_none());

        let bad_toml = r#"
[map.bad1]
sun_elevation = 1.0
sun_azimuth = 400.0
sun_color = [1.5, 0.0, 0.0]
sun_intensity = 4.0
sun_shadow_strength = 1.2
sun_softness = 3.5
"#;
        let (_, bad_diags) = LightingConfig::with_override(bad_toml, "bad_sun.toml");
        assert_eq!(bad_diags.len(), 6, "got {bad_diags:?}");
    }

    #[test]
    fn light_intensity_upper_bound_and_non_ascii_map_tag_are_rejected() {
        let ok = "[map.ok01]\nlight_intensity = 20.0\n";
        let (_, ok_diags) = LightingConfig::with_override(ok, "ok.toml");
        assert!(ok_diags.is_empty(), "{ok_diags:?}");

        let bad = "[map.bad1]\nlight_intensity = 20.1\n[map.\"éab\"]\ndarkness = 0.5\n";
        let (_, bad_diags) = LightingConfig::with_override(bad, "bad.toml");
        assert_eq!(bad_diags.len(), 2, "{bad_diags:?}");
        assert!(bad_diags.iter().any(|d| d.message.contains("from 0 to 20")));
        assert!(bad_diags.iter().any(|d| d.message.contains("ASCII")));
    }

    #[test]
    fn lighting_landscape_keys_enforce_map_scope_mutual_exclusion_layering_and_daytime_guard() {
        let dir = std::path::Path::new("presets_dir");
        let valid = r#"
neutral_landscape_shading = false

[default]
neutral_landscape_shading = false

[map.unlt]
landscape_tag = "ul01"
neutral_landscape_shading = true

[map.file]
landscape_file = "unlit/01tf.256"

[map.nit1]
landscape_tag = "nt01"
neutral_landscape_shading = true
darkness = 0.55
ambient_color = [0.45, 0.55, 0.72]

[tfl.map.03di]
landscape_tag = "td03"
neutral_landscape_shading = true
"#;
        let (base_cfg, diags) =
            LightingConfig::with_override_from_dir(valid, "preset.toml", Some(dir));
        assert!(diags.is_empty(), "{diags:?}");

        let unlt_resolved =
            resolve_lighting(Lighting::On, &base_cfg, &LightingLayer::default(), "unlt");
        assert!(
            !unlt_resolved.enabled,
            "map table with only landscape_tag + neutral_landscape_shading must NOT trigger 0.4 fallback night darkness"
        );
        assert_eq!(unlt_resolved.ambient_tint, [1.0, 1.0, 1.0]);

        let unlt_layer = base_cfg.resolved_map_layer_in(
            Game::Myth2,
            "unlt",
            "Unlit Map",
            &LightingLayer::default(),
        );
        assert_eq!(
            unlt_layer.landscape,
            Some(crate::landscape_override::LandscapeSource::Tag(
                mandrake_common::FourCC(*b"ul01")
            ))
        );
        assert_eq!(unlt_layer.neutral_landscape_shading, Some(true));

        let file_resolved =
            resolve_lighting(Lighting::On, &base_cfg, &LightingLayer::default(), "file");
        assert!(!file_resolved.enabled);
        let file_layer = base_cfg.resolved_map_layer_in(
            Game::Myth2,
            "file",
            "File Map",
            &LightingLayer::default(),
        );
        assert_eq!(
            file_layer.landscape,
            Some(crate::landscape_override::LandscapeSource::File {
                base_dir: Some(dir.to_path_buf()),
                rel_path: "unlit/01tf.256".to_owned(),
            })
        );

        let nit1_resolved =
            resolve_lighting(Lighting::On, &base_cfg, &LightingLayer::default(), "nit1");
        assert!(nit1_resolved.enabled);

        let tfl_resolved = resolve_lighting_in(
            Game::Tfl,
            Lighting::On,
            &base_cfg,
            &LightingLayer::default(),
            "03di",
        );
        assert!(
            tfl_resolved.enabled,
            "shipped TFL 03di darkness remains active when sidecar adds landscape_tag"
        );

        let (parsed_sidecar, s_diags) = crate::conf::presets::parse_preset_file(
            "[lighting.map.unlt]\nlandscape_tag = \"ul01\"\n",
            "sidecar.toml",
        );
        assert!(s_diags.is_empty(), "{s_diags:?}");
        let sidecar_layer = parsed_sidecar.lighting;
        let (user_cfg, u_diags) = LightingConfig::with_override_from_dir(
            "[map.unlt]\nlandscape_file = \"override.256\"\n",
            "mandrake.toml",
            Some(dir),
        );
        assert!(u_diags.is_empty(), "{u_diags:?}");
        let merged = user_cfg.with_sidecars(vec![sidecar_layer]);
        let merged_layer =
            merged.resolved_map_layer_in(Game::Myth2, "unlt", "Unlit", &LightingLayer::default());
        assert_eq!(
            merged_layer.landscape,
            Some(crate::landscape_override::LandscapeSource::File {
                base_dir: Some(dir.to_path_buf()),
                rel_path: "override.256".to_owned(),
            }),
            "user mandrake.toml landscape_file must replace sidecar landscape_tag"
        );

        for (label, bad) in [
            ("root_tag", "landscape_tag = \"ul01\"\n"),
            ("default_file", "[default]\nlandscape_file = \"a.256\"\n"),
            (
                "both_same_table",
                "[map.unlt]\nlandscape_tag = \"ul01\"\nlandscape_file = \"a.256\"\n",
            ),
            ("bad_neutral", "[map.unlt]\nneutral_landscape_shading = 1\n"),
        ] {
            let (_, bad_diags) = LightingConfig::with_override(bad, label);
            assert!(
                !bad_diags.is_empty(),
                "expected `{label}` to produce a diagnostic"
            );
        }
    }
}
