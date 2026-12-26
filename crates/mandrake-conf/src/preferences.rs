use std::collections::BTreeSet;

use crate::toml_patch::{Value, remove_keys, table_at, with_values};
use crate::{DEFAULT_CONF_TOML, MODERNRETRO_TEMPLATE_TOML, ORIGINAL_TEMPLATE_TOML};

pub const RESOLUTION_SCALE_MIN: u16 = 25;
pub const RESOLUTION_SCALE_MAX: u16 = 200;
pub const RESOLUTION_SCALE_DEFAULT: u16 = 100;
pub const NIGHT_BRIGHTNESS_MIN: i16 = -50;
pub const NIGHT_BRIGHTNESS_MAX: i16 = 100;
pub const NIGHT_BRIGHTNESS_STEP: i16 = 10;
pub const NIGHT_BRIGHTNESS_DEFAULT: i16 = 0;
pub const STREAM_BUDGET_TENTHS_MIN: u16 = 5;
pub const STREAM_BUDGET_TENTHS_MAX: u16 = 640;
pub const STREAM_BUDGET_TENTHS_DEFAULT: u16 = 40;
pub const ASYNC_STREAMING_DEFAULT: bool = true;
pub const SOUND_3D_DEFAULT: bool = true;
pub const HRTF_DEFAULT: bool = false;

const CUSTOM_PREFIX: &str = "mandrake.";
const CUSTOM_SUFFIX: &str = ".toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferencesPreset {
    ModernRetro,
    TwiceBornHd,
    Original,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiScalePref {
    Native,
    Pct100,
    Pct125,
    Pct150,
    Pct175,
    #[default]
    Pct200,
    Pct250,
    Pct300,
    Pct400,
    Fit768p,
}

impl UiScalePref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::Pct100 => "100%",
            Self::Pct125 => "125%",
            Self::Pct150 => "150%",
            Self::Pct175 => "175%",
            Self::Pct200 => "200%",
            Self::Pct250 => "250%",
            Self::Pct300 => "300%",
            Self::Pct400 => "400%",
            Self::Fit768p => "768p",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiFilterPref {
    #[default]
    Lanczos2,
    Sharp,
    Linear,
    Nearest,
}

impl UiFilterPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lanczos2 => "Lanczos2",
            Self::Sharp => "Sharp",
            Self::Linear => "Linear",
            Self::Nearest => "Nearest",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpriteFilterPref {
    #[default]
    Sharp,
    Linear,
    Lanczos2,
    Nearest,
}

impl SpriteFilterPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sharp => "Sharp",
            Self::Linear => "Linear",
            Self::Lanczos2 => "Lanczos2",
            Self::Nearest => "Nearest",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SamplingPref {
    #[default]
    Software,
    Linear,
    Bicubic,
    Sharp,
}

impl SamplingPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Software => "Software",
            Self::Linear => "Linear",
            Self::Bicubic => "Bicubic",
            Self::Sharp => "Sharp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FogPref {
    #[default]
    On,
    Engine,
    Off,
}

impl FogPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Engine => "Engine",
            Self::Off => "Off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnhancedWaterPref {
    Off,
    LowDemoMaps,
    LowAllMaps,
    #[default]
    DemoMaps,
    AllMaps,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AoPref {
    Off,
    #[default]
    Low,
    High,
}

impl AoPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Low => "Low",
            Self::High => "High",
        }
    }

    pub const fn as_toml_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "false" => Some(Self::Off),
            "low" | "on" | "true" => Some(Self::Low),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FirePref {
    #[default]
    Off,
    Enhanced,
}

impl FirePref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Enhanced => "Enhanced",
        }
    }

    pub const fn as_toml_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Enhanced => "enhanced",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "false" => Some(Self::Off),
            "enhanced" | "on" | "true" => Some(Self::Enhanced),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FpsCapPref {
    #[default]
    Auto,
    Fps60,
    Fps120,
    Fps144,
    Fps240,
    Off,
}

impl FpsCapPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Fps60 => "60",
            Self::Fps120 => "120",
            Self::Fps144 => "144",
            Self::Fps240 => "240",
            Self::Off => "Off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HdrPref {
    #[default]
    Auto,
    On,
    Off,
}

impl HdrPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReverbPref {
    #[default]
    Auto,
    On,
    Off,
}

impl ReverbPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Map Presets Only)",
            Self::On => "On (Full EAX)",
            Self::Off => "Off",
        }
    }

    pub const fn as_toml_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "on" | "true" => Some(Self::On),
            "off" | "false" => Some(Self::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TflSoundRulesPref {
    #[default]
    Myth2,
    Tfl,
}

impl TflSoundRulesPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth2 => "Myth II",
            Self::Tfl => "TFL 1.5",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MenuArtPref {
    #[default]
    Art800x600,
    Stock,
    Plugin(String),
}

impl MenuArtPref {
    pub fn label(&self) -> &str {
        match self {
            Self::Art800x600 => "800x600",
            Self::Stock => "Stock",
            Self::Plugin(name) => name.as_str(),
        }
    }

    pub fn toml_value(&self) -> &str {
        match self {
            Self::Art800x600 => "800x600",
            Self::Stock => "stock",
            Self::Plugin(name) => name.as_str(),
        }
    }

    pub fn from_toml_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.eq_ignore_ascii_case("800x600") {
            Some(Self::Art800x600)
        } else if trimmed.eq_ignore_ascii_case("stock") {
            Some(Self::Stock)
        } else {
            Some(Self::Plugin(raw.to_owned()))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CutsceneFilterPref {
    #[default]
    Fsr1,
    Sharp,
    Lanczos2,
    Linear,
    Nearest,
}

impl CutsceneFilterPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fsr1 => "FSR1",
            Self::Sharp => "Sharp",
            Self::Lanczos2 => "Lanczos2",
            Self::Linear => "Linear",
            Self::Nearest => "Nearest",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TflStatusBarPref {
    Original,
    #[default]
    FitWidth,
}

impl TflStatusBarPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::FitWidth => "Fit Width",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TflSelectionPref {
    #[default]
    Myth2,
    Tfl,
}

impl TflSelectionPref {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth2 => "Myth II",
            Self::Tfl => "TFL 1.5",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesState {
    pub fullscreen: bool,
    pub ui_scale: UiScalePref,
    pub resolution_scale_pct: u16,
    pub ui_filter: UiFilterPref,
    pub sprite_filter: SpriteFilterPref,
    pub sampling: SamplingPref,
    pub lighting: bool,
    pub night_brightness: i16,
    pub fog: FogPref,
    pub ao: AoPref,
    pub enhanced_water: EnhancedWaterPref,
    pub fire: FirePref,
    pub detail_textures: bool,
    pub hd_sprites: bool,
    pub async_streaming: bool,
    pub stream_budget_mb_tenths: u16,
    pub detail_shadows: bool,
    pub vsync: bool,
    pub fps_cap: FpsCapPref,
    pub hdr: HdrPref,
    pub ten_bit: bool,

    pub master_volume_pct: u16,
    pub sound_3d: bool,
    pub hrtf: bool,
    pub reverb: ReverbPref,
    pub tfl_sound_rules: TflSoundRulesPref,

    pub status_bar_visible: bool,
    pub control_bar: bool,
    pub menu_art: MenuArtPref,
    pub cutscene_filter: CutsceneFilterPref,
    pub cutscene_hd: bool,
    pub tfl_status_bar: TflStatusBarPref,
    pub tfl_selection: TflSelectionPref,
    pub tfl_smoothing: bool,
    pub tfl_sprite_interpolation: bool,
    pub tfl_hover_frames: bool,
    pub m3_ragdolls: bool,
}

impl Default for PreferencesState {
    fn default() -> Self {
        shipped_base_preferences()
    }
}

impl PreferencesState {
    pub const fn preset(&self) -> PreferencesPreset {
        if matches!(
            (
                self.ui_scale,
                self.ui_filter,
                self.sprite_filter,
                self.sampling,
                self.lighting,
                self.fog,
                self.ao,
                self.enhanced_water,
                self.fire,
                self.detail_textures,
                self.hd_sprites,
                self.detail_shadows,
            ),
            (
                UiScalePref::Pct200,
                UiFilterPref::Lanczos2,
                SpriteFilterPref::Sharp,
                SamplingPref::Software,
                true,
                FogPref::On,
                AoPref::Off,
                EnhancedWaterPref::DemoMaps,
                FirePref::Enhanced,
                false,
                false,
                true,
            )
        ) {
            PreferencesPreset::ModernRetro
        } else if matches!(
            (
                self.ui_scale,
                self.ui_filter,
                self.sprite_filter,
                self.sampling,
                self.lighting,
                self.fog,
                self.ao,
                self.enhanced_water,
                self.fire,
                self.detail_textures,
                self.hd_sprites,
                self.detail_shadows,
            ),
            (
                UiScalePref::Pct200,
                UiFilterPref::Lanczos2,
                SpriteFilterPref::Sharp,
                SamplingPref::Software,
                true,
                FogPref::On,
                AoPref::Off,
                EnhancedWaterPref::DemoMaps,
                FirePref::Enhanced,
                true,
                true,
                true,
            )
        ) {
            PreferencesPreset::TwiceBornHd
        } else if matches!(
            (
                self.ui_scale,
                self.ui_filter,
                self.sprite_filter,
                self.sampling,
                self.lighting,
                self.fog,
                self.ao,
                self.enhanced_water,
                self.fire,
                self.detail_textures,
                self.hd_sprites,
                self.detail_shadows,
            ),
            (
                UiScalePref::Native,
                UiFilterPref::Nearest,
                SpriteFilterPref::Linear,
                SamplingPref::Linear,
                false,
                FogPref::Engine,
                AoPref::Off,
                EnhancedWaterPref::DemoMaps,
                FirePref::Off,
                false,
                false,
                false,
            )
        ) {
            PreferencesPreset::Original
        } else {
            PreferencesPreset::Custom
        }
    }
}

pub fn shipped_base_preferences() -> PreferencesState {
    PreferencesState {
        fullscreen: true,
        ui_scale: UiScalePref::Native,
        resolution_scale_pct: RESOLUTION_SCALE_DEFAULT,
        ui_filter: UiFilterPref::Lanczos2,
        sprite_filter: SpriteFilterPref::Sharp,
        sampling: SamplingPref::Software,
        lighting: true,
        night_brightness: NIGHT_BRIGHTNESS_DEFAULT,
        fog: FogPref::On,
        ao: AoPref::Off,
        enhanced_water: EnhancedWaterPref::Off,
        fire: FirePref::Off,
        detail_textures: false,
        hd_sprites: false,
        async_streaming: ASYNC_STREAMING_DEFAULT,
        stream_budget_mb_tenths: STREAM_BUDGET_TENTHS_DEFAULT,
        detail_shadows: true,
        vsync: false,
        fps_cap: FpsCapPref::Auto,
        hdr: HdrPref::Auto,
        ten_bit: true,
        master_volume_pct: 100,
        sound_3d: SOUND_3D_DEFAULT,
        hrtf: HRTF_DEFAULT,
        reverb: ReverbPref::Auto,
        tfl_sound_rules: TflSoundRulesPref::Myth2,
        status_bar_visible: true,
        control_bar: true,
        menu_art: MenuArtPref::Art800x600,
        cutscene_filter: CutsceneFilterPref::Fsr1,
        cutscene_hd: true,
        tfl_status_bar: TflStatusBarPref::Original,
        tfl_selection: TflSelectionPref::Myth2,
        tfl_smoothing: true,
        tfl_sprite_interpolation: true,
        tfl_hover_frames: true,
        m3_ragdolls: false,
    }
}

fn parse_switch(item: Option<&toml_edit::Item>) -> Option<bool> {
    let item = item?;
    if let Some(b) = item.as_bool() {
        return Some(b);
    }
    match item.as_str()?.to_ascii_lowercase().as_str() {
        "on" | "true" => Some(true),
        "off" | "false" => Some(false),
        _ => None,
    }
}

pub const UI_ZOOM_LEVELS: [u16; 8] = [100, 125, 150, 175, 200, 250, 300, 400];

pub const fn snap_zoom_pct(pct: i64) -> u16 {
    match pct {
        ..=112 => 100,
        113..=137 => 125,
        138..=162 => 150,
        163..=187 => 175,
        188..=225 => 200,
        226..=275 => 250,
        276..=349 => 300,
        _ => 400,
    }
}

fn snap_ui_scale_pct(pct: i64) -> UiScalePref {
    match snap_zoom_pct(pct) {
        100 => UiScalePref::Pct100,
        125 => UiScalePref::Pct125,
        150 => UiScalePref::Pct150,
        175 => UiScalePref::Pct175,
        200 => UiScalePref::Pct200,
        250 => UiScalePref::Pct250,
        300 => UiScalePref::Pct300,
        _ => UiScalePref::Pct400,
    }
}

fn parse_ui_scale(item: Option<&toml_edit::Item>) -> Option<UiScalePref> {
    let item = item?;
    if let Some(i) = item.as_integer() {
        return Some(snap_ui_scale_pct(i));
    }
    if let Some(f) = item.as_float() {
        let pct = if f <= 10.0 {
            (f * 100.0).round() as i64
        } else {
            f.round() as i64
        };
        return Some(snap_ui_scale_pct(pct));
    }
    let s = item.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "native" => Some(UiScalePref::Native),
        "768p" => Some(UiScalePref::Fit768p),
        _ => {
            if let Ok(i) = s.trim_end_matches('%').parse::<i64>() {
                Some(snap_ui_scale_pct(i))
            } else if let Ok(f) = s.parse::<f64>() {
                let pct = if f <= 10.0 {
                    (f * 100.0).round() as i64
                } else {
                    f.round() as i64
                };
                Some(snap_ui_scale_pct(pct))
            } else {
                None
            }
        }
    }
}

fn parse_fps_cap(item: Option<&toml_edit::Item>) -> Option<FpsCapPref> {
    let item = item?;
    if let Some(i) = item.as_integer() {
        return Some(match i {
            ..=0 => FpsCapPref::Off,
            1..=90 => FpsCapPref::Fps60,
            91..=132 => FpsCapPref::Fps120,
            133..=192 => FpsCapPref::Fps144,
            _ => FpsCapPref::Fps240,
        });
    }
    let s = item.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "auto" => Some(FpsCapPref::Auto),
        "off" => Some(FpsCapPref::Off),
        _ => s.parse::<i64>().ok().map(|i| match i {
            ..=0 => FpsCapPref::Off,
            1..=90 => FpsCapPref::Fps60,
            91..=132 => FpsCapPref::Fps120,
            133..=192 => FpsCapPref::Fps144,
            _ => FpsCapPref::Fps240,
        }),
    }
}

pub fn parse_resolution_scale_str(raw: &str) -> Option<u16> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "native" {
        return Some(RESOLUTION_SCALE_DEFAULT);
    }
    if let Some(pct_str) = s.strip_suffix('%') {
        let f = pct_str.trim().parse::<f64>().ok()?;
        if f.is_finite()
            && (f64::from(RESOLUTION_SCALE_MIN)..=f64::from(RESOLUTION_SCALE_MAX)).contains(&f)
        {
            return Some((f.round() as u16).clamp(RESOLUTION_SCALE_MIN, RESOLUTION_SCALE_MAX));
        }
        return None;
    }
    if let Ok(i) = s.parse::<i64>() {
        return (i64::from(RESOLUTION_SCALE_MIN)..=i64::from(RESOLUTION_SCALE_MAX))
            .contains(&i)
            .then_some(i as u16);
    }
    let f = s.parse::<f64>().ok()?;
    parse_resolution_scale_float(f)
}

fn parse_resolution_scale_float(f: f64) -> Option<u16> {
    if !f.is_finite() {
        return None;
    }
    let min_factor = f64::from(RESOLUTION_SCALE_MIN) / 100.0;
    let max_factor = f64::from(RESOLUTION_SCALE_MAX) / 100.0;
    if (min_factor..=max_factor).contains(&f) {
        Some(((f * 100.0).round() as u16).clamp(RESOLUTION_SCALE_MIN, RESOLUTION_SCALE_MAX))
    } else if (f64::from(RESOLUTION_SCALE_MIN)..=f64::from(RESOLUTION_SCALE_MAX)).contains(&f) {
        Some((f.round() as u16).clamp(RESOLUTION_SCALE_MIN, RESOLUTION_SCALE_MAX))
    } else {
        None
    }
}

pub fn parse_resolution_scale_item(item: Option<&toml_edit::Item>) -> Option<u16> {
    let item = item?;
    if let Some(i) = item.as_integer() {
        return (i64::from(RESOLUTION_SCALE_MIN)..=i64::from(RESOLUTION_SCALE_MAX))
            .contains(&i)
            .then_some(i as u16);
    }
    if let Some(f) = item.as_float() {
        return parse_resolution_scale_float(f);
    }
    parse_resolution_scale_str(item.as_str()?)
}

pub fn read_resolution_scale(text: &str) -> u16 {
    let Ok(doc) = toml_edit::Document::parse(text.to_owned()) else {
        return RESOLUTION_SCALE_DEFAULT;
    };
    table_at(&doc, &["display"])
        .and_then(|display| parse_resolution_scale_item(display.get("resolution_scale")))
        .unwrap_or(RESOLUTION_SCALE_DEFAULT)
}

pub fn clamp_night_brightness(pct: i16) -> i16 {
    pct.clamp(NIGHT_BRIGHTNESS_MIN, NIGHT_BRIGHTNESS_MAX)
}

pub fn step_night_brightness(current: i16, delta: i16) -> i16 {
    clamp_night_brightness(current.saturating_add(delta))
}

pub fn format_night_brightness_label(pct: i16) -> String {
    let pct = clamp_night_brightness(pct);
    if pct == 0 {
        "Default (0%)".to_owned()
    } else if pct > 0 {
        format!("+{pct}%")
    } else {
        format!("{pct}%")
    }
}

pub fn parse_night_brightness_str(raw: &str) -> Option<i16> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("default") {
        return Some(NIGHT_BRIGHTNESS_DEFAULT);
    }
    let body = s.strip_suffix('%').unwrap_or(s).trim();
    let v = body.parse::<i64>().ok()?;
    (i64::from(NIGHT_BRIGHTNESS_MIN)..=i64::from(NIGHT_BRIGHTNESS_MAX))
        .contains(&v)
        .then_some(v as i16)
}

pub fn parse_night_brightness_item(item: Option<&toml_edit::Item>) -> Option<i16> {
    let item = item?;
    if let Some(i) = item.as_integer() {
        return (i64::from(NIGHT_BRIGHTNESS_MIN)..=i64::from(NIGHT_BRIGHTNESS_MAX))
            .contains(&i)
            .then_some(i as i16);
    }
    parse_night_brightness_str(item.as_str()?)
}

pub fn parse_stream_budget_tenths_item(item: Option<&toml_edit::Item>) -> Option<u16> {
    let item = item?;
    let raw = if let Some(f) = item.as_float() {
        f
    } else if let Some(i) = item.as_integer() {
        i as f64
    } else {
        item.as_str()?.trim().parse::<f64>().ok()?
    };
    if !raw.is_finite() {
        return None;
    }
    let min_mb = f64::from(STREAM_BUDGET_TENTHS_MIN) / 10.0;
    let max_mb = f64::from(STREAM_BUDGET_TENTHS_MAX) / 10.0;
    let clamped = raw.clamp(min_mb, max_mb);
    Some(
        ((clamped * 10.0).round() as u16).clamp(STREAM_BUDGET_TENTHS_MIN, STREAM_BUDGET_TENTHS_MAX),
    )
}

pub fn write_resolution_scale(text: &str, pct: u16) -> Result<String, String> {
    let clamped = pct.clamp(RESOLUTION_SCALE_MIN, RESOLUTION_SCALE_MAX);
    with_values(
        text,
        &["display"],
        &[("resolution_scale", Value::Int(i64::from(clamped)))],
    )
}

pub fn read_preferences(text: &str) -> Result<PreferencesState, String> {
    let doc = toml_edit::Document::parse(text.to_owned()).map_err(|e| e.message().to_owned())?;
    let mut prefs = shipped_base_preferences();

    if let Some(display) = table_at(&doc, &["display"]) {
        if let Some(s) = display.get("sampling").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "software" => prefs.sampling = SamplingPref::Software,
                "linear" => prefs.sampling = SamplingPref::Linear,
                "bicubic" => prefs.sampling = SamplingPref::Bicubic,
                "sharp" => prefs.sampling = SamplingPref::Sharp,
                _ => {}
            }
        }
        if prefs.sampling == SamplingPref::Linear {
            prefs.sprite_filter = SpriteFilterPref::Linear;
            prefs.fog = FogPref::Engine;
            prefs.ao = AoPref::Off;
        }
        if let Some(scale) = parse_ui_scale(display.get("ui_scale"))
            .or_else(|| parse_ui_scale(display.get("ui_zoom")))
        {
            prefs.ui_scale = scale;
        }
        if let Some(pct) = parse_resolution_scale_item(display.get("resolution_scale")) {
            prefs.resolution_scale_pct = pct;
        }
        if let Some(s) = display.get("ui_filter").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "lanczos2" => prefs.ui_filter = UiFilterPref::Lanczos2,
                "sharp" => prefs.ui_filter = UiFilterPref::Sharp,
                "linear" => prefs.ui_filter = UiFilterPref::Linear,
                "nearest" => prefs.ui_filter = UiFilterPref::Nearest,
                _ => {}
            }
        }
        if let Some(s) = display.get("sprite_filter").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "sharp" => prefs.sprite_filter = SpriteFilterPref::Sharp,
                "linear" => prefs.sprite_filter = SpriteFilterPref::Linear,
                "lanczos2" => prefs.sprite_filter = SpriteFilterPref::Lanczos2,
                "nearest" => prefs.sprite_filter = SpriteFilterPref::Nearest,
                _ => {}
            }
        }
        if let Some(v) = parse_switch(display.get("lighting")) {
            prefs.lighting = v;
        }
        if let Some(pct) = parse_night_brightness_item(display.get("night_brightness")) {
            prefs.night_brightness = pct;
        }
        if let Some(item) = display.get("fog") {
            if let Some(b) = item.as_bool() {
                prefs.fog = if b { FogPref::On } else { FogPref::Off };
            } else if let Some(s) = item.as_str() {
                match s.to_ascii_lowercase().as_str() {
                    "on" => prefs.fog = FogPref::On,
                    "engine" => prefs.fog = FogPref::Engine,
                    "off" => prefs.fog = FogPref::Off,
                    _ => {}
                }
            }
        }
        if let Some(item) = display.get("water") {
            let has_maps = display
                .get("water_maps")
                .and_then(|i| i.as_array())
                .is_some_and(|a| !a.is_empty());
            if item
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("enhanced"))
                || item.as_bool() == Some(true)
            {
                prefs.enhanced_water = if has_maps {
                    EnhancedWaterPref::DemoMaps
                } else {
                    EnhancedWaterPref::AllMaps
                };
            } else if item.as_str().is_some_and(|s| s.eq_ignore_ascii_case("low")) {
                prefs.enhanced_water = if has_maps {
                    EnhancedWaterPref::LowDemoMaps
                } else {
                    EnhancedWaterPref::LowAllMaps
                };
            } else {
                prefs.enhanced_water = EnhancedWaterPref::Off;
            }
        }
        if let Some(item) = display.get("ao") {
            if let Some(b) = item.as_bool() {
                prefs.ao = if b { AoPref::Low } else { AoPref::Off };
            } else if let Some(s) = item.as_str()
                && let Some(parsed) = AoPref::parse(s)
            {
                prefs.ao = parsed;
            }
        }
        if let Some(item) = display.get("fire") {
            if let Some(b) = item.as_bool() {
                prefs.fire = if b { FirePref::Enhanced } else { FirePref::Off };
            } else if let Some(s) = item.as_str()
                && let Some(parsed) = FirePref::parse(s)
            {
                prefs.fire = parsed;
            }
        }
        if let Some(v) = parse_switch(display.get("detail_textures")) {
            prefs.detail_textures = v;
        }
        if let Some(v) = parse_switch(display.get("hd_sprites")) {
            prefs.hd_sprites = v;
        }
        if let Some(v) = parse_switch(display.get("async_streaming")) {
            prefs.async_streaming = v;
        }
        if let Some(tenths) = parse_stream_budget_tenths_item(display.get("stream_budget_mb")) {
            prefs.stream_budget_mb_tenths = tenths;
        }
        if let Some(v) = parse_switch(display.get("detail_shadows")) {
            prefs.detail_shadows = v;
        }
        if let Some(v) = parse_switch(display.get("vsync")) {
            prefs.vsync = v;
        }
        if let Some(cap) = parse_fps_cap(display.get("fps_cap")) {
            prefs.fps_cap = cap;
        }
        if let Some(item) = display.get("hdr") {
            if let Some(b) = item.as_bool() {
                prefs.hdr = if b { HdrPref::On } else { HdrPref::Off };
            } else if let Some(s) = item.as_str() {
                match s.to_ascii_lowercase().as_str() {
                    "auto" => prefs.hdr = HdrPref::Auto,
                    "on" => prefs.hdr = HdrPref::On,
                    "off" => prefs.hdr = HdrPref::Off,
                    _ => {}
                }
            }
        }
        if let Some(v) = parse_switch(display.get("ten_bit")) {
            prefs.ten_bit = v;
        }
    }

    if let Some(tfl) = table_at(&doc, &["display", "tfl"]) {
        if let Some(v) = parse_switch(tfl.get("smoothing")) {
            prefs.tfl_smoothing = v;
        }
        if let Some(v) = parse_switch(tfl.get("sprite_interpolation")) {
            prefs.tfl_sprite_interpolation = v;
        }
        if let Some(v) = parse_switch(tfl.get("hover_frames")) {
            prefs.tfl_hover_frames = v;
        }
        if let Some(s) = tfl.get("sound_rules").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "myth2" => prefs.tfl_sound_rules = TflSoundRulesPref::Myth2,
                "tfl" => prefs.tfl_sound_rules = TflSoundRulesPref::Tfl,
                _ => {}
            }
        }
    }

    if let Some(m3) = table_at(&doc, &["display", "m3"])
        && let Some(v) = parse_switch(m3.get("ragdolls"))
    {
        prefs.m3_ragdolls = v;
    }

    if let Some(sound) = table_at(&doc, &["sound"]) {
        if let Some(item) = sound.get("volume")
            && let Some(v) = item
                .as_float()
                .or_else(|| item.as_integer().map(|i| i as f64))
        {
            prefs.master_volume_pct = (v.clamp(0.0, 1.5) * 100.0).round() as u16;
        }
        if let Some(v) = parse_switch(sound.get("sound_3d")) {
            prefs.sound_3d = v;
        } else if sound
            .get("sound_3d")
            .and_then(|i| i.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("hrtf"))
        {
            prefs.sound_3d = true;
            prefs.hrtf = true;
        }
        if let Some(v) = parse_switch(sound.get("hrtf")) {
            prefs.hrtf = v;
        }
        if let Some(item) = sound.get("reverb") {
            if let Some(b) = item.as_bool() {
                prefs.reverb = if b { ReverbPref::On } else { ReverbPref::Off };
            } else if let Some(s) = item.as_str()
                && let Some(parsed) = ReverbPref::parse(s)
            {
                prefs.reverb = parsed;
            }
        }
    }

    if let Some(iface) = table_at(&doc, &["interface"]) {
        if let Some(v) = iface.get("fullscreen").and_then(|i| i.as_bool()) {
            prefs.fullscreen = v;
        }
        if let Some(v) = iface.get("status_bar_visible").and_then(|i| i.as_bool()) {
            prefs.status_bar_visible = v;
        }
        if let Some(v) = iface.get("control_bar").and_then(|i| i.as_bool()) {
            prefs.control_bar = v;
        }
        if let Some(s) = iface.get("menu_art").and_then(|i| i.as_str())
            && let Some(art) = MenuArtPref::from_toml_str(s)
        {
            prefs.menu_art = art;
        }
        if let Some(s) = iface.get("cutscene_filter").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "fsr1" => prefs.cutscene_filter = CutsceneFilterPref::Fsr1,
                "sharp" => prefs.cutscene_filter = CutsceneFilterPref::Sharp,
                "lanczos2" => prefs.cutscene_filter = CutsceneFilterPref::Lanczos2,
                "linear" => prefs.cutscene_filter = CutsceneFilterPref::Linear,
                "nearest" => prefs.cutscene_filter = CutsceneFilterPref::Nearest,
                _ => {}
            }
        }
        if let Some(v) = iface.get("cutscene_hd").and_then(|i| i.as_bool()) {
            prefs.cutscene_hd = v;
        }
        if let Some(s) = iface.get("status_bar").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "original" => prefs.tfl_status_bar = TflStatusBarPref::Original,
                "fit_width" => prefs.tfl_status_bar = TflStatusBarPref::FitWidth,
                _ => {}
            }
        }
        if let Some(s) = iface.get("selection").and_then(|i| i.as_str()) {
            match s.to_ascii_lowercase().as_str() {
                "myth2" => prefs.tfl_selection = TflSelectionPref::Myth2,
                "tfl" => prefs.tfl_selection = TflSelectionPref::Tfl,
                _ => {}
            }
        }
    }

    Ok(prefs)
}

pub fn extract_water_map_ids(toml_text: &str) -> Vec<String> {
    let Ok(doc) = toml_edit::Document::parse(toml_text.to_owned()) else {
        return Vec::new();
    };
    let Some(map_table) = table_at(&doc, &["water", "map"]) else {
        return Vec::new();
    };
    let ids: BTreeSet<String> = map_table
        .iter()
        .filter(|(_, item)| item.is_table())
        .map(|(k, _)| k.trim().to_owned())
        .filter(|k| !k.is_empty())
        .collect();
    ids.into_iter().collect()
}

pub fn shipped_water_map_ids() -> Vec<String> {
    extract_water_map_ids(DEFAULT_CONF_TOML)
}

pub fn extract_display_water_maps(toml_text: &str) -> Vec<String> {
    let Ok(doc) = toml_edit::Document::parse(toml_text.to_owned()) else {
        return Vec::new();
    };
    let Some(arr) = table_at(&doc, &["display"])
        .and_then(|d| d.get("water_maps"))
        .and_then(|i| i.as_array())
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn compute_configured_water_maps(
    preset_toml: &str,
    previous_preset_toml: Option<&str>,
) -> Vec<String> {
    let mut ids: BTreeSet<String> = shipped_water_map_ids().into_iter().collect();
    let new_blocks: BTreeSet<String> = extract_water_map_ids(preset_toml).into_iter().collect();
    ids.extend(new_blocks.iter().cloned());

    let old_blocks: BTreeSet<String> = previous_preset_toml
        .map(|t| extract_water_map_ids(t).into_iter().collect())
        .unwrap_or_default();
    let existing_list = extract_display_water_maps(previous_preset_toml.unwrap_or(preset_toml));
    for id in existing_list {
        if !old_blocks.contains(&id) || new_blocks.contains(&id) {
            ids.insert(id);
        }
    }
    ids.into_iter().collect()
}

pub fn sync_configured_water_maps_after_per_map(
    existing_toml: &str,
    merged_toml: &str,
) -> Result<String, String> {
    let prefs = read_preferences(merged_toml)?;
    if !matches!(
        prefs.enhanced_water,
        EnhancedWaterPref::DemoMaps | EnhancedWaterPref::LowDemoMaps
    ) {
        return Ok(merged_toml.to_owned());
    }
    let maps = compute_configured_water_maps(merged_toml, Some(existing_toml));
    with_values(
        merged_toml,
        &["display"],
        &[("water_maps", Value::Strs(maps))],
    )
}

pub fn write_preferences(text: &str, prefs: &PreferencesState) -> Result<String, String> {
    let doc = toml_edit::Document::parse(text.to_owned()).map_err(|e| e.message().to_owned())?;
    let has_ui_zoom = table_at(&doc, &["display"])
        .and_then(|d| d.get("ui_zoom"))
        .is_some_and(toml_edit::Item::is_value);
    let (ui_scale_val, ui_zoom_pct) = match prefs.ui_scale {
        UiScalePref::Native => (Value::Str("native".to_owned()), None),
        UiScalePref::Pct100 => (Value::Int(100), Some(100)),
        UiScalePref::Pct125 => (Value::Int(125), Some(125)),
        UiScalePref::Pct150 => (Value::Int(150), Some(150)),
        UiScalePref::Pct175 => (Value::Int(175), Some(175)),
        UiScalePref::Pct200 => (Value::Int(200), Some(200)),
        UiScalePref::Pct250 => (Value::Int(250), Some(250)),
        UiScalePref::Pct300 => (Value::Int(300), Some(300)),
        UiScalePref::Pct400 => (Value::Int(400), Some(400)),
        UiScalePref::Fit768p => (Value::Str("768p".to_owned()), None),
    };
    let ui_filter_str = match prefs.ui_filter {
        UiFilterPref::Lanczos2 => "lanczos2",
        UiFilterPref::Sharp => "sharp",
        UiFilterPref::Linear => "linear",
        UiFilterPref::Nearest => "nearest",
    };
    let sprite_filter_str = match prefs.sprite_filter {
        SpriteFilterPref::Sharp => "sharp",
        SpriteFilterPref::Linear => "linear",
        SpriteFilterPref::Lanczos2 => "lanczos2",
        SpriteFilterPref::Nearest => "nearest",
    };
    let sampling_str = match prefs.sampling {
        SamplingPref::Software => "software",
        SamplingPref::Linear => "linear",
        SamplingPref::Bicubic => "bicubic",
        SamplingPref::Sharp => "sharp",
    };
    let fog_str = match prefs.fog {
        FogPref::On => "on",
        FogPref::Engine => "engine",
        FogPref::Off => "off",
    };
    let (water_str, water_maps_val) = match prefs.enhanced_water {
        EnhancedWaterPref::Off => ("off", Value::Strs(Vec::new())),
        EnhancedWaterPref::LowDemoMaps => (
            "low",
            Value::Strs(compute_configured_water_maps(text, None)),
        ),
        EnhancedWaterPref::LowAllMaps => ("low", Value::Strs(Vec::new())),
        EnhancedWaterPref::DemoMaps => (
            "enhanced",
            Value::Strs(compute_configured_water_maps(text, None)),
        ),
        EnhancedWaterPref::AllMaps => ("enhanced", Value::Strs(Vec::new())),
    };
    let resolution_scale_val = Value::Int(i64::from(
        prefs
            .resolution_scale_pct
            .clamp(RESOLUTION_SCALE_MIN, RESOLUTION_SCALE_MAX),
    ));
    let fps_cap_val = match prefs.fps_cap {
        FpsCapPref::Auto => Value::Str("auto".to_owned()),
        FpsCapPref::Fps60 => Value::Int(60),
        FpsCapPref::Fps120 => Value::Int(120),
        FpsCapPref::Fps144 => Value::Int(144),
        FpsCapPref::Fps240 => Value::Int(240),
        FpsCapPref::Off => Value::Str("off".to_owned()),
    };
    let hdr_str = match prefs.hdr {
        HdrPref::Auto => "auto",
        HdrPref::On => "on",
        HdrPref::Off => "off",
    };
    let mut display_values = vec![
        ("ui_scale", ui_scale_val),
        ("resolution_scale", resolution_scale_val),
        ("ui_filter", Value::from(ui_filter_str)),
        ("sprite_filter", Value::from(sprite_filter_str)),
        ("sampling", Value::from(sampling_str)),
        (
            "lighting",
            Value::from(if prefs.lighting { "on" } else { "off" }),
        ),
        (
            "night_brightness",
            Value::Int(i64::from(clamp_night_brightness(prefs.night_brightness))),
        ),
        ("fog", Value::from(fog_str)),
        ("ao", Value::from(prefs.ao.as_toml_str())),
        ("water", Value::from(water_str)),
        ("water_maps", water_maps_val),
        ("fire", Value::from(prefs.fire.as_toml_str())),
        ("detail_textures", Value::from(prefs.detail_textures)),
        ("hd_sprites", Value::from(prefs.hd_sprites)),
        ("async_streaming", Value::Bool(prefs.async_streaming)),
        (
            "stream_budget_mb",
            Value::Float(
                f64::from(
                    prefs
                        .stream_budget_mb_tenths
                        .clamp(STREAM_BUDGET_TENTHS_MIN, STREAM_BUDGET_TENTHS_MAX),
                ) / 10.0,
            ),
        ),
        ("detail_shadows", Value::from(prefs.detail_shadows)),
        ("vsync", Value::from(prefs.vsync)),
        ("fps_cap", fps_cap_val),
        ("hdr", Value::from(hdr_str)),
        ("ten_bit", Value::from(prefs.ten_bit)),
    ];
    if has_ui_zoom && let Some(pct) = ui_zoom_pct {
        display_values.push(("ui_zoom", Value::Int(pct)));
    }

    let tfl_sound_str = match prefs.tfl_sound_rules {
        TflSoundRulesPref::Myth2 => "myth2",
        TflSoundRulesPref::Tfl => "tfl",
    };
    let display_tfl_values = [
        ("smoothing", Value::from(prefs.tfl_smoothing)),
        (
            "sprite_interpolation",
            Value::from(prefs.tfl_sprite_interpolation),
        ),
        ("hover_frames", Value::from(prefs.tfl_hover_frames)),
        ("sound_rules", Value::from(tfl_sound_str)),
    ];

    let display_m3_values = [("ragdolls", Value::from(prefs.m3_ragdolls))];

    let vol = f64::from(prefs.master_volume_pct.min(150)) / 100.0;
    let sound_values = [
        ("volume", Value::Float(vol)),
        ("sound_3d", Value::Bool(prefs.sound_3d)),
        ("hrtf", Value::Bool(prefs.hrtf)),
        ("reverb", Value::from(prefs.reverb.as_toml_str())),
    ];

    let menu_art_str = prefs.menu_art.toml_value();
    let cutscene_filter_str = match prefs.cutscene_filter {
        CutsceneFilterPref::Fsr1 => "fsr1",
        CutsceneFilterPref::Sharp => "sharp",
        CutsceneFilterPref::Lanczos2 => "lanczos2",
        CutsceneFilterPref::Linear => "linear",
        CutsceneFilterPref::Nearest => "nearest",
    };
    let status_bar_str = match prefs.tfl_status_bar {
        TflStatusBarPref::Original => "original",
        TflStatusBarPref::FitWidth => "fit_width",
    };
    let selection_str = match prefs.tfl_selection {
        TflSelectionPref::Myth2 => "myth2",
        TflSelectionPref::Tfl => "tfl",
    };
    let interface_values = [
        ("fullscreen", Value::from(prefs.fullscreen)),
        ("status_bar_visible", Value::from(prefs.status_bar_visible)),
        ("control_bar", Value::from(prefs.control_bar)),
        ("menu_art", Value::from(menu_art_str)),
        ("cutscene_filter", Value::from(cutscene_filter_str)),
        ("cutscene_hd", Value::from(prefs.cutscene_hd)),
        ("status_bar", Value::from(status_bar_str)),
        ("selection", Value::from(selection_str)),
    ];

    let out = with_values(text, &["display"], &display_values)?;
    let out = if has_ui_zoom && ui_zoom_pct.is_none() {
        remove_keys(&out, &["display"], &["ui_zoom"])?
    } else {
        out
    };
    let out = with_values(&out, &["display", "tfl"], &display_tfl_values)?;
    let out = with_values(&out, &["display", "m3"], &display_m3_values)?;
    let out = with_values(&out, &["sound"], &sound_values)?;
    with_values(&out, &["interface"], &interface_values)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShippedPreset {
    Original,
    ModernRetro,
    TwiceBornHd,
}

impl ShippedPreset {
    pub const ALL: [Self; 3] = [Self::Original, Self::ModernRetro, Self::TwiceBornHd];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::ModernRetro => "Modern-Retro",
            Self::TwiceBornHd => "Twice Born HD",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::ModernRetro => "modernretro",
            Self::TwiceBornHd => "twicebornhd",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "original" => Some(Self::Original),
            "modernretro" | "modern-retro" => Some(Self::ModernRetro),
            "twicebornhd" | "twice-born-hd" | "twice born hd" => Some(Self::TwiceBornHd),
            _ => None,
        }
    }

    pub fn template_toml(self) -> String {
        match self {
            Self::Original => ORIGINAL_TEMPLATE_TOML.to_owned(),
            Self::ModernRetro => MODERNRETRO_TEMPLATE_TOML.to_owned(),
            Self::TwiceBornHd => {
                let header = "# Mandrake: Twice Born HD preset (Modern-Retro with plugin detail textures and HD sprites).\n";
                let base = format!("{header}{MODERNRETRO_TEMPLATE_TOML}");
                with_values(
                    &base,
                    &["display"],
                    &[
                        ("detail_textures", Value::Bool(true)),
                        ("hd_sprites", Value::Bool(true)),
                    ],
                )
                .unwrap_or(base)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PresetId {
    Shipped(ShippedPreset),
    Custom(String),
}

impl Default for PresetId {
    fn default() -> Self {
        Self::Shipped(ShippedPreset::ModernRetro)
    }
}

impl PresetId {
    pub fn display_name(&self) -> String {
        match self {
            Self::Shipped(s) => s.label().to_owned(),
            Self::Custom(name) => name.clone(),
        }
    }

    pub fn is_shipped(&self) -> bool {
        matches!(self, Self::Shipped(_))
    }

    pub fn custom_name(&self) -> Option<&str> {
        match self {
            Self::Custom(name) => Some(name.as_str()),
            Self::Shipped(_) => None,
        }
    }

    pub fn serialize_key(&self) -> String {
        match self {
            Self::Shipped(s) => format!("shipped:{}", s.slug()),
            Self::Custom(name) => format!("custom:{name}"),
        }
    }

    pub fn parse_key(key: &str) -> Option<Self> {
        if let Some(slug) = key.strip_prefix("shipped:") {
            ShippedPreset::from_slug(slug).map(Self::Shipped)
        } else if let Some(name) = key.strip_prefix("custom:") {
            validate_custom_name(name).ok().map(Self::Custom)
        } else if let Some(shipped) = ShippedPreset::from_slug(key) {
            Some(Self::Shipped(shipped))
        } else {
            validate_custom_name(key).ok().map(Self::Custom)
        }
    }
}

pub fn validate_custom_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Preset name cannot be empty".to_owned());
    }
    if trimmed.len() > 64 {
        return Err("Preset name must be 64 characters or fewer".to_owned());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err(
            "Preset name may only contain letters, numbers, spaces, hyphens, and underscores"
                .to_owned(),
        );
    }
    if !trimmed.chars().any(|c| c.is_ascii_alphanumeric()) {
        return Err("Preset name must include at least one letter or number".to_owned());
    }
    Ok(trimmed.to_owned())
}

pub fn custom_preset_filename(name: &str) -> String {
    format!("{CUSTOM_PREFIX}{name}{CUSTOM_SUFFIX}")
}

pub fn parse_custom_preset_filename(file_name: &str) -> Option<String> {
    let inner = file_name
        .strip_prefix(CUSTOM_PREFIX)?
        .strip_suffix(CUSTOM_SUFFIX)?;
    if inner.is_empty() || inner.contains('.') {
        return None;
    }
    validate_custom_name(inner).ok()
}

pub fn shipped_preset_for_path(path: &std::path::Path) -> Option<ShippedPreset> {
    let parent_name = path.parent()?.file_name()?.to_str()?;
    if !parent_name.eq_ignore_ascii_case("shipped") {
        return None;
    }
    let file_name = path.file_name()?.to_str()?;
    let slug = file_name
        .strip_prefix(CUSTOM_PREFIX)?
        .strip_suffix(CUSTOM_SUFFIX)?;
    ShippedPreset::from_slug(slug)
}

pub fn is_launcher_shipped_preset_path(path: &std::path::Path) -> bool {
    shipped_preset_for_path(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_art_pref_variants_and_toml() {
        assert_eq!(MenuArtPref::Art800x600.label(), "800x600");
        assert_eq!(MenuArtPref::Stock.label(), "Stock");
        let custom = MenuArtPref::Plugin("Expansive Interface 1024x768".to_owned());
        assert_eq!(custom.label(), "Expansive Interface 1024x768");
        assert_eq!(custom.toml_value(), "Expansive Interface 1024x768");
        assert_eq!(
            MenuArtPref::from_toml_str("800x600"),
            Some(MenuArtPref::Art800x600)
        );
        assert_eq!(
            MenuArtPref::from_toml_str("stock"),
            Some(MenuArtPref::Stock)
        );
        assert_eq!(
            MenuArtPref::from_toml_str("Expansive Interface 1024x768"),
            Some(custom)
        );
        assert_eq!(MenuArtPref::from_toml_str(""), None);
        assert_eq!(MenuArtPref::from_toml_str("   "), None);
    }

    #[test]
    fn unified_preferences_round_trips_fire_resolution_scale_sound_3d_and_reverb() {
        let initial = "\
# Player header
[display]
sampling = \"software\"
resolution_scale = 75 # scale note
fire = \"off\" # fire note

[sound]
# Keep volume comment
volume = 0.85 # inline volume note
sound_3d = true # inline 3d note
hrtf = false # inline hrtf note
reverb = \"auto\" # inline reverb note
";
        let mut prefs = read_preferences(initial).expect("read initial");
        assert_eq!(prefs.resolution_scale_pct, 75);
        assert_eq!(prefs.fire, FirePref::Off);
        assert!(prefs.sound_3d);
        assert!(!prefs.hrtf);
        assert_eq!(prefs.reverb, ReverbPref::Auto);

        prefs.resolution_scale_pct = 150;
        prefs.fire = FirePref::Enhanced;
        prefs.sound_3d = false;
        prefs.hrtf = true;
        prefs.reverb = ReverbPref::On;
        prefs.m3_ragdolls = true;

        let patched = write_preferences(initial, &prefs).expect("write unified prefs");
        assert!(patched.contains("# Player header"));
        assert!(patched.contains("resolution_scale = 150 # scale note"));
        assert!(patched.contains("fire = \"enhanced\" # fire note"));
        assert!(patched.contains("# Keep volume comment"));
        assert!(patched.contains("sound_3d = false # inline 3d note"));
        assert!(patched.contains("hrtf = true # inline hrtf note"));
        assert!(patched.contains("reverb = \"on\" # inline reverb note"));

        let reloaded = read_preferences(&patched).expect("read back");
        assert_eq!(reloaded, prefs);

        let shorthand = read_preferences("[sound]\nsound_3d = \"hrtf\"\n").expect("shorthand");
        assert!(shorthand.sound_3d);
        assert!(shorthand.hrtf);
    }

    #[test]
    fn night_brightness_preferences_round_trip_clamp_and_format() {
        let initial = "\
# Display header
[display]
lighting = \"on\"
night_brightness = -20 # OLED night
";
        let mut prefs = read_preferences(initial).expect("read initial");
        assert_eq!(prefs.night_brightness, -20);
        assert_eq!(format_night_brightness_label(-20), "-20%");
        assert_eq!(format_night_brightness_label(0), "Default (0%)");
        assert_eq!(format_night_brightness_label(40), "+40%");

        prefs.night_brightness = step_night_brightness(prefs.night_brightness, 60);
        assert_eq!(prefs.night_brightness, 40);
        let patched = write_preferences(initial, &prefs).expect("write");
        assert!(patched.contains("# Display header"));
        assert!(patched.contains("night_brightness = 40 # OLED night"));
        assert_eq!(read_preferences(&patched).unwrap().night_brightness, 40);

        prefs.night_brightness = 999;
        let hi = write_preferences(&patched, &prefs).expect("write hi");
        assert_eq!(read_preferences(&hi).unwrap().night_brightness, 100);

        prefs.night_brightness = -999;
        let lo = write_preferences(&patched, &prefs).expect("write lo");
        assert_eq!(read_preferences(&lo).unwrap().night_brightness, -50);

        assert_eq!(parse_night_brightness_str("default"), Some(0));
        assert_eq!(parse_night_brightness_str("+30%"), Some(30));
        assert_eq!(parse_night_brightness_str("-50"), Some(-50));
        assert_eq!(parse_night_brightness_str("-51"), None);
        assert_eq!(parse_night_brightness_str("101"), None);
        assert_eq!(parse_night_brightness_str("bright"), None);

        for preset in ShippedPreset::ALL {
            let p = read_preferences(&preset.template_toml()).unwrap();
            assert_eq!(p.night_brightness, 0);
        }
    }

    #[test]
    fn fire_pref_parses_aliases_and_ignores_invalid() {
        assert_eq!(read_preferences("").unwrap().fire, FirePref::Off);
        for (raw, expected) in [
            ("\"off\"", FirePref::Off),
            ("\"enhanced\"", FirePref::Enhanced),
            ("\"ENHANCED\"", FirePref::Enhanced),
            ("\"on\"", FirePref::Enhanced),
            ("true", FirePref::Enhanced),
            ("false", FirePref::Off),
            ("123", FirePref::Off),
            ("\"wildfire\"", FirePref::Off),
        ] {
            let text = format!("[display]\nfire = {raw}\n");
            assert_eq!(read_preferences(&text).unwrap().fire, expected, "{raw}");
        }
    }

    #[test]
    fn shipped_presets_parse_to_expected_preset_kind() {
        let orig = read_preferences(&ShippedPreset::Original.template_toml()).unwrap();
        assert_eq!(orig.preset(), PreferencesPreset::Original);
        assert_eq!(orig.ao, AoPref::Off);
        assert_eq!(orig.fire, FirePref::Off);
        assert_eq!(orig.resolution_scale_pct, 100);
        assert!(orig.sound_3d);
        assert_eq!(orig.reverb, ReverbPref::Auto);

        let mr = read_preferences(&ShippedPreset::ModernRetro.template_toml()).unwrap();
        assert_eq!(mr.preset(), PreferencesPreset::ModernRetro);
        assert_eq!(mr.ao, AoPref::Off);
        assert_eq!(mr.fire, FirePref::Enhanced);

        let tb = read_preferences(&ShippedPreset::TwiceBornHd.template_toml()).unwrap();
        assert_eq!(tb.preset(), PreferencesPreset::TwiceBornHd);
        assert_eq!(tb.ao, AoPref::Off);
        assert_eq!(tb.fire, FirePref::Enhanced);
    }

    #[test]
    fn ao_pref_parses_aliases_and_ignores_invalid() {
        assert_eq!(read_preferences("").unwrap().ao, AoPref::Off);
        for (raw, expected) in [
            ("\"off\"", AoPref::Off),
            ("\"low\"", AoPref::Low),
            ("\"HIGH\"", AoPref::High),
            ("\"on\"", AoPref::Low),
            ("true", AoPref::Low),
            ("false", AoPref::Off),
            ("123", AoPref::Off),
            ("\"ultra\"", AoPref::Off),
        ] {
            let text = format!("[display]\nao = {raw}\n");
            assert_eq!(read_preferences(&text).unwrap().ao, expected, "{raw}");
        }
    }

    #[test]
    fn write_preferences_syncs_or_removes_existing_ui_zoom_without_inserting_it() {
        let without_zoom = "# header\n[display]\nui_scale = 200 # scale note\n";
        let mut prefs = read_preferences(without_zoom).unwrap();
        prefs.ui_scale = UiScalePref::Pct150;
        let out = write_preferences(without_zoom, &prefs).unwrap();
        let doc = toml_edit::Document::parse(out.clone()).unwrap();
        assert_eq!(
            table_at(&doc, &["display"])
                .and_then(|d| d.get("ui_scale"))
                .and_then(|i| i.as_integer()),
            Some(150)
        );
        assert!(
            table_at(&doc, &["display"])
                .and_then(|d| d.get("ui_zoom"))
                .is_none(),
            "{out}"
        );

        let with_zoom =
            "# header\n[display]\nui_zoom = 125 # zoom note\nui_scale = 200 # scale note\n";
        prefs.ui_scale = UiScalePref::Pct150;
        let synced = write_preferences(with_zoom, &prefs).unwrap();
        assert!(synced.contains("ui_zoom = 150 # zoom note\n"), "{synced}");
        assert!(synced.contains("ui_scale = 150 # scale note\n"), "{synced}");

        prefs.ui_scale = UiScalePref::Pct100;
        let synced_100 = write_preferences(&synced, &prefs).unwrap();
        assert!(
            synced_100.contains("ui_zoom = 100 # zoom note\n"),
            "{synced_100}"
        );
        assert!(
            synced_100.contains("ui_scale = 100 # scale note\n"),
            "{synced_100}"
        );

        for (scale, expected) in [
            (UiScalePref::Native, "\"native\""),
            (UiScalePref::Fit768p, "\"768p\""),
        ] {
            prefs.ui_scale = scale;
            let cleared = write_preferences(with_zoom, &prefs).unwrap();
            let doc = toml_edit::Document::parse(cleared.clone()).unwrap();
            assert!(
                table_at(&doc, &["display"])
                    .and_then(|d| d.get("ui_zoom"))
                    .is_none(),
                "{cleared}"
            );
            assert!(
                cleared.contains(&format!("ui_scale = {expected} # scale note\n")),
                "{cleared}"
            );
            assert!(cleared.contains("# header\n"), "{cleared}");
        }
    }

    #[test]
    fn ui_scale_400_snap_read_write_and_shipped_path_detection() {
        assert_eq!(snap_zoom_pct(100), 100);
        assert_eq!(snap_zoom_pct(130), 125);
        assert_eq!(snap_zoom_pct(290), 300);
        assert_eq!(snap_zoom_pct(360), 400);
        assert_eq!(snap_zoom_pct(500), 400);

        let p400 = read_preferences("[display]\nui_scale = 400\n").unwrap();
        assert_eq!(p400.ui_scale, UiScalePref::Pct400);
        let p400_str = read_preferences("[display]\nui_scale = \"400%\"\n").unwrap();
        assert_eq!(p400_str.ui_scale, UiScalePref::Pct400);
        let p_legacy = read_preferences("[display]\nui_zoom = 380\n").unwrap();
        assert_eq!(p_legacy.ui_scale, UiScalePref::Pct400);

        let written = write_preferences("[display]\nui_scale = 100\n", &p400).unwrap();
        assert!(written.contains("ui_scale = 400\n"), "{written}");
        assert_eq!(
            read_preferences(&written).unwrap().ui_scale,
            UiScalePref::Pct400
        );

        let shipped_path = std::path::Path::new("/tmp/cfg/shipped/mandrake.modernretro.toml");
        assert_eq!(
            shipped_preset_for_path(shipped_path),
            Some(ShippedPreset::ModernRetro)
        );
        assert!(is_launcher_shipped_preset_path(shipped_path));
        let custom_path = std::path::Path::new("/tmp/cfg/mandrake.modernretro.toml");
        assert!(!is_launcher_shipped_preset_path(custom_path));
    }

    #[test]
    fn parse_fps_cap_maps_zero_and_negative_to_off_and_preserves_auto() {
        for raw in ["0", "-1", "\"0\"", "\"off\""] {
            let text = format!("[display]\nfps_cap = {raw}\n");
            assert_eq!(
                read_preferences(&text).unwrap().fps_cap,
                FpsCapPref::Off,
                "{raw}"
            );
        }
        assert_eq!(
            read_preferences("[display]\nfps_cap = \"auto\"\n")
                .unwrap()
                .fps_cap,
            FpsCapPref::Auto
        );
    }

    #[test]
    fn linear_sampling_defaults_ao_off_and_preset_detects_ao_and_fire_edits() {
        let linear = read_preferences("[display]\nsampling = \"linear\"\n").unwrap();
        assert_eq!(linear.ao, AoPref::Off);

        let mut mr = read_preferences(&ShippedPreset::ModernRetro.template_toml()).unwrap();
        assert_eq!(mr.preset(), PreferencesPreset::ModernRetro);
        mr.ao = AoPref::High;
        assert_eq!(mr.preset(), PreferencesPreset::Custom);

        let mut tb = read_preferences(&ShippedPreset::TwiceBornHd.template_toml()).unwrap();
        assert_eq!(tb.preset(), PreferencesPreset::TwiceBornHd);
        tb.fire = FirePref::Off;
        assert_eq!(tb.preset(), PreferencesPreset::Custom);

        let mut orig = read_preferences(&ShippedPreset::Original.template_toml()).unwrap();
        assert_eq!(orig.preset(), PreferencesPreset::Original);
        orig.ao = AoPref::Low;
        assert_eq!(orig.preset(), PreferencesPreset::Custom);
    }

    #[test]
    fn async_streaming_and_stream_budget_round_trip_clamp_and_preserve_preset_kind() {
        let base = read_preferences("").expect("empty prefs");
        assert_eq!(base.async_streaming, ASYNC_STREAMING_DEFAULT);
        assert_eq!(base.stream_budget_mb_tenths, STREAM_BUDGET_TENTHS_DEFAULT);

        for (raw_async, expected_async) in [
            ("true", true),
            ("false", false),
            ("\"on\"", true),
            ("\"off\"", false),
            ("\"ON\"", true),
            ("\"OFF\"", false),
            ("123", true),
            ("\"invalid\"", true),
        ] {
            let text = format!("[display]\nasync_streaming = {raw_async}\n");
            assert_eq!(
                read_preferences(&text).unwrap().async_streaming,
                expected_async,
                "{raw_async}"
            );
        }

        for (raw_budget, expected_tenths) in [
            ("4.0", 40),
            ("8", 80),
            ("\"12.5\"", 125),
            ("0.5", STREAM_BUDGET_TENTHS_MIN),
            ("64.0", STREAM_BUDGET_TENTHS_MAX),
            ("0.1", STREAM_BUDGET_TENTHS_MIN),
            ("-4.0", STREAM_BUDGET_TENTHS_MIN),
            ("128.0", STREAM_BUDGET_TENTHS_MAX),
            ("\"999\"", STREAM_BUDGET_TENTHS_MAX),
            ("\"NaN\"", STREAM_BUDGET_TENTHS_DEFAULT),
            ("\"inf\"", STREAM_BUDGET_TENTHS_DEFAULT),
            ("\"bogus\"", STREAM_BUDGET_TENTHS_DEFAULT),
            ("true", STREAM_BUDGET_TENTHS_DEFAULT),
        ] {
            let text = format!("[display]\nstream_budget_mb = {raw_budget}\n");
            assert_eq!(
                read_preferences(&text).unwrap().stream_budget_mb_tenths,
                expected_tenths,
                "{raw_budget}"
            );
        }

        let initial = "\
# Display header
[display]
sampling = \"software\"
async_streaming = true # streaming note
stream_budget_mb = 4.0 # budget note
";
        let mut prefs = read_preferences(initial).expect("read initial");
        assert!(prefs.async_streaming);
        assert_eq!(prefs.stream_budget_mb_tenths, 40);

        prefs.async_streaming = false;
        prefs.stream_budget_mb_tenths = 125;
        let patched = write_preferences(initial, &prefs).expect("write streaming");
        assert!(patched.contains("# Display header"));
        assert!(patched.contains("async_streaming = false # streaming note"));
        assert!(patched.contains("stream_budget_mb = 12.50 # budget note"));
        assert_eq!(read_preferences(&patched).expect("reload"), prefs);

        prefs.stream_budget_mb_tenths = 0;
        let clamped_lo = write_preferences(&patched, &prefs).expect("write lo");
        assert_eq!(
            read_preferences(&clamped_lo)
                .unwrap()
                .stream_budget_mb_tenths,
            STREAM_BUDGET_TENTHS_MIN
        );

        prefs.stream_budget_mb_tenths = 5000;
        let clamped_hi = write_preferences(&patched, &prefs).expect("write hi");
        assert_eq!(
            read_preferences(&clamped_hi)
                .unwrap()
                .stream_budget_mb_tenths,
            STREAM_BUDGET_TENTHS_MAX
        );

        for (shipped, expected_kind) in [
            (ShippedPreset::Original, PreferencesPreset::Original),
            (ShippedPreset::ModernRetro, PreferencesPreset::ModernRetro),
            (ShippedPreset::TwiceBornHd, PreferencesPreset::TwiceBornHd),
        ] {
            let mut p = read_preferences(&shipped.template_toml()).unwrap();
            assert!(p.async_streaming);
            assert_eq!(p.stream_budget_mb_tenths, STREAM_BUDGET_TENTHS_DEFAULT);
            assert_eq!(p.preset(), expected_kind);
            p.async_streaming = false;
            p.stream_budget_mb_tenths = 160;
            assert_eq!(p.preset(), expected_kind);
        }
    }

    #[test]
    fn low_water_preferences_round_trip_and_sync_configured_maps() {
        let low_cfg = "[display]\nwater = \"low\"\nwater_maps = [\"85tl\"]\n";
        let mut prefs = read_preferences(low_cfg).expect("read low demo");
        assert_eq!(prefs.enhanced_water, EnhancedWaterPref::LowDemoMaps);
        assert_eq!(prefs.preset(), PreferencesPreset::Custom);

        let written_low_cfg = write_preferences(low_cfg, &prefs).expect("write low demo");
        assert!(written_low_cfg.contains("water = \"low\""));
        assert_eq!(
            extract_display_water_maps(&written_low_cfg),
            vec!["85tl", "85tn"]
        );
        assert_eq!(
            read_preferences(&written_low_cfg).unwrap().enhanced_water,
            EnhancedWaterPref::LowDemoMaps
        );

        let with_extra_map = format!("{written_low_cfg}\n[water.map.cr01]\nturbidity = 1.1\n");
        let synced = sync_configured_water_maps_after_per_map(&written_low_cfg, &with_extra_map)
            .expect("sync low demo maps");
        assert_eq!(
            extract_display_water_maps(&synced),
            vec!["85tl", "85tn", "cr01"]
        );

        prefs.enhanced_water = EnhancedWaterPref::LowAllMaps;
        let written_low_all = write_preferences(&synced, &prefs).expect("write low all");
        assert!(written_low_all.contains("water = \"low\""));
        assert!(extract_display_water_maps(&written_low_all).is_empty());
        assert_eq!(
            read_preferences(&written_low_all).unwrap().enhanced_water,
            EnhancedWaterPref::LowAllMaps
        );
    }
}
