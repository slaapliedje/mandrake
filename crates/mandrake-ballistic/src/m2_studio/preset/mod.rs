mod launch;
mod toml_io;
mod toml_patch;
mod validate;

use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_render::AoQuality;
use mandrake_view::water::WaterSettings;

pub use launch::{
    StagedM2PreviewConfig, build_m2_play_command, stage_m2_preview_config_dir,
    stage_m2_preview_into_dir,
};
pub use toml_io::{key_repr, toml_string};
pub use validate::{
    PresetDiagnostic, PresetSeverity, PresetValidationReport, validate_preset_toml_strict,
};

pub const PRESET_SCHEMA_VERSION: i64 = 1;
pub const MAX_PRESET_FILE_BYTES: usize = 256 * 1024;

pub const NIGHT_BRIGHTNESS_MIN: i16 = -50;
pub const NIGHT_BRIGHTNESS_MAX: i16 = 100;
pub const NIGHT_BRIGHTNESS_STEP: i16 = 10;

pub const DEFAULT_SUN_ELEVATION: f32 = 25.0;
pub const DEFAULT_SUN_AZIMUTH: f32 = -134.3;
pub const DEFAULT_SUN_COLOR: [f32; 3] = [1.0, 0.85, 0.65];

pub const DEFAULT_AO_RADIUS: f32 = mandrake_render::DEFAULT_AO_RADIUS;
pub const DEFAULT_AO_STRENGTH: f32 = mandrake_render::DEFAULT_AO_STRENGTH;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum M2PresetFogMode {
    #[default]
    HeightFog,
    Engine,
    Off,
}

impl M2PresetFogMode {
    pub const ALL: [Self; 3] = [Self::HeightFog, Self::Engine, Self::Off];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HeightFog => "Height Fog",
            Self::Engine => "Engine Depth Fog",
            Self::Off => "Off",
        }
    }

    pub const fn cli_arg(self) -> &'static str {
        match self {
            Self::HeightFog => "on",
            Self::Engine => "engine",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct M2PresetState {
    pub author: String,
    pub notes: String,
    pub homepage: String,
    pub version: String,
    pub plugin: String,
    pub extra_plugins: Vec<String>,
    pub checksums: Vec<u32>,
    pub game: String,
    pub mesh_id: FourCC,
    pub loaded_path: Option<PathBuf>,
    pub dirty: bool,

    pub sun_enabled: bool,
    pub sun_elevation: f32,
    pub sun_azimuth: f32,
    pub sun_intensity: f32,
    pub sun_shadow_strength: f32,
    pub sun_softness: Option<f32>,
    pub default_sun_softness: Option<f32>,
    pub sun_color: [f32; 3],

    pub lighting_enabled: bool,
    pub dynamic_point_lights: bool,
    pub darkness: f32,
    pub ambient_color: [f32; 3],
    pub light_intensity: f32,
    pub has_light_intensity_override: bool,
    pub preserve_zero_darkness: bool,
    pub night_brightness: i16,
    pub lighting_landscape_tag: Option<String>,
    pub lighting_landscape_file: Option<String>,
    pub neutral_landscape_shading: Option<bool>,
    pub default_neutral_landscape_shading: Option<bool>,

    pub fog_mode: M2PresetFogMode,
    pub has_fog_override: bool,
    pub fog_opacity: f32,
    pub fog_falloff: f32,
    pub fog_base: f32,
    pub fog_use_custom_color: bool,
    pub fog_color: [f32; 3],
    pub fog_patchiness: f32,
    pub fog_patch_size: f32,
    pub fog_speed: f32,
    pub fog_coverage: f32,
    pub fog_softness: f32,

    pub water_enabled: bool,
    pub water: WaterSettings,
    pub water_landscape_tag: Option<String>,
    pub water_landscape_file: Option<String>,

    pub ao_quality: AoQuality,
    pub ao_radius: f32,
    pub ao_strength: f32,

    pub preserved_base_doc: Option<String>,
}

impl Default for M2PresetState {
    fn default() -> Self {
        Self::new_for_map(FourCC(*b"00tm"), "Stock / Custom Plugin")
    }
}

impl M2PresetState {
    pub fn new_for_map(mesh_id: FourCC, default_plugin: &str) -> Self {
        let plugin = if default_plugin.trim().is_empty() {
            "Custom Plugin".to_owned()
        } else {
            default_plugin.trim().to_owned()
        };
        Self {
            author: "Mandrake Ballistic".to_owned(),
            notes: String::new(),
            homepage: String::new(),
            version: String::new(),
            plugin,
            extra_plugins: Vec::new(),
            checksums: Vec::new(),
            game: "myth2".to_owned(),
            mesh_id,
            loaded_path: None,
            dirty: false,

            sun_enabled: false,
            sun_elevation: DEFAULT_SUN_ELEVATION,
            sun_azimuth: DEFAULT_SUN_AZIMUTH,
            sun_intensity: 1.0,
            sun_shadow_strength: 0.65,
            sun_softness: None,
            default_sun_softness: None,
            sun_color: DEFAULT_SUN_COLOR,

            lighting_enabled: false,
            dynamic_point_lights: true,
            darkness: 0.65,
            ambient_color: [0.50, 0.58, 0.74],
            light_intensity: 0.65,
            has_light_intensity_override: false,
            preserve_zero_darkness: false,
            night_brightness: 0,
            lighting_landscape_tag: None,
            lighting_landscape_file: None,
            neutral_landscape_shading: None,
            default_neutral_landscape_shading: None,

            fog_mode: M2PresetFogMode::HeightFog,
            has_fog_override: true,
            fog_opacity: 0.5,
            fog_falloff: 0.25,
            fog_base: 0.0,
            fog_use_custom_color: false,
            fog_color: [0.60, 0.65, 0.70],
            fog_patchiness: 0.7,
            fog_patch_size: 6.0,
            fog_speed: 0.35,
            fog_coverage: 0.5,
            fog_softness: 0.5,

            water_enabled: false,
            water: WaterSettings::default(),
            water_landscape_tag: None,
            water_landscape_file: None,

            ao_quality: AoQuality::Off,
            ao_radius: DEFAULT_AO_RADIUS,
            ao_strength: DEFAULT_AO_STRENGTH,

            preserved_base_doc: None,
        }
    }

    pub fn night_preset(mesh_id: FourCC, plugin: &str) -> Self {
        let mut s = Self::new_for_map(mesh_id, plugin);
        s.lighting_enabled = true;
        s.dynamic_point_lights = true;
        s.darkness = 0.72;
        s.ambient_color = [0.36, 0.44, 0.62];
        s.light_intensity = 0.85;
        s.has_light_intensity_override = true;
        s.dirty = true;
        s
    }

    pub fn golden_hour_preset(mesh_id: FourCC, plugin: &str) -> Self {
        let mut s = Self::new_for_map(mesh_id, plugin);
        s.lighting_enabled = false;
        s.sun_enabled = true;
        s.sun_elevation = 16.0;
        s.sun_azimuth = -134.3;
        s.sun_intensity = 1.25;
        s.sun_shadow_strength = 0.75;
        s.sun_color = [1.0, 0.76, 0.48];
        s.dirty = true;
        s
    }

    pub fn effective_sun(&self) -> Option<(f32, f32, [f32; 3], f32, f32)> {
        if self.sun_enabled && (self.sun_intensity > 0.0 || self.sun_shadow_strength > 0.0) {
            Some((
                self.sun_elevation.clamp(3.0, 89.0),
                self.sun_azimuth.clamp(-360.0, 360.0),
                self.sun_color.map(|c| c.clamp(0.0, 1.0)),
                self.sun_intensity.clamp(0.0, 3.0),
                self.sun_shadow_strength.clamp(0.0, 1.0),
            ))
        } else {
            None
        }
    }

    pub fn effective_sun_softness(&self) -> f32 {
        self.sun_softness
            .or(self.default_sun_softness)
            .unwrap_or(mandrake_render::DEFAULT_SUN_SOFTNESS)
            .clamp(0.0, 3.0)
    }

    pub fn effective_neutral_landscape_shading(&self) -> bool {
        self.neutral_landscape_shading
            .or(self.default_neutral_landscape_shading)
            .unwrap_or(false)
    }

    pub fn apply_night_brightness_tint(&self) -> [f32; 3] {
        let base = [
            self.ambient_color[0].clamp(0.0, 1.0) * self.darkness.clamp(0.0, 1.0),
            self.ambient_color[1].clamp(0.0, 1.0) * self.darkness.clamp(0.0, 1.0),
            self.ambient_color[2].clamp(0.0, 1.0) * self.darkness.clamp(0.0, 1.0),
        ];
        apply_night_brightness(base, self.night_brightness)
    }

    pub fn exact_mesh_key(&self) -> String {
        mandrake_common::mac_roman::decode(&self.mesh_id.0)
    }

    pub fn normalized_mesh_key(&self) -> String {
        self.exact_mesh_key().to_ascii_lowercase()
    }

    pub fn safe_filename_stem(&self) -> String {
        let raw = self.normalized_mesh_key();
        let stem: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if stem.trim_matches('_').is_empty() {
            "preset".to_owned()
        } else {
            stem
        }
    }

    pub fn validate(&self) -> PresetValidationReport {
        let toml = self.to_preset_toml();
        validate_preset_toml_strict(&toml, "<studio-preview>")
    }
}

pub fn apply_night_brightness(base_ambient_tint: [f32; 3], pct: i16) -> [f32; 3] {
    let pct = pct.clamp(NIGHT_BRIGHTNESS_MIN, NIGHT_BRIGHTNESS_MAX);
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
