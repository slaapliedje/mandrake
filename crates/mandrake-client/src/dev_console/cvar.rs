use std::collections::BTreeMap;
use std::fmt;

use mandrake_conf::{TablePath, Value as TomlValue};

#[derive(Clone, Debug, PartialEq)]
pub enum CvarValue {
    Bool(bool),
    Int(i32),
    Float(f32),
    String(String),
    Enum {
        value: String,
        choices: &'static [&'static str],
    },
}

impl CvarValue {
    pub fn enum_val(value: &str, choices: &'static [&'static str]) -> Self {
        Self::Enum {
            value: value.to_owned(),
            choices,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f32> {
        match self {
            Self::Float(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) | Self::Enum { value: s, .. } => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn choices(&self) -> Option<&'static [&'static str]> {
        match self {
            Self::Bool(_) => Some(&["true", "false"]),
            Self::Enum { choices, .. } => Some(*choices),
            _ => None,
        }
    }
}

impl fmt::Display for CvarValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(v) => f.write_str(if *v { "true" } else { "false" }),
            Self::Int(v) => write!(f, "{v}"),
            Self::Float(v) => {
                let s = format!("{v:.3}");
                let trimmed = s.trim_end_matches('0').trim_end_matches('.');
                if trimmed == "-0" {
                    f.write_str("0")
                } else {
                    f.write_str(trimmed)
                }
            }
            Self::String(s) | Self::Enum { value: s, .. } => f.write_str(s),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CvarBounds {
    None,
    IntRange { min: i32, max: i32 },
    FloatRange { min: f32, max: f32 },
    EnumChoices(&'static [&'static str]),
    FpsCap { max: i32 },
}

impl CvarBounds {
    pub fn describe(&self) -> String {
        match self {
            Self::None => String::new(),
            Self::IntRange { min, max } => format!("[{min}..={max}]"),
            Self::FloatRange { min, max } => format!("[{min}..={max}]"),
            Self::EnumChoices(choices) => choices.join("|"),
            Self::FpsCap { max } => format!("auto|off|0..={max}"),
        }
    }

    pub fn completion_choices(&self) -> Option<&'static [&'static str]> {
        match self {
            Self::EnumChoices(choices) => Some(*choices),
            Self::FpsCap { .. } => Some(FPS_CAP_COMPLETIONS),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TomlEncoding {
    Direct,
    OnOffStr,
    PercentInt,
    FpsCap,
    SamplingName,
    WaterMode,
    UiZoomSync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CvarTomlKey {
    pub table: TablePath<'static>,
    pub key: &'static str,
    pub encoding: TomlEncoding,
}

impl CvarTomlKey {
    pub const fn direct(table: TablePath<'static>, key: &'static str) -> Self {
        Self {
            table,
            key,
            encoding: TomlEncoding::Direct,
        }
    }

    pub const fn encoded(
        table: TablePath<'static>,
        key: &'static str,
        encoding: TomlEncoding,
    ) -> Self {
        Self {
            table,
            key,
            encoding,
        }
    }

    pub fn to_toml_value(&self, value: &CvarValue) -> Option<TomlValue> {
        match self.encoding {
            TomlEncoding::Direct => match value {
                CvarValue::Bool(b) => Some(TomlValue::Bool(*b)),
                CvarValue::Int(i) => Some(TomlValue::Int(i64::from(*i))),
                CvarValue::Float(f) => Some(TomlValue::Float(f64::from(*f))),
                CvarValue::String(s) | CvarValue::Enum { value: s, .. } => {
                    Some(TomlValue::Str(s.clone()))
                }
            },
            TomlEncoding::OnOffStr => {
                let on = value.as_bool()?;
                Some(TomlValue::Str(if on { "on" } else { "off" }.to_owned()))
            }
            TomlEncoding::PercentInt => {
                let f = value.as_float()?;
                let pct = (f * 100.0).round() as i64;
                Some(TomlValue::Int(pct))
            }
            TomlEncoding::FpsCap => {
                if let Some(v) = value.as_int() {
                    return if v <= 0 {
                        Some(TomlValue::Str("off".to_owned()))
                    } else {
                        Some(TomlValue::Int(i64::from(v)))
                    };
                }
                let s = value.as_str()?.trim();
                if s.eq_ignore_ascii_case("auto") {
                    Some(TomlValue::Str("auto".to_owned()))
                } else if s.eq_ignore_ascii_case("off") || s == "0" {
                    Some(TomlValue::Str("off".to_owned()))
                } else {
                    s.parse::<i64>().ok().map(|n| {
                        if n <= 0 {
                            TomlValue::Str("off".to_owned())
                        } else {
                            TomlValue::Int(n)
                        }
                    })
                }
            }
            TomlEncoding::SamplingName => {
                let s = value.as_str()?;
                let canonical = if s == "nearest" { "software" } else { s };
                Some(TomlValue::Str(canonical.to_owned()))
            }
            TomlEncoding::WaterMode => match value.as_str()? {
                "enhanced" | "auto" => Some(TomlValue::Str("enhanced".to_owned())),
                "low" | "low-auto" => Some(TomlValue::Str("low".to_owned())),
                "off" => Some(TomlValue::Str("off".to_owned())),
                _ => None,
            },
            TomlEncoding::UiZoomSync => {
                let v = value.as_int()?;
                let snapped = mandrake_conf::snap_zoom_pct(i64::from(v));
                Some(TomlValue::Int(i64::from(snapped)))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CvarMeta {
    pub name: &'static str,
    pub description: &'static str,
    pub default: CvarValue,
    pub bounds: CvarBounds,
    pub toml_key: Option<CvarTomlKey>,
}

#[derive(Clone, Debug)]
pub struct CvarEntry {
    pub meta: CvarMeta,
    pub value: CvarValue,
    pub saved_value: CvarValue,
    pub modified: bool,
}

pub const SAMPLING_CHOICES: &[&str] = &["nearest", "linear", "bicubic", "sharp"];
pub const SPRITE_FILTER_CHOICES: &[&str] = &["nearest", "linear", "sharp", "lanczos2"];
pub const WATER_CHOICES: &[&str] = &["off", "low", "low-auto", "enhanced", "auto"];
pub const FIRE_CHOICES: &[&str] = &["off", "enhanced"];
pub const AO_CHOICES: &[&str] = &["off", "low", "high"];
pub const REVERB_CHOICES: &[&str] = &["auto", "on", "off"];
pub const FPS_CAP_COMPLETIONS: &[&str] = &["auto", "off", "60", "120", "144", "240"];
pub const MOUSE_WHEEL_CHOICES: &[&str] = &[
    "ignored",
    "move",
    "zoom",
    "cycle_presets",
    "cycle_inventory",
];

#[derive(Clone, Debug, Default)]
pub struct CvarRegistry {
    entries: BTreeMap<&'static str, CvarEntry>,
    revision: u64,
}

impl CvarRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn with_builtins() -> Self {
        let mut r = Self::new();

        r.register(CvarMeta {
            name: "display.night_brightness",
            description: "Night-map ambient brightness percent (synced with [ / ] hotkeys)",
            default: CvarValue::Int(0),
            bounds: CvarBounds::IntRange { min: -50, max: 100 },
            toml_key: Some(CvarTomlKey::direct(&["display"], "night_brightness")),
        });
        r.register(CvarMeta {
            name: "display.ui_zoom",
            description: "Interface zoom percent (100, 125, 150, 175, 200, 250, 300, 400)",
            default: CvarValue::Int(100),
            bounds: CvarBounds::IntRange { min: 100, max: 400 },
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "ui_scale",
                TomlEncoding::UiZoomSync,
            )),
        });
        r.register(CvarMeta {
            name: "display.fps_cap",
            description: "Frame-rate cap (auto = VRR refresh-1, off/0 = uncapped, or 1..=1000 FPS)",
            default: CvarValue::String("auto".to_owned()),
            bounds: CvarBounds::FpsCap { max: 1000 },
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "fps_cap",
                TomlEncoding::FpsCap,
            )),
        });
        r.register(CvarMeta {
            name: "display.frame_budget",
            description: "Toggle live FPS and frame-budget HUD readout",
            default: CvarValue::Bool(false),
            bounds: CvarBounds::None,
            toml_key: None,
        });

        r.register(CvarMeta {
            name: "render.sampling",
            description: "Landscape texture sampling mode (nearest maps to software)",
            default: CvarValue::enum_val("nearest", SAMPLING_CHOICES),
            bounds: CvarBounds::EnumChoices(SAMPLING_CHOICES),
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "sampling",
                TomlEncoding::SamplingName,
            )),
        });
        r.register(CvarMeta {
            name: "render.sprites",
            description: "World sprite texture filtering mode",
            default: CvarValue::enum_val("sharp", SPRITE_FILTER_CHOICES),
            bounds: CvarBounds::EnumChoices(SPRITE_FILTER_CHOICES),
            toml_key: Some(CvarTomlKey::direct(&["display"], "sprite_filter")),
        });
        r.register(CvarMeta {
            name: "render.lighting",
            description: "Dynamic point lights, ambient darkness, and point-light shadows",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "lighting",
                TomlEncoding::OnOffStr,
            )),
        });
        r.register(CvarMeta {
            name: "render.sun_shadows",
            description: "Directional sun lighting and orthographic shadow pass",
            default: CvarValue::Bool(false),
            bounds: CvarBounds::None,
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "render.fog",
            description: "Height fog rendering",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "fog",
                TomlEncoding::OnOffStr,
            )),
        });
        r.register(CvarMeta {
            name: "render.water",
            description: "Enhanced water mode (off, low, low-auto, enhanced, auto)",
            default: CvarValue::enum_val("auto", WATER_CHOICES),
            bounds: CvarBounds::EnumChoices(WATER_CHOICES),
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "water",
                TomlEncoding::WaterMode,
            )),
        });
        r.register(CvarMeta {
            name: "render.fire",
            description: "Enhanced HDR fire and explosion shader mode",
            default: CvarValue::enum_val("off", FIRE_CHOICES),
            bounds: CvarBounds::EnumChoices(FIRE_CHOICES),
            toml_key: Some(CvarTomlKey::direct(&["display"], "fire")),
        });
        r.register(CvarMeta {
            name: "render.ao",
            description: "Half-resolution terrain and model-base GTAO (off, low, high)",
            default: CvarValue::enum_val("low", AO_CHOICES),
            bounds: CvarBounds::EnumChoices(AO_CHOICES),
            toml_key: Some(CvarTomlKey::direct(&["display"], "ao")),
        });
        r.register(CvarMeta {
            name: "render.ao_radius",
            description: "GTAO world-space sampling radius",
            default: CvarValue::Float(mandrake_render::DEFAULT_AO_RADIUS),
            bounds: CvarBounds::FloatRange {
                min: mandrake_render::AO_RADIUS_MIN,
                max: mandrake_render::AO_RADIUS_MAX,
            },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "render.ao_strength",
            description: "GTAO darkening intensity",
            default: CvarValue::Float(mandrake_render::DEFAULT_AO_STRENGTH),
            bounds: CvarBounds::FloatRange {
                min: mandrake_render::AO_STRENGTH_MIN,
                max: mandrake_render::AO_STRENGTH_MAX,
            },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "render.resolution_scale",
            description: "3D scene internal resolution scale (HUD stays native)",
            default: CvarValue::Float(1.0),
            bounds: CvarBounds::FloatRange {
                min: 0.25,
                max: 2.0,
            },
            toml_key: Some(CvarTomlKey::encoded(
                &["display"],
                "resolution_scale",
                TomlEncoding::PercentInt,
            )),
        });

        r.register(CvarMeta {
            name: "lighting.sun_azimuth",
            description: "Directional sun compass azimuth in degrees",
            default: CvarValue::Float(crate::lighting::DEFAULT_SUN_AZIMUTH),
            bounds: CvarBounds::FloatRange {
                min: -360.0,
                max: 360.0,
            },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "lighting.sun_elevation",
            description: "Directional sun elevation in degrees (lower casts longer shadows)",
            default: CvarValue::Float(crate::lighting::DEFAULT_SUN_ELEVATION),
            bounds: CvarBounds::FloatRange {
                min: 3.0,
                max: 89.0,
            },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "lighting.sun_intensity",
            description: "Directional sunlight boost on lit surfaces",
            default: CvarValue::Float(0.0),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 3.0 },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "lighting.sun_shadow_strength",
            description: "Cast directional sun shadow darkening strength",
            default: CvarValue::Float(0.0),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 1.0 },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "lighting.sun_softness",
            description: "Contact-hardening PCSS sun shadow penumbra softness (0 = fixed PCF)",
            default: CvarValue::Float(mandrake_render::DEFAULT_SUN_SOFTNESS),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 3.0 },
            toml_key: None,
        });

        r.register(CvarMeta {
            name: "fog.density",
            description: "Height fog density (0 = clear, 2 = thick)",
            default: CvarValue::Float(0.5),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 2.0 },
            toml_key: None,
        });
        r.register(CvarMeta {
            name: "fog.height",
            description: "Height fog base elevation in cells above map lowest ground",
            default: CvarValue::Float(0.0),
            bounds: CvarBounds::FloatRange {
                min: -64.0,
                max: 128.0,
            },
            toml_key: None,
        });

        r.register(CvarMeta {
            name: "water.swell_height",
            description: "Open-water 3D Gerstner swell amplitude in metres (0 disables)",
            default: CvarValue::Float(0.16),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 2.0 },
            toml_key: Some(CvarTomlKey::direct(&["water"], "swell_height")),
        });
        r.register(CvarMeta {
            name: "water.swell_wavelength",
            description: "Primary open-water 3D Gerstner swell wavelength in metres",
            default: CvarValue::Float(11.5),
            bounds: CvarBounds::FloatRange {
                min: 2.0,
                max: 60.0,
            },
            toml_key: Some(CvarTomlKey::direct(&["water"], "swell_wavelength")),
        });
        r.register(CvarMeta {
            name: "water.swell_steepness",
            description: "Trochoidal 3D swell crest pinching and horizontal orbital sway",
            default: CvarValue::Float(0.45),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 1.0 },
            toml_key: Some(CvarTomlKey::direct(&["water"], "swell_steepness")),
        });
        r.register(CvarMeta {
            name: "water.shore_waves",
            description: "Hybrid shore-concentric wave alignment (1 = shore-parallel concentric waves, 0 = legacy planar)",
            default: CvarValue::Float(1.0),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 1.0 },
            toml_key: Some(CvarTomlKey::direct(&["water"], "shore_waves")),
        });

        r.register(CvarMeta {
            name: "audio.volume",
            description: "Master audio output volume multiplier (0.0..=1.5)",
            default: CvarValue::Float(1.0),
            bounds: CvarBounds::FloatRange { min: 0.0, max: 1.5 },
            toml_key: Some(CvarTomlKey::direct(&["sound"], "volume")),
        });
        r.register(CvarMeta {
            name: "audio.sound_3d",
            description: "3D spatial sound panning and Doppler",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(&["sound"], "sound_3d")),
        });
        r.register(CvarMeta {
            name: "audio.hrtf",
            description: "HRTF binaural 3D spatialization for headphones",
            default: CvarValue::Bool(false),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(&["sound"], "hrtf")),
        });
        r.register(CvarMeta {
            name: "audio.reverb",
            description: "EAX environmental reverb mode",
            default: CvarValue::enum_val("auto", REVERB_CHOICES),
            bounds: CvarBounds::EnumChoices(REVERB_CHOICES),
            toml_key: Some(CvarTomlKey::direct(&["sound"], "reverb")),
        });

        r.register(CvarMeta {
            name: "camera.edge_scroll",
            description: "Enable screen-edge camera scrolling",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(
                &["controls", "options"],
                "enable_mouse_movement",
            )),
        });
        r.register(CvarMeta {
            name: "camera.confine_cursor",
            description: "Keep pointer on window edge while fullscreen",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(
                &["controls", "options"],
                "confine_cursor",
            )),
        });
        r.register(CvarMeta {
            name: "camera.mouse_wheel",
            description: "Mouse wheel camera/selection action",
            default: CvarValue::enum_val("zoom", MOUSE_WHEEL_CHOICES),
            bounds: CvarBounds::EnumChoices(MOUSE_WHEEL_CHOICES),
            toml_key: Some(CvarTomlKey::direct(&["controls", "options"], "mouse_wheel")),
        });
        r.register(CvarMeta {
            name: "camera.modern_mouse",
            description: "Modern mouse controls (left-click select, right-click move/attack)",
            default: CvarValue::Bool(false),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(
                &["controls", "options"],
                "modern_mouse_controls",
            )),
        });

        r.register(CvarMeta {
            name: "stream.enabled",
            description: "Stream terrain detail textures, HD sprites, and Myth III textures asynchronously",
            default: CvarValue::Bool(true),
            bounds: CvarBounds::None,
            toml_key: Some(CvarTomlKey::direct(&["display"], "async_streaming")),
        });
        r.register(CvarMeta {
            name: "stream.budget_mb",
            description: "Per-frame async GPU upload budget in MiB",
            default: CvarValue::Float(crate::args::DEFAULT_STREAM_BUDGET_MB),
            bounds: CvarBounds::FloatRange {
                min: crate::args::MIN_STREAM_BUDGET_MB,
                max: crate::args::MAX_STREAM_BUDGET_MB,
            },
            toml_key: Some(CvarTomlKey::direct(&["display"], "stream_budget_mb")),
        });

        r
    }

    pub fn set_controls_options_table(&mut self, table: TablePath<'static>) {
        for name in [
            "camera.edge_scroll",
            "camera.confine_cursor",
            "camera.mouse_wheel",
            "camera.modern_mouse",
        ] {
            if let Some(entry) = self.entries.get_mut(name)
                && let Some(toml_key) = entry.meta.toml_key.as_mut()
            {
                toml_key.table = table;
            }
        }
    }

    pub fn register(&mut self, meta: CvarMeta) {
        let value = meta.default.clone();
        let saved_value = value.clone();
        self.entries.insert(
            meta.name,
            CvarEntry {
                meta,
                value,
                saved_value,
                modified: false,
            },
        );
        self.bump_revision();
    }

    pub fn get(&self, name: &str) -> Option<&CvarEntry> {
        self.entries.get(name)
    }

    pub fn value(&self, name: &str) -> Option<&CvarValue> {
        self.entries.get(name).map(|e| &e.value)
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries.keys().copied()
    }

    pub fn all(&self) -> impl Iterator<Item = &CvarEntry> {
        self.entries.values()
    }

    pub fn matching_prefix(&self, prefix: &str) -> Vec<&CvarEntry> {
        let needle = prefix.to_ascii_lowercase();
        self.entries
            .values()
            .filter(|e| e.meta.name.to_ascii_lowercase().starts_with(&needle))
            .collect()
    }

    pub fn find(&self, substring: &str) -> Vec<&CvarEntry> {
        let needle = substring.to_ascii_lowercase();
        self.entries
            .values()
            .filter(|e| {
                e.meta.name.to_ascii_lowercase().contains(&needle)
                    || e.meta.description.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn sync_initial(&mut self, name: &str, mut value: CvarValue) {
        if name == "display.ui_zoom"
            && let Some(pct) = value.as_int()
        {
            value = CvarValue::Int(i32::from(mandrake_conf::snap_zoom_pct(i64::from(pct))));
        }
        if let Some(entry) = self.entries.get_mut(name) {
            entry.meta.default = value.clone();
            entry.saved_value = value.clone();
            entry.value = value;
            entry.modified = false;
            self.bump_revision();
        }
    }

    pub fn sync_live(&mut self, name: &str, mut value: CvarValue) {
        if name == "display.ui_zoom"
            && let Some(pct) = value.as_int()
        {
            value = CvarValue::Int(i32::from(mandrake_conf::snap_zoom_pct(i64::from(pct))));
        }
        if let Some(entry) = self.entries.get_mut(name)
            && entry.value != value
        {
            entry.value = value;
            self.bump_revision();
        }
    }

    pub fn set_from_str(&mut self, name: &str, raw: &str) -> Result<CvarValue, String> {
        let entry = self
            .entries
            .get_mut(name)
            .ok_or_else(|| format!("unknown cvar '{name}'"))?;
        let parsed = parse_value_for(&entry.meta, raw)?;
        entry.value = parsed.clone();
        entry.modified = entry.value != entry.saved_value;
        self.bump_revision();
        Ok(parsed)
    }

    pub fn set_value(&mut self, name: &str, mut value: CvarValue) -> Result<CvarValue, String> {
        if name == "display.ui_zoom"
            && let Some(pct) = value.as_int()
        {
            value = CvarValue::Int(i32::from(mandrake_conf::snap_zoom_pct(i64::from(pct))));
        }
        let entry = self
            .entries
            .get_mut(name)
            .ok_or_else(|| format!("unknown cvar '{name}'"))?;
        entry.value = value.clone();
        entry.modified = entry.value != entry.saved_value;
        self.bump_revision();
        Ok(value)
    }

    pub fn toggle(&mut self, name: &str) -> Result<CvarValue, String> {
        let entry = self
            .entries
            .get_mut(name)
            .ok_or_else(|| format!("unknown cvar '{name}'"))?;
        let next = match &entry.value {
            CvarValue::Bool(v) => CvarValue::Bool(!*v),
            CvarValue::Enum { value, choices } => {
                if choices.is_empty() {
                    return Err(format!("cvar '{name}' has no choices"));
                }
                let pos = choices
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(value))
                    .unwrap_or(0);
                let next_choice = choices[(pos + 1) % choices.len()];
                CvarValue::enum_val(next_choice, choices)
            }
            _ => {
                return Err(format!(
                    "cannot toggle '{name}': only bool and enum cvars can be toggled"
                ));
            }
        };
        entry.value = next.clone();
        entry.modified = entry.value != entry.saved_value;
        self.bump_revision();
        Ok(next)
    }

    pub fn reset(&mut self, name: &str) -> Result<CvarValue, String> {
        let entry = self
            .entries
            .get_mut(name)
            .ok_or_else(|| format!("unknown cvar '{name}'"))?;
        entry.value = entry.meta.default.clone();
        entry.modified = entry.value != entry.saved_value;
        let out = entry.value.clone();
        self.bump_revision();
        Ok(out)
    }

    pub fn reset_all(&mut self) -> Vec<(&'static str, CvarValue)> {
        let mut changed = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.modified || entry.value != entry.meta.default {
                entry.value = entry.meta.default.clone();
                entry.modified = entry.value != entry.saved_value;
                changed.push((entry.meta.name, entry.value.clone()));
            }
        }
        if !changed.is_empty() {
            self.bump_revision();
        }
        changed
    }

    pub fn patch_toml_text(&self, text: &str) -> Result<(String, Vec<String>), String> {
        struct PendingItem {
            key: &'static str,
            val: TomlValue,
            encoding: TomlEncoding,
            raw_value: CvarValue,
        }

        let mut by_table: BTreeMap<Vec<&'static str>, Vec<PendingItem>> = BTreeMap::new();
        let mut saved_labels = Vec::new();

        for entry in self.entries.values() {
            if !entry.modified {
                continue;
            }
            let Some(toml_key) = entry.meta.toml_key else {
                continue;
            };
            let Some(val) = toml_key.to_toml_value(&entry.value) else {
                continue;
            };
            saved_labels.push(format!(
                "[{}].{} = {}",
                toml_key.table.join("."),
                toml_key.key,
                val.repr()
            ));
            by_table
                .entry(toml_key.table.to_vec())
                .or_default()
                .push(PendingItem {
                    key: toml_key.key,
                    val,
                    encoding: toml_key.encoding,
                    raw_value: entry.value.clone(),
                });
        }

        if by_table.is_empty() {
            return Ok((text.to_owned(), Vec::new()));
        }

        let mut current = text.to_owned();
        for (table, items) in by_table {
            let mut pairs: Vec<(&str, TomlValue)> = Vec::with_capacity(items.len() + 2);
            for item in items {
                match item.encoding {
                    TomlEncoding::UiZoomSync => {
                        pairs.push((item.key, item.val.clone()));
                        let has_deprecated_ui_zoom = toml_edit::Document::parse(current.clone())
                            .ok()
                            .and_then(|doc| {
                                mandrake_conf::table_at(&doc, &table)?
                                    .get("ui_zoom")
                                    .map(toml_edit::Item::is_value)
                            })
                            .unwrap_or(false);
                        if has_deprecated_ui_zoom {
                            pairs.push(("ui_zoom", item.val));
                        }
                    }
                    TomlEncoding::WaterMode => {
                        let water_maps = match item.raw_value.as_str() {
                            Some("auto" | "low-auto") => {
                                mandrake_conf::compute_configured_water_maps(&current, None)
                            }
                            _ => Vec::new(),
                        };
                        let maps_val = TomlValue::Strs(water_maps);
                        saved_labels.push(format!(
                            "[{}].water_maps = {}",
                            table.join("."),
                            maps_val.repr()
                        ));
                        pairs.push((item.key, item.val));
                        pairs.push(("water_maps", maps_val));
                    }
                    _ => {
                        pairs.push((item.key, item.val));
                    }
                }
            }
            current = mandrake_conf::with_values(&current, &table, &pairs)?;
        }

        Ok((current, saved_labels))
    }

    pub fn clear_modified_saved(&mut self) {
        let mut any = false;
        for entry in self.entries.values_mut() {
            if entry.modified && entry.meta.toml_key.is_some() {
                entry.saved_value = entry.value.clone();
                entry.modified = false;
                any = true;
            }
        }
        if any {
            self.bump_revision();
        }
    }
}

pub fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => Err(format!(
            "invalid boolean '{other}' (expected true/false, on/off, or 1/0)"
        )),
    }
}

fn parse_value_for(meta: &CvarMeta, raw: &str) -> Result<CvarValue, String> {
    let trimmed = raw.trim();
    if let CvarBounds::FpsCap { max } = meta.bounds {
        let lower = trimmed.to_ascii_lowercase();
        if lower == "auto" {
            return Ok(CvarValue::String("auto".to_owned()));
        }
        if lower == "off" || lower == "0" {
            return Ok(CvarValue::String("off".to_owned()));
        }
        if let Ok(v) = lower.parse::<i32>() {
            if (1..=max).contains(&v) {
                return Ok(CvarValue::String(v.to_string()));
            }
            return Err(format!(
                "{} must be 'auto', 'off', 0, or between 1 and {max} (got {v})",
                meta.name
            ));
        }
        return Err(format!(
            "invalid value '{trimmed}' for {} (expected 'auto', 'off', 0, or 1..={max})",
            meta.name
        ));
    }
    match &meta.default {
        CvarValue::Bool(_) => Ok(CvarValue::Bool(parse_bool(trimmed)?)),
        CvarValue::Int(_) => {
            let v: i32 = trimmed
                .parse()
                .map_err(|_| format!("invalid integer '{trimmed}' for {}", meta.name))?;
            if let CvarBounds::IntRange { min, max } = meta.bounds
                && !(min..=max).contains(&v)
            {
                return Err(format!(
                    "{} must be between {min} and {max} (got {v})",
                    meta.name
                ));
            }
            let final_v = if meta.name == "display.ui_zoom" {
                i32::from(mandrake_conf::snap_zoom_pct(i64::from(v)))
            } else {
                v
            };
            Ok(CvarValue::Int(final_v))
        }
        CvarValue::Float(_) => {
            let v: f32 = trimmed
                .parse()
                .map_err(|_| format!("invalid number '{trimmed}' for {}", meta.name))?;
            if !v.is_finite() {
                return Err(format!("{} must be a finite number", meta.name));
            }
            if let CvarBounds::FloatRange { min, max } = meta.bounds
                && !(min..=max).contains(&v)
            {
                return Err(format!(
                    "{} must be between {min} and {max} (got {v})",
                    meta.name
                ));
            }
            Ok(CvarValue::Float(v))
        }
        CvarValue::String(_) => Ok(CvarValue::String(trimmed.to_owned())),
        CvarValue::Enum { choices, .. } => {
            let lower = trimmed.to_ascii_lowercase();
            let candidate = if meta.name == "render.sampling" && lower == "software" {
                "nearest"
            } else {
                lower.as_str()
            };
            if let Some(&matched) = choices.iter().find(|c| c.eq_ignore_ascii_case(candidate)) {
                Ok(CvarValue::enum_val(matched, choices))
            } else {
                Err(format!(
                    "invalid value '{trimmed}' for {} (expected: {})",
                    meta.name,
                    choices.join(", ")
                ))
            }
        }
    }
}
