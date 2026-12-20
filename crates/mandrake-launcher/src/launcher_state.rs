use std::path::Path;

use mandrake_tag::tfl::Game;

use crate::bagrada_api::{
    DEFAULT_BAGRADA_API_TITLE, DEFAULT_BAGRADA_RANK_SERVER_BASE, normalize_rank_server_base_url,
    normalize_title_slug,
};
use crate::folders::game_cli_name;
use crate::presets::PresetId;
use crate::theme::LauncherTheme;
use crate::toml_patch::{Value, remove_file_keys, set_file_values};
use crate::user_dirs::LAUNCHER_STATE_NAME;

pub const LAUNCHER_SCALE_MIN_PCT: u16 = 75;
pub const LAUNCHER_SCALE_MAX_PCT: u16 = 200;
pub const LAUNCHER_SCALE_DEFAULT_PCT: u16 = 100;
pub const LAUNCHER_SCALE_STEP_PCT: u16 = 10;
pub const LAUNCHER_SCALE_PRESETS_PCT: [u16; 6] = [75, 100, 125, 150, 175, 200];

pub fn clamp_launcher_scale_pct(pct: u16) -> u16 {
    pct.clamp(LAUNCHER_SCALE_MIN_PCT, LAUNCHER_SCALE_MAX_PCT)
}

pub fn step_launcher_scale_pct(current: u16, delta: i16) -> u16 {
    let next = i32::from(current) + i32::from(delta);
    next.clamp(
        i32::from(LAUNCHER_SCALE_MIN_PCT),
        i32::from(LAUNCHER_SCALE_MAX_PCT),
    ) as u16
}

fn parse_launcher_scale_float(f: f64) -> Option<u16> {
    if !f.is_finite() {
        return None;
    }
    let min_factor = f64::from(LAUNCHER_SCALE_MIN_PCT) / 100.0;
    let max_factor = f64::from(LAUNCHER_SCALE_MAX_PCT) / 100.0;
    if (min_factor..=max_factor).contains(&f) {
        Some(clamp_launcher_scale_pct((f * 100.0).round() as u16))
    } else {
        None
    }
}

pub fn parse_launcher_scale_str(raw: &str) -> Option<u16> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(pct_str) = s.strip_suffix('%') {
        let f = pct_str.trim().parse::<f64>().ok()?;
        if f.is_finite()
            && (f64::from(LAUNCHER_SCALE_MIN_PCT)..=f64::from(LAUNCHER_SCALE_MAX_PCT)).contains(&f)
        {
            return Some(clamp_launcher_scale_pct(f.round() as u16));
        }
        return None;
    }
    if let Ok(i) = s.parse::<i64>() {
        return (i64::from(LAUNCHER_SCALE_MIN_PCT)..=i64::from(LAUNCHER_SCALE_MAX_PCT))
            .contains(&i)
            .then_some(i as u16);
    }
    let f = s.parse::<f64>().ok()?;
    parse_launcher_scale_float(f)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherState {
    pub game: Game,
    pub preset: PresetId,
    pub myth2_preset: Option<PresetId>,
    pub tfl_preset: Option<PresetId>,
    pub myth3_preset: Option<PresetId>,
    pub extra_args: String,
    pub theme: LauncherTheme,
    pub ui_scale_pct: u16,
    pub report_url: Option<String>,
    pub check_updates_on_startup: bool,
    pub dismissed_update_tag: Option<String>,
    pub bagrada_api_base: String,
    pub bagrada_api_title: String,
    pub bagrada_last_instance: Option<i32>,
    pub bagrada_account_collapsed: Option<bool>,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            game: Game::Myth2,
            preset: PresetId::default(),
            myth2_preset: None,
            tfl_preset: None,
            myth3_preset: None,
            extra_args: String::new(),
            theme: LauncherTheme::default(),
            ui_scale_pct: LAUNCHER_SCALE_DEFAULT_PCT,
            report_url: None,
            check_updates_on_startup: true,
            dismissed_update_tag: None,
            bagrada_api_base: DEFAULT_BAGRADA_RANK_SERVER_BASE.to_owned(),
            bagrada_api_title: DEFAULT_BAGRADA_API_TITLE.to_owned(),
            bagrada_last_instance: None,
            bagrada_account_collapsed: None,
        }
    }
}

impl LauncherState {
    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join(LAUNCHER_STATE_NAME);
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
        let Some(table) = doc.as_table().get("launcher").and_then(|i| i.as_table()) else {
            return state;
        };
        if let Some(game_str) = table.get("game").and_then(|i| i.as_str())
            && let Ok(game) = game_str.parse::<Game>()
        {
            state.game = game;
        }
        if let Some(preset_str) = table
            .get("preset")
            .or_else(|| table.get("last_preset"))
            .and_then(|i| i.as_str())
            && let Some(preset) = PresetId::parse_key(preset_str)
        {
            state.preset = preset;
        }
        if let Some(s) = table.get("myth2_preset").and_then(|i| i.as_str()) {
            state.myth2_preset = PresetId::parse_key(s);
        }
        if let Some(s) = table.get("tfl_preset").and_then(|i| i.as_str()) {
            state.tfl_preset = PresetId::parse_key(s);
        }
        if let Some(s) = table.get("myth3_preset").and_then(|i| i.as_str()) {
            state.myth3_preset = PresetId::parse_key(s);
        }
        if let Some(extra) = table.get("extra_args").and_then(|i| i.as_str()) {
            state.extra_args = extra.to_owned();
        }
        if let Some(theme_str) = table.get("theme").and_then(|i| i.as_str())
            && let Some(theme) = LauncherTheme::parse(theme_str)
        {
            state.theme = theme;
        }
        if let Some(item) = table.get("ui_scale") {
            let parsed = item
                .as_integer()
                .and_then(|i| {
                    (i64::from(LAUNCHER_SCALE_MIN_PCT)..=i64::from(LAUNCHER_SCALE_MAX_PCT))
                        .contains(&i)
                        .then_some(i as u16)
                })
                .or_else(|| item.as_float().and_then(parse_launcher_scale_float))
                .or_else(|| item.as_str().and_then(parse_launcher_scale_str));
            if let Some(pct) = parsed {
                state.ui_scale_pct = pct;
            }
        }
        if let Some(url) = table.get("report_url").and_then(|i| i.as_str()) {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                state.report_url = Some(trimmed.to_owned());
            }
        }
        if let Some(check) = table
            .get("check_updates_on_startup")
            .and_then(|i| i.as_bool())
        {
            state.check_updates_on_startup = check;
        }
        if let Some(tag) = table.get("dismissed_update_tag").and_then(|i| i.as_str()) {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                state.dismissed_update_tag = Some(trimmed.to_owned());
            }
        }
        if let Some(base) = table.get("bagrada_api_base").and_then(|i| i.as_str())
            && let Ok((clean, _)) = normalize_rank_server_base_url(base)
        {
            state.bagrada_api_base = clean;
        }
        if let Some(slug) = table.get("bagrada_api_title").and_then(|i| i.as_str())
            && let Ok(valid) = normalize_title_slug(slug)
        {
            state.bagrada_api_title = valid;
        }
        if let Some(inst) = table
            .get("bagrada_last_instance")
            .and_then(|i| i.as_integer())
            .and_then(|n| i32::try_from(n).ok())
            .filter(|&n| n > 0)
        {
            state.bagrada_last_instance = Some(inst);
        }
        if let Some(collapsed) = table
            .get("bagrada_account_collapsed")
            .and_then(|i| i.as_bool())
        {
            state.bagrada_account_collapsed = Some(collapsed);
        }
        state
    }

    pub fn game_default_preset(&self, game: Game) -> Option<&PresetId> {
        match game {
            Game::Myth2 => self.myth2_preset.as_ref(),
            Game::Tfl => self.tfl_preset.as_ref(),
            Game::Myth3 => self.myth3_preset.as_ref(),
        }
    }

    pub fn default_preset_for(&self, game: Game) -> PresetId {
        self.game_default_preset(game).cloned().unwrap_or_default()
    }

    pub fn startup_preset(&self) -> PresetId {
        self.game_default_preset(self.game)
            .cloned()
            .unwrap_or_else(|| self.preset.clone())
    }

    pub fn set_default_preset(&mut self, game: Game, preset: PresetId) {
        match game {
            Game::Myth2 => self.myth2_preset = Some(preset),
            Game::Tfl => self.tfl_preset = Some(preset),
            Game::Myth3 => self.myth3_preset = Some(preset),
        }
    }

    pub fn on_preset_renamed(&mut self, old_name: &str, new_id: &PresetId) -> bool {
        let mut changed = false;
        if self.preset.custom_name() == Some(old_name) {
            self.preset = new_id.clone();
            changed = true;
        }
        for slot in [
            &mut self.myth2_preset,
            &mut self.tfl_preset,
            &mut self.myth3_preset,
        ] {
            if slot.as_ref().and_then(PresetId::custom_name) == Some(old_name) {
                *slot = Some(new_id.clone());
                changed = true;
            }
        }
        changed
    }

    pub fn on_preset_deleted(&mut self, name: &str) -> bool {
        let mut changed = false;
        if self.preset.custom_name() == Some(name) {
            self.preset = PresetId::default();
            changed = true;
        }
        for slot in [
            &mut self.myth2_preset,
            &mut self.tfl_preset,
            &mut self.myth3_preset,
        ] {
            if slot.as_ref().and_then(PresetId::custom_name) == Some(name) {
                *slot = Some(PresetId::default());
                changed = true;
            }
        }
        changed
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let path = config_dir.join(LAUNCHER_STATE_NAME);
        let preset_key = self.preset.serialize_key();
        let mut set_pairs: Vec<(&str, Value)> = vec![
            ("game", Value::from(game_cli_name(self.game))),
            ("preset", Value::from(preset_key)),
            ("extra_args", Value::from(self.extra_args.as_str())),
            ("theme", Value::from(self.theme.config_value())),
            (
                "ui_scale",
                Value::from(i64::from(clamp_launcher_scale_pct(self.ui_scale_pct))),
            ),
            (
                "check_updates_on_startup",
                Value::from(self.check_updates_on_startup),
            ),
        ];
        if let Some(url) = &self.report_url {
            set_pairs.push(("report_url", Value::from(url.as_str())));
        }
        let mut remove_keys: Vec<&str> = Vec::new();
        if let Some(tag) = self
            .dismissed_update_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            set_pairs.push(("dismissed_update_tag", Value::from(tag)));
        } else {
            remove_keys.push("dismissed_update_tag");
        }
        for (key, slot) in [
            ("myth2_preset", &self.myth2_preset),
            ("tfl_preset", &self.tfl_preset),
            ("myth3_preset", &self.myth3_preset),
        ] {
            if let Some(id) = slot {
                set_pairs.push((key, Value::from(id.serialize_key())));
            } else {
                remove_keys.push(key);
            }
        }
        let title_slug = normalize_title_slug(&self.bagrada_api_title)
            .unwrap_or_else(|_| DEFAULT_BAGRADA_API_TITLE.to_owned());
        set_pairs.push(("bagrada_api_title", Value::from(title_slug)));

        let clean_base = normalize_rank_server_base_url(&self.bagrada_api_base)
            .map(|(b, _)| b)
            .unwrap_or_else(|_| DEFAULT_BAGRADA_RANK_SERVER_BASE.to_owned());
        if clean_base.eq_ignore_ascii_case(DEFAULT_BAGRADA_RANK_SERVER_BASE) {
            remove_keys.push("bagrada_api_base");
        } else {
            set_pairs.push(("bagrada_api_base", Value::from(clean_base)));
        }

        if let Some(inst) = self.bagrada_last_instance.filter(|&n| n > 0) {
            set_pairs.push(("bagrada_last_instance", Value::from(i64::from(inst))));
        } else {
            remove_keys.push("bagrada_last_instance");
        }

        if let Some(collapsed) = self.bagrada_account_collapsed {
            set_pairs.push(("bagrada_account_collapsed", Value::from(collapsed)));
        } else {
            remove_keys.push("bagrada_account_collapsed");
        }

        set_file_values(&path, &["launcher"], &set_pairs)?;
        if !remove_keys.is_empty() {
            remove_file_keys(&path, &["launcher"], &remove_keys)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bagrada_account_collapsed_round_trips_and_omits_when_none() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-state-collapsed-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let toml_path = dir.join(LAUNCHER_STATE_NAME);
        std::fs::write(&toml_path, "# Keep comment\n[launcher]\n").expect("seed launcher.toml");

        let mut state = LauncherState::default();
        assert_eq!(state.bagrada_account_collapsed, None);
        state.save(&dir).expect("save default state");
        let raw_none = std::fs::read_to_string(&toml_path).expect("read launcher.toml");
        assert!(raw_none.contains("# Keep comment"));
        assert!(!raw_none.contains("bagrada_account_collapsed"));
        assert_eq!(LauncherState::load(&dir).bagrada_account_collapsed, None);

        state.bagrada_account_collapsed = Some(true);
        state.save(&dir).expect("save collapsed=true");
        let raw_true = std::fs::read_to_string(&toml_path).expect("read collapsed=true");
        assert!(raw_true.contains("bagrada_account_collapsed = true"));
        assert_eq!(
            LauncherState::load(&dir).bagrada_account_collapsed,
            Some(true)
        );

        state.bagrada_account_collapsed = Some(false);
        state.save(&dir).expect("save collapsed=false");
        let raw_false = std::fs::read_to_string(&toml_path).expect("read collapsed=false");
        assert!(raw_false.contains("bagrada_account_collapsed = false"));
        assert_eq!(
            LauncherState::load(&dir).bagrada_account_collapsed,
            Some(false)
        );

        state.bagrada_account_collapsed = None;
        state.save(&dir).expect("save collapsed=None");
        let raw_cleared = std::fs::read_to_string(&toml_path).expect("read cleared");
        assert!(!raw_cleared.contains("bagrada_account_collapsed"));
        assert_eq!(LauncherState::load(&dir).bagrada_account_collapsed, None);

        assert_eq!(
            LauncherState::parse("[launcher]\nbagrada_account_collapsed = \"yes\"\n")
                .bagrada_account_collapsed,
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
