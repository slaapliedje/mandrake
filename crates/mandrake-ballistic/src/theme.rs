use std::path::{Path, PathBuf};

use egui::{Color32, Stroke};
use mandrake_common::desktop::write_replacing;
use mandrake_common::user_dirs::{
    APP_DIR, migrate_legacy_config_once, os_config_base, resolve_portable_or_os_config_dir,
};

use crate::catalog::TagOrigin;

pub const BALLISTIC_STATE_NAME: &str = "ballistic.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BallisticTheme {
    #[default]
    System,
    Light,
    Dark,
}

impl BallisticTheme {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub const fn to_egui_preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorGame {
    #[default]
    Myth3,
    Myth2,
}

impl EditorGame {
    pub const ALL: [Self; 2] = [Self::Myth3, Self::Myth2];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth3 => "Myth III",
            Self::Myth2 => "Myth II",
        }
    }

    pub const fn full_name(self) -> &'static str {
        match self {
            Self::Myth3 => "Myth III: The Wolf Age",
            Self::Myth2 => "Myth II: Soulblighter",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Myth3 => "myth3",
            Self::Myth2 => "myth2",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "myth3" | "m3" | "wolfage" => Some(Self::Myth3),
            "myth2" | "m2" | "soulblighter" => Some(Self::Myth2),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BallisticState {
    pub theme: BallisticTheme,
    pub editor_game: EditorGame,
    pub m2_target_mode: bool,
    pub myth2_dir: Option<PathBuf>,
}

impl BallisticState {
    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join(BALLISTIC_STATE_NAME);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Self {
        let mut state = Self::default();
        let Ok(doc) = toml_edit::Document::parse(text.to_owned()) else {
            return state;
        };
        let Some(table) = doc.as_table().get("ballistic").and_then(|i| i.as_table()) else {
            return state;
        };
        if let Some(theme_str) = table.get("theme").and_then(|i| i.as_str())
            && let Some(theme) = BallisticTheme::parse(theme_str)
        {
            state.theme = theme;
        }
        if let Some(game_str) = table.get("editor_game").and_then(|i| i.as_str())
            && let Some(game) = EditorGame::parse(game_str)
        {
            state.editor_game = game;
        }
        if let Some(enabled) = table.get("m2_target_mode").and_then(|i| i.as_bool()) {
            state.m2_target_mode = enabled;
        }
        if let Some(m2_dir) = table.get("myth2_dir").and_then(|i| i.as_str()) {
            let trimmed = m2_dir.trim();
            if !trimmed.is_empty() {
                state.myth2_dir = Some(PathBuf::from(trimmed));
            }
        }
        state
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(config_dir)
            .map_err(|e| format!("create config dir {}: {e}", config_dir.display()))?;
        let path = config_dir.join(BALLISTIC_STATE_NAME);
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        let out = patch_ballistic_toml(&existing, self);
        write_replacing(&path, out.as_bytes()).map_err(|e| format!("write {}: {e}", path.display()))
    }
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn patch_ballistic_key(existing: &str, key: &str, val_repr: &str) -> String {
    let Ok(doc) = toml_edit::Document::parse(existing.to_owned()) else {
        return format!("[ballistic]\n{key} = {val_repr}\n");
    };
    if let Some(table) = doc.as_table().get("ballistic").and_then(|i| i.as_table()) {
        if let Some(item) = table.get(key)
            && let Some(span) = item.span()
            && span.start <= span.end
            && span.end <= existing.len()
        {
            let mut out = String::with_capacity(existing.len() + val_repr.len() + 8);
            out.push_str(&existing[..span.start]);
            out.push_str(val_repr);
            out.push_str(&existing[span.end..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
        if let Some(span) = table.span()
            && span.end <= existing.len()
        {
            let insert_at = existing[..span.end]
                .trim_end_matches([' ', '\t', '\r', '\n'])
                .len();
            let mut out = String::with_capacity(existing.len() + key.len() + val_repr.len() + 16);
            out.push_str(&existing[..insert_at]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("{key} = {val_repr}\n"));
            let rest = &existing[insert_at..];
            let trimmed_rest = rest
                .strip_prefix("\r\n")
                .or_else(|| rest.strip_prefix('\n'))
                .unwrap_or(rest);
            out.push_str(trimmed_rest);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
    }
    let mut out = existing.to_owned();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&format!("[ballistic]\n{key} = {val_repr}\n"));
    out
}

fn patch_ballistic_toml(existing: &str, state: &BallisticState) -> String {
    let theme_repr = format!("\"{}\"", state.theme.config_value());
    let mut out = patch_ballistic_key(existing, "theme", &theme_repr);
    let has_m2_key = toml_edit::Document::parse(out.clone())
        .ok()
        .and_then(|d| {
            d.as_table()
                .get("ballistic")
                .and_then(|i| i.as_table())
                .map(|t| t.contains_key("m2_target_mode"))
        })
        .unwrap_or(false);
    if state.m2_target_mode || has_m2_key {
        let mode_repr = if state.m2_target_mode {
            "true"
        } else {
            "false"
        };
        out = patch_ballistic_key(&out, "m2_target_mode", mode_repr);
    }
    let has_game_key = toml_edit::Document::parse(out.clone())
        .ok()
        .and_then(|d| {
            d.as_table()
                .get("ballistic")
                .and_then(|i| i.as_table())
                .map(|t| t.contains_key("editor_game"))
        })
        .unwrap_or(false);
    if state.editor_game != EditorGame::Myth3 || has_game_key {
        let game_repr = format!("\"{}\"", state.editor_game.config_value());
        out = patch_ballistic_key(&out, "editor_game", &game_repr);
    }
    if let Some(dir) = &state.myth2_dir {
        let dir_repr = format!("\"{}\"", escape_toml_str(&dir.to_string_lossy()));
        out = patch_ballistic_key(&out, "myth2_dir", &dir_repr);
    }
    out
}

pub fn resolve_config_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(
            std::env::temp_dir()
                .join(format!(
                    "mandrake-ballistic-test-config-{}",
                    std::process::id()
                ))
                .join(APP_DIR),
        );
    }
    let os_dir = os_config_base().map(|base| {
        migrate_legacy_config_once(&base);
        base.join(APP_DIR)
    });
    resolve_portable_or_os_config_dir(os_dir, true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BallisticPalette {
    pub canvas_bg: Color32,
    pub chrome_bg: Color32,
    pub toolbar_bg: Color32,
    pub chrome_border: Color32,
    pub panel_bg: Color32,
    pub panel_border: Color32,
    pub card_bg: Color32,
    pub card_border: Color32,
    pub legend_bg: Color32,
    pub legend_border: Color32,
    pub viewport_border: Color32,
    pub viewport_placeholder_bg: Color32,
    pub viewport_placeholder_text: Color32,

    pub title_text: Color32,
    pub heading_text: Color32,
    pub body_text: Color32,
    pub secondary_text: Color32,
    pub muted_text: Color32,
    pub accent_text: Color32,

    pub status_ok_text: Color32,
    pub status_warn_text: Color32,
    pub status_error_text: Color32,

    pub info_banner_bg: Color32,
    pub info_banner_border: Color32,
    pub info_banner_text: Color32,

    pub warn_banner_bg: Color32,
    pub warn_banner_border: Color32,
    pub warn_banner_text: Color32,

    pub readonly_banner_bg: Color32,
    pub readonly_banner_border: Color32,
    pub readonly_banner_text: Color32,

    pub error_banner_bg: Color32,
    pub error_banner_border: Color32,
    pub error_banner_text: Color32,
    pub error_banner_detail_text: Color32,

    pub primary_btn_bg: Color32,
    pub primary_btn_text: Color32,
    pub run_btn_bg: Color32,
    pub run_btn_text: Color32,
    pub run_btn_disabled_bg: Color32,
    pub run_btn_disabled_text: Color32,
    pub danger_btn_bg: Color32,
    pub danger_btn_text: Color32,

    pub badge_text: Color32,
    pub origin_base_bg: Color32,
    pub origin_patch_bg: Color32,
    pub origin_plugin_bg: Color32,
    pub origin_local_bg: Color32,
    pub origin_project_bg: Color32,
    pub meta_badge_bg: Color32,
    pub meta_badge_text: Color32,
    pub badge_valid_bg: Color32,
    pub badge_ballistic_bg: Color32,
    pub badge_unconfigured_bg: Color32,
    pub badge_invalid_bg: Color32,
}

impl BallisticPalette {
    pub fn for_ui(ui: &egui::Ui) -> Self {
        Self::for_dark_mode(ui.visuals().dark_mode)
    }

    pub const fn for_dark_mode(dark_mode: bool) -> Self {
        if dark_mode {
            Self::dark()
        } else {
            Self::light()
        }
    }

    pub fn origin_color(&self, origin: &TagOrigin) -> Color32 {
        match origin {
            TagOrigin::Base(_) => self.origin_base_bg,
            TagOrigin::Patch(_) => self.origin_patch_bg,
            TagOrigin::Plugin(_) => self.origin_plugin_bg,
            TagOrigin::Local => self.origin_local_bg,
            TagOrigin::Project => self.origin_project_bg,
        }
    }

    pub const fn dark() -> Self {
        Self {
            canvas_bg: Color32::from_rgb(18, 20, 25),
            chrome_bg: Color32::from_rgb(24, 27, 34),
            toolbar_bg: Color32::from_rgb(28, 31, 39),
            chrome_border: Color32::from_rgb(42, 47, 58),
            panel_bg: Color32::from_rgb(22, 25, 31),
            panel_border: Color32::from_rgb(46, 51, 62),
            card_bg: Color32::from_rgb(26, 29, 36),
            card_border: Color32::from_rgb(46, 51, 62),
            legend_bg: Color32::from_rgb(24, 27, 34),
            legend_border: Color32::from_rgb(48, 53, 66),
            viewport_border: Color32::from_rgb(52, 58, 72),
            viewport_placeholder_bg: Color32::from_rgb(16, 18, 24),
            viewport_placeholder_text: Color32::from_rgb(165, 175, 192),

            title_text: Color32::from_rgb(235, 240, 248),
            heading_text: Color32::from_rgb(228, 234, 246),
            body_text: Color32::from_rgb(224, 230, 242),
            secondary_text: Color32::from_rgb(184, 194, 210),
            muted_text: Color32::from_rgb(154, 164, 180),
            accent_text: Color32::from_rgb(148, 192, 248),

            status_ok_text: Color32::from_rgb(115, 218, 145),
            status_warn_text: Color32::from_rgb(245, 198, 90),
            status_error_text: Color32::from_rgb(248, 122, 122),

            info_banner_bg: Color32::from_rgb(35, 42, 56),
            info_banner_border: Color32::from_rgb(80, 120, 180),
            info_banner_text: Color32::from_rgb(200, 220, 250),

            warn_banner_bg: Color32::from_rgb(56, 46, 22),
            warn_banner_border: Color32::from_rgb(195, 155, 65),
            warn_banner_text: Color32::from_rgb(252, 224, 142),

            readonly_banner_bg: Color32::from_rgb(56, 38, 22),
            readonly_banner_border: Color32::from_rgb(165, 114, 42),
            readonly_banner_text: Color32::from_rgb(255, 220, 150),

            error_banner_bg: Color32::from_rgb(66, 26, 28),
            error_banner_border: Color32::from_rgb(185, 72, 76),
            error_banner_text: Color32::from_rgb(255, 200, 200),
            error_banner_detail_text: Color32::from_rgb(245, 220, 220),

            primary_btn_bg: Color32::from_rgb(44, 96, 168),
            primary_btn_text: Color32::WHITE,
            run_btn_bg: Color32::from_rgb(36, 118, 66),
            run_btn_text: Color32::WHITE,
            run_btn_disabled_bg: Color32::from_rgb(55, 60, 68),
            run_btn_disabled_text: Color32::from_rgb(210, 216, 226),
            danger_btn_bg: Color32::from_rgb(165, 48, 52),
            danger_btn_text: Color32::WHITE,

            badge_text: Color32::WHITE,
            origin_base_bg: Color32::from_rgb(68, 76, 90),
            origin_patch_bg: Color32::from_rgb(142, 92, 24),
            origin_plugin_bg: Color32::from_rgb(42, 92, 160),
            origin_local_bg: Color32::from_rgb(36, 118, 66),
            origin_project_bg: Color32::from_rgb(112, 68, 156),
            meta_badge_bg: Color32::from_rgb(56, 62, 74),
            meta_badge_text: Color32::WHITE,
            badge_valid_bg: Color32::from_rgb(36, 118, 66),
            badge_ballistic_bg: Color32::from_rgb(36, 108, 96),
            badge_unconfigured_bg: Color32::from_rgb(142, 92, 24),
            badge_invalid_bg: Color32::from_rgb(165, 48, 52),
        }
    }

    pub const fn light() -> Self {
        Self {
            canvas_bg: Color32::from_rgb(240, 243, 248),
            chrome_bg: Color32::from_rgb(255, 255, 255),
            toolbar_bg: Color32::from_rgb(247, 249, 252),
            chrome_border: Color32::from_rgb(210, 216, 226),
            panel_bg: Color32::from_rgb(248, 250, 253),
            panel_border: Color32::from_rgb(206, 213, 224),
            card_bg: Color32::from_rgb(255, 255, 255),
            card_border: Color32::from_rgb(210, 216, 226),
            legend_bg: Color32::from_rgb(255, 255, 255),
            legend_border: Color32::from_rgb(206, 213, 224),
            viewport_border: Color32::from_rgb(190, 198, 212),
            viewport_placeholder_bg: Color32::from_rgb(232, 236, 242),
            viewport_placeholder_text: Color32::from_rgb(68, 78, 94),

            title_text: Color32::from_rgb(20, 24, 32),
            heading_text: Color32::from_rgb(26, 30, 38),
            body_text: Color32::from_rgb(26, 30, 38),
            secondary_text: Color32::from_rgb(68, 78, 96),
            muted_text: Color32::from_rgb(86, 97, 116),
            accent_text: Color32::from_rgb(22, 84, 174),

            status_ok_text: Color32::from_rgb(18, 114, 52),
            status_warn_text: Color32::from_rgb(148, 86, 0),
            status_error_text: Color32::from_rgb(184, 30, 38),

            info_banner_bg: Color32::from_rgb(234, 242, 254),
            info_banner_border: Color32::from_rgb(136, 176, 232),
            info_banner_text: Color32::from_rgb(22, 66, 132),

            warn_banner_bg: Color32::from_rgb(255, 247, 224),
            warn_banner_border: Color32::from_rgb(212, 154, 34),
            warn_banner_text: Color32::from_rgb(122, 74, 0),

            readonly_banner_bg: Color32::from_rgb(255, 246, 224),
            readonly_banner_border: Color32::from_rgb(208, 146, 32),
            readonly_banner_text: Color32::from_rgb(116, 68, 0),

            error_banner_bg: Color32::from_rgb(254, 236, 238),
            error_banner_border: Color32::from_rgb(214, 96, 102),
            error_banner_text: Color32::from_rgb(146, 22, 30),
            error_banner_detail_text: Color32::from_rgb(96, 24, 30),

            primary_btn_bg: Color32::from_rgb(30, 102, 200),
            primary_btn_text: Color32::WHITE,
            run_btn_bg: Color32::from_rgb(28, 114, 60),
            run_btn_text: Color32::WHITE,
            run_btn_disabled_bg: Color32::from_rgb(214, 220, 230),
            run_btn_disabled_text: Color32::from_rgb(64, 72, 86),
            danger_btn_bg: Color32::from_rgb(188, 40, 46),
            danger_btn_text: Color32::WHITE,

            badge_text: Color32::WHITE,
            origin_base_bg: Color32::from_rgb(78, 88, 104),
            origin_patch_bg: Color32::from_rgb(146, 90, 18),
            origin_plugin_bg: Color32::from_rgb(32, 94, 178),
            origin_local_bg: Color32::from_rgb(28, 114, 60),
            origin_project_bg: Color32::from_rgb(108, 62, 158),
            meta_badge_bg: Color32::from_rgb(224, 230, 240),
            meta_badge_text: Color32::from_rgb(32, 40, 54),
            badge_valid_bg: Color32::from_rgb(28, 114, 60),
            badge_ballistic_bg: Color32::from_rgb(24, 106, 94),
            badge_unconfigured_bg: Color32::from_rgb(146, 90, 18),
            badge_invalid_bg: Color32::from_rgb(184, 38, 44),
        }
    }
}

pub fn dark_visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(20, 22, 27);
    visuals.window_fill = Color32::from_rgb(26, 29, 36);
    visuals.extreme_bg_color = Color32::from_rgb(14, 16, 20);
    visuals.faint_bg_color = Color32::from_rgb(28, 31, 39);
    visuals.selection.bg_fill = Color32::from_rgb(48, 102, 178);
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 39, 48);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(32, 36, 44);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 52, 65);
    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 65, 82);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(48, 53, 64));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(212, 220, 232));
    visuals
}

pub fn light_visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = Color32::from_rgb(240, 243, 248);
    visuals.window_fill = Color32::from_rgb(255, 255, 255);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(206, 213, 224));
    visuals.extreme_bg_color = Color32::from_rgb(250, 251, 253);
    visuals.faint_bg_color = Color32::from_rgb(243, 246, 250);
    visuals.selection.bg_fill = Color32::from_rgb(30, 102, 200);
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = Color32::from_rgb(24, 92, 186);
    visuals.warn_fg_color = Color32::from_rgb(148, 86, 0);
    visuals.error_fg_color = Color32::from_rgb(184, 30, 38);
    visuals.text_cursor.stroke = Stroke::new(2.0, Color32::from_rgb(30, 102, 200));

    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(240, 243, 248);
    visuals.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(240, 243, 248);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(210, 216, 226));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(26, 30, 38));

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(230, 235, 243);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(238, 241, 247);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(196, 204, 218));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(26, 30, 38));

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(220, 229, 243);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(224, 232, 245);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(122, 156, 208));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::from_rgb(16, 20, 28));

    visuals.widgets.active.bg_fill = Color32::from_rgb(202, 217, 240);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(206, 220, 242);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(30, 102, 200));
    visuals.widgets.active.fg_stroke = Stroke::new(2.0, Color32::from_rgb(12, 16, 24));

    visuals.widgets.open.bg_fill = Color32::from_rgb(224, 233, 246);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgb(226, 234, 246);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, Color32::from_rgb(30, 102, 200));
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, Color32::from_rgb(16, 20, 28));

    visuals
}
