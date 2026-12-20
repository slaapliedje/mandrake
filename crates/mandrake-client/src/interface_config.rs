use crate::controls::{Diagnostic, line_of};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

pub static DEFAULT_INTERFACE_TOML: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::conf::shipped_table(&["interface"]));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuFilter {
    Sharp,
    Lanczos2,
}

impl From<MenuFilter> for mandrake_view::interface_picture::InterfaceFilter {
    fn from(filter: MenuFilter) -> Self {
        match filter {
            MenuFilter::Sharp => Self::Sharp,
            MenuFilter::Lanczos2 => Self::Lanczos2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum CutsceneFilter {
    Sharp,
    Nearest,
    Linear,
    Lanczos2,
    Fsr1,
}

impl CutsceneFilter {
    fn parse(value: &str) -> Option<Self> {
        <Self as clap::ValueEnum>::from_str(value, false).ok()
    }
}

impl From<CutsceneFilter> for mandrake_view::interface_picture::InterfaceFilter {
    fn from(filter: CutsceneFilter) -> Self {
        match filter {
            CutsceneFilter::Sharp => Self::Sharp,
            CutsceneFilter::Nearest => Self::Nearest,
            CutsceneFilter::Linear => Self::Linear,
            CutsceneFilter::Lanczos2 => Self::Lanczos2,
            CutsceneFilter::Fsr1 => Self::Fsr1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuArt {
    Interface800x600,
    Stock,
    Plugin(String),
}

impl MenuArt {
    pub fn parse(value: &str) -> Option<Self> {
        if value.trim().is_empty() {
            return None;
        }
        Some(match value {
            "800x600" => Self::Interface800x600,
            "stock" => Self::Stock,
            _ => Self::Plugin(value.to_owned()),
        })
    }

    pub fn plugin_name(&self) -> Option<&str> {
        match self {
            Self::Interface800x600 => Some(mandrake_tag::tag_files::INTERFACE_800X600),
            Self::Stock => None,
            Self::Plugin(name) => Some(name.as_str()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StatusBar {
    #[default]
    Original,
    FitWidth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum SelectionChoice {
    #[default]
    Myth2,
    Tfl,
}

impl SelectionChoice {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "myth2" => Some(Self::Myth2),
            "tfl" => Some(Self::Tfl),
            _ => None,
        }
    }

    pub fn tfl_rules(self) -> crate::selection_input::SelectionRules {
        match self {
            Self::Myth2 => crate::selection_input::SelectionRules::TFL_MYTH2,
            Self::Tfl => crate::selection_input::SelectionRules::TFL,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InterfaceConfig {
    pub fullscreen: bool,
    pub status_bar_visible: bool,
    pub control_bar: bool,
    pub film: bool,
    pub menu_filter: MenuFilter,
    pub lanczos_sharpen: f32,
    pub menu_art: MenuArt,
    pub cutscene_filter: CutsceneFilter,
    pub cutscene_hd: bool,
    pub fsr_sharpness: f32,
    pub status_bar: StatusBar,
    pub selection: SelectionChoice,
}

impl Default for InterfaceConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl InterfaceConfig {
    pub fn for_game(self, film: bool) -> Self {
        Self {
            control_bar: self.control_bar && !film,
            film,
            ..self
        }
    }

    pub fn with_cutscene_filter(self, flag: Option<CutsceneFilter>) -> Self {
        Self {
            cutscene_filter: flag.unwrap_or(self.cutscene_filter),
            ..self
        }
    }

    pub fn with_selection(self, flag: Option<SelectionChoice>) -> Self {
        Self {
            selection: flag.unwrap_or(self.selection),
            ..self
        }
    }

    pub fn with_menu_art(self, flag: Option<MenuArt>) -> Self {
        Self {
            menu_art: flag.unwrap_or(self.menu_art),
            ..self
        }
    }

    pub fn with_cutscene_hd(self, flag: Option<bool>) -> Self {
        Self {
            cutscene_hd: flag.unwrap_or(self.cutscene_hd),
            ..self
        }
    }

    pub fn defaults() -> Self {
        let mut config = Self {
            fullscreen: false,
            status_bar_visible: true,
            control_bar: true,
            film: false,
            menu_filter: MenuFilter::Sharp,
            lanczos_sharpen: 0.0,
            menu_art: MenuArt::Stock,
            cutscene_filter: CutsceneFilter::Sharp,
            cutscene_hd: false,
            fsr_sharpness: 0.0,
            status_bar: StatusBar::FitWidth,
            selection: SelectionChoice::Tfl,
        };
        let diags = parse_over(&mut config, &DEFAULT_INTERFACE_TOML, "<defaults>");
        debug_assert!(
            diags.is_empty(),
            "shipped interface file is invalid: {diags:?}"
        );
        config
    }

    pub fn with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        let mut config = Self::defaults();
        let diags = parse_over(&mut config, text, source);
        (config, diags)
    }
}

fn parse_over(config: &mut InterfaceConfig, text: &str, source: &str) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut report = |line: Option<usize>, message: String| {
        diags.push(Diagnostic {
            source: source.to_string(),
            line,
            message,
        })
    };
    let doc = match toml_edit::Document::parse(text.to_string()) {
        Ok(doc) => doc,
        Err(e) => {
            report(
                e.span().map(|r| line_of(text, r.start)),
                format!("TOML syntax error: {}", e.message().trim()),
            );
            return diags;
        }
    };
    let root = doc.as_table();
    for (key, item) in root.iter() {
        let at = root
            .get_key_value(key)
            .and_then(|(k, _)| k.span())
            .map(|r| line_of(text, r.start));
        match key {
            "fullscreen" => match item.as_bool() {
                Some(value) => config.fullscreen = value,
                None => report(at, "`fullscreen` must be true or false".to_owned()),
            },
            "status_bar_visible" => match item.as_bool() {
                Some(value) => config.status_bar_visible = value,
                None => report(at, "`status_bar_visible` must be true or false".to_owned()),
            },
            "control_bar" => match item.as_bool() {
                Some(value) => config.control_bar = value,
                None => report(at, "`control_bar` must be true or false".to_owned()),
            },
            "menu_filter" => match item.as_str() {
                Some("sharp") => config.menu_filter = MenuFilter::Sharp,
                Some("lanczos2") => config.menu_filter = MenuFilter::Lanczos2,
                _ => report(
                    at,
                    "`menu_filter` must be \"sharp\" or \"lanczos2\"".to_owned(),
                ),
            },
            "lanczos_sharpen" => match item
                .as_float()
                .or_else(|| item.as_integer().map(|v| v as f64))
            {
                Some(v) if v.is_finite() && (0.0..=1.0).contains(&v) => {
                    config.lanczos_sharpen = v as f32;
                }
                _ => report(
                    at,
                    "`lanczos_sharpen` must be a number from 0 to 1".to_owned(),
                ),
            },
            "cutscene_filter" => match item.as_str().and_then(CutsceneFilter::parse) {
                Some(filter) => config.cutscene_filter = filter,
                None => report(
                    at,
                    "`cutscene_filter` must be \"fsr1\", \"sharp\", \"lanczos2\", \"linear\" or \"nearest\""
                        .to_owned(),
                ),
            },
            "cutscene_hd" => match item.as_bool() {
                Some(value) => config.cutscene_hd = value,
                None => report(at, "`cutscene_hd` must be true or false".to_owned()),
            },
            "fsr_sharpness" => match item
                .as_float()
                .or_else(|| item.as_integer().map(|v| v as f64))
            {
                Some(v) if v.is_finite() && (0.0..=2.0).contains(&v) => {
                    config.fsr_sharpness = v as f32;
                }
                _ => report(
                    at,
                    "`fsr_sharpness` must be a number from 0 to 2 (stops; 0 the sharpest)"
                        .to_owned(),
                ),
            },
            "menu_art" => match item.as_str().and_then(MenuArt::parse) {
                Some(art) => config.menu_art = art,
                None => report(
                    at,
                    "`menu_art` must be \"800x600\", \"stock\", or a non-empty interface plugin name"
                        .to_owned(),
                ),
            },
            "status_bar" => match item.as_str() {
                Some("original") => config.status_bar = StatusBar::Original,
                Some("fit_width") => config.status_bar = StatusBar::FitWidth,
                _ => report(
                    at,
                    "`status_bar` must be \"original\" or \"fit_width\"".to_owned(),
                ),
            },
            "selection" => match item.as_str().and_then(SelectionChoice::parse) {
                Some(choice) => config.selection = choice,
                None => report(at, "`selection` must be \"myth2\" or \"tfl\"".to_owned()),
            },
            _ => report(
                at,
                format!(
                    "unknown key `{key}` (expected fullscreen, status_bar_visible, control_bar, menu_filter, lanczos_sharpen, menu_art, cutscene_filter, cutscene_hd, fsr_sharpness, status_bar or selection)"
                ),
            ),
        }
    }
    diags
}

fn load_native(path: Option<PathBuf>) -> (InterfaceConfig, Option<PathBuf>, Vec<Diagnostic>) {
    crate::conf::load_table(
        path,
        &["interface"],
        InterfaceConfig::defaults,
        InterfaceConfig::with_override,
    )
}

static TOGGLED_STATUS_BAR: AtomicU8 = AtomicU8::new(0);
static TOGGLED_CONTROL_BAR: AtomicU8 = AtomicU8::new(0);

pub fn remember_status_bar(shown: bool) {
    TOGGLED_STATUS_BAR.store(if shown { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn remember_control_bar(shown: bool) {
    TOGGLED_CONTROL_BAR.store(if shown { 2 } else { 1 }, Ordering::Relaxed);
}

fn with_toggled_status_bar(config: InterfaceConfig, toggled: u8) -> InterfaceConfig {
    match toggled {
        1 | 2 => InterfaceConfig {
            status_bar_visible: toggled == 2,
            ..config
        },
        _ => config,
    }
}

fn with_toggled_control_bar(config: InterfaceConfig, toggled: u8) -> InterfaceConfig {
    match toggled {
        1 | 2 => InterfaceConfig {
            control_bar: toggled == 2,
            ..config
        },
        _ => config,
    }
}

fn write_bar_states(
    path: &Path,
    status: Option<bool>,
    control: Option<bool>,
) -> Result<(), String> {
    let mut values = Vec::new();
    if let Some(shown) = status {
        values.push(("status_bar_visible", shown.into()));
    }
    if let Some(shown) = control {
        values.push(("control_bar", shown.into()));
    }
    crate::conf::set_values(path, &["interface"], &values)
}

pub fn save_at_exit(headless: bool) {
    let status = TOGGLED_STATUS_BAR.load(Ordering::Relaxed);
    let control = TOGGLED_CONTROL_BAR.load(Ordering::Relaxed);
    if (status == 0 && control == 0) || headless {
        return;
    }
    let Some(path) = crate::conf::in_use() else {
        eprintln!("interface: no user config directory; the HUD bar state is not saved");
        return;
    };
    let status_val = (status != 0).then_some(status == 2);
    let control_val = (control != 0).then_some(control == 2);
    match write_bar_states(&path, status_val, control_val) {
        Ok(()) => {
            if let Some(shown) = status_val {
                tracing::info!(
                    "Interface: status_bar_visible = {} saved to {}",
                    shown,
                    path.display()
                );
            }
            if let Some(shown) = control_val {
                tracing::info!(
                    "Interface: control_bar = {} saved to {}",
                    shown,
                    path.display()
                );
            }
        }
        Err(e) => eprintln!(
            "interface: {}: cannot save HUD bar state: {e}",
            path.display()
        ),
    }
}

pub fn load(conf: Option<&Path>, headless: bool) -> InterfaceConfig {
    let (config, path, diagnostics) = load_native(crate::conf::to_read(conf, headless));
    let config = with_toggled_status_bar(config, TOGGLED_STATUS_BAR.load(Ordering::Relaxed));
    let config = with_toggled_control_bar(config, TOGGLED_CONTROL_BAR.load(Ordering::Relaxed));
    for d in &diagnostics {
        eprintln!("interface: {d}");
    }
    if let Some(path) = &path {
        tracing::info!(
            "Interface: {} merged over the shipped settings",
            path.display()
        );
    }
    mandrake_render::set_lanczos_sharpen(config.lanczos_sharpen);
    mandrake_render::interface_scale::set_fsr_sharpness(config.fsr_sharpness);
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_has_no_control_bar() {
        let shown = InterfaceConfig::defaults();
        assert!(shown.control_bar);
        assert!(!shown.clone().for_game(true).control_bar);
        assert!(shown.clone().for_game(false).control_bar);
        let hidden = InterfaceConfig {
            control_bar: false,
            ..shown.clone()
        };
        assert!(!hidden.clone().for_game(true).control_bar);
        assert!(!hidden.for_game(false).control_bar);
        assert_eq!(shown.clone().for_game(true).menu_art, shown.menu_art);
        assert!(shown.clone().for_game(true).film);
        assert!(!shown.for_game(false).film);
    }

    #[test]
    fn the_toggled_status_bar_outlasts_the_game() {
        let shown = InterfaceConfig::defaults();
        assert!(shown.status_bar_visible);
        assert!(shown.clone().for_game(true).status_bar_visible);
        assert_eq!(with_toggled_status_bar(shown.clone(), 0), shown);
        assert!(!with_toggled_status_bar(shown.clone(), 1).status_bar_visible);
        let hidden = InterfaceConfig {
            status_bar_visible: false,
            ..shown
        };
        assert!(with_toggled_status_bar(hidden.clone(), 2).status_bar_visible);
        assert!(!hidden.for_game(true).status_bar_visible);

        let (parsed, diags) =
            InterfaceConfig::with_override("status_bar_visible = false\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!parsed.status_bar_visible);
    }

    #[test]
    fn the_toggled_control_bar_outlasts_the_game() {
        let shown = InterfaceConfig::defaults();
        assert_eq!(with_toggled_control_bar(shown.clone(), 0), shown);
        assert!(!with_toggled_control_bar(shown.clone(), 1).control_bar);
        let hidden = InterfaceConfig {
            control_bar: false,
            ..shown
        };
        assert!(with_toggled_control_bar(hidden.clone(), 2).control_bar);
        assert!(
            !with_toggled_control_bar(hidden, 2)
                .for_game(true)
                .control_bar
        );
    }

    #[test]
    fn the_shipped_file_shows_the_bar() {
        let mut config = InterfaceConfig {
            fullscreen: false,
            status_bar_visible: false,
            control_bar: false,
            film: false,
            menu_filter: MenuFilter::Lanczos2,
            lanczos_sharpen: 0.0,
            menu_art: MenuArt::Stock,
            cutscene_filter: CutsceneFilter::Sharp,
            cutscene_hd: false,
            fsr_sharpness: 0.0,
            status_bar: StatusBar::FitWidth,
            selection: SelectionChoice::Tfl,
        };
        assert!(parse_over(&mut config, &DEFAULT_INTERFACE_TOML, "shipped").is_empty());
        assert_eq!(config.status_bar, StatusBar::Original);
        assert_eq!(config.selection, SelectionChoice::Myth2);
        assert!(config.fullscreen);
        assert!(config.status_bar_visible);
        assert!(config.control_bar);
        assert_eq!(config.menu_filter, MenuFilter::Sharp);
        assert_eq!(config.lanczos_sharpen, 0.4);
        assert_eq!(config.menu_art, MenuArt::Interface800x600);
        assert_eq!(config.cutscene_filter, CutsceneFilter::Fsr1);
        assert!(config.cutscene_hd);
        assert_eq!(
            config.fsr_sharpness,
            mandrake_render::interface_scale::FSR_DEFAULT_SHARPNESS
        );
        assert_eq!(InterfaceConfig::defaults(), config);
    }

    #[test]
    fn selection_myth2_or_tfl() {
        assert_eq!(
            InterfaceConfig::defaults().selection,
            SelectionChoice::Myth2
        );
        let (config, diags) = InterfaceConfig::with_override("selection = \"tfl\"\n", "u");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.selection, SelectionChoice::Tfl);
        assert_eq!(
            config.selection.tfl_rules(),
            crate::selection_input::SelectionRules::TFL
        );
        let (config, diags) = InterfaceConfig::with_override("selection = \"both\"\n", "u");
        assert_eq!(config.selection, SelectionChoice::Myth2);
        assert!(diags[0].message.contains("`selection`"), "{diags:?}");
    }

    #[test]
    fn status_bar_original_or_fit_width() {
        assert_eq!(InterfaceConfig::defaults().status_bar, StatusBar::Original);
        let (config, diags) = InterfaceConfig::with_override("status_bar = \"fit_width\"\n", "u");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.status_bar, StatusBar::FitWidth);
        let (config, diags) = InterfaceConfig::with_override("status_bar = \"wide\"\n", "u");
        assert_eq!(config.status_bar, StatusBar::Original);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("`status_bar`"), "{diags:?}");
    }

    #[test]
    fn the_cutscene_filter_parses_and_defaults_to_fsr1() {
        let defaults = InterfaceConfig::defaults();
        assert_eq!(defaults.cutscene_filter, CutsceneFilter::Fsr1);
        assert_eq!(
            mandrake_view::interface_picture::InterfaceFilter::from(defaults.cutscene_filter),
            mandrake_view::interface_picture::InterfaceFilter::Fsr1
        );
        assert_eq!(defaults.menu_filter, MenuFilter::Sharp);
        for (value, filter) in [
            ("sharp", CutsceneFilter::Sharp),
            ("nearest", CutsceneFilter::Nearest),
            ("linear", CutsceneFilter::Linear),
            ("lanczos2", CutsceneFilter::Lanczos2),
            ("fsr1", CutsceneFilter::Fsr1),
        ] {
            let (config, diags) =
                InterfaceConfig::with_override(&format!("cutscene_filter = \"{value}\"\n"), "user");
            assert!(diags.is_empty(), "{diags:?}");
            assert_eq!(config.cutscene_filter, filter);
            assert_eq!(config.menu_filter, MenuFilter::Sharp);
        }
        let (config, diags) = InterfaceConfig::with_override("fsr_sharpness = 1\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.fsr_sharpness, 1.0);
        let (config, diags) = InterfaceConfig::with_override(
            "cutscene_filter = \"fsr2\"\nfsr_sharpness = 2.5\n",
            "user.toml",
        );
        assert_eq!(config, defaults);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert!(diags[0].message.contains("cutscene_filter"), "{diags:?}");
        assert_eq!(diags[1].line, Some(2));
        assert!(diags[1].message.contains("fsr_sharpness"), "{diags:?}");

        assert_eq!(defaults.clone().with_cutscene_filter(None), defaults);
        let flagged = defaults
            .clone()
            .with_cutscene_filter(Some(CutsceneFilter::Lanczos2));
        assert_eq!(flagged.cutscene_filter, CutsceneFilter::Lanczos2);
        assert!(defaults.cutscene_hd);
        let (off, diags) = InterfaceConfig::with_override("cutscene_hd = false\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!off.cutscene_hd);
        assert!(off.with_cutscene_hd(Some(true)).cutscene_hd);
        assert!(!defaults.clone().with_cutscene_hd(Some(false)).cutscene_hd);
        assert!(defaults.clone().with_cutscene_hd(None).cutscene_hd);
        let (bad, diags) = InterfaceConfig::with_override("cutscene_hd = \"yes\"\n", "user");
        assert!(bad.cutscene_hd);
        assert!(diags[0].message.contains("cutscene_hd"), "{diags:?}");
        assert_eq!(flagged.menu_filter, defaults.menu_filter);
    }

    #[test]
    fn the_menu_settings_parse_and_a_bad_value_is_named() {
        let (config, diags) = InterfaceConfig::with_override(
            "menu_filter = \"lanczos2\"\nlanczos_sharpen = 0.6\nmenu_art = \"stock\"\n",
            "user",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.menu_filter, MenuFilter::Lanczos2);
        assert_eq!(config.lanczos_sharpen, 0.6);
        assert_eq!(config.menu_art, MenuArt::Stock);
        assert_eq!(
            mandrake_view::interface_picture::InterfaceFilter::from(config.menu_filter),
            mandrake_view::interface_picture::InterfaceFilter::Lanczos2
        );
        let (config, diags) = InterfaceConfig::with_override(
            "menu_filter = \"sharp\"\nlanczos_sharpen = 0\n",
            "user",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.lanczos_sharpen, 0.0);
        assert_eq!(
            mandrake_view::interface_picture::InterfaceFilter::from(config.menu_filter),
            mandrake_view::interface_picture::InterfaceFilter::Sharp
        );
        let (config, diags) = InterfaceConfig::with_override("lanczos_sharpen = 1\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.lanczos_sharpen, 1.0);

        let (config, diags) = InterfaceConfig::with_override(
            "menu_filter = \"nearest\"\nlanczos_sharpen = 1.5\nmenu_art = 640\n",
            "user.toml",
        );
        assert_eq!(config, InterfaceConfig::defaults());
        assert_eq!(diags.len(), 3, "{diags:?}");
        assert_eq!(diags[0].line, Some(1));
        assert!(diags[0].message.contains("menu_filter"), "{diags:?}");
        assert_eq!(diags[1].line, Some(2));
        assert!(diags[1].message.contains("lanczos_sharpen"), "{diags:?}");
        assert_eq!(diags[2].line, Some(3));
        assert!(diags[2].message.contains("menu_art"), "{diags:?}");

        for bad in ["lanczos_sharpen = -0.1\n", "lanczos_sharpen = \"high\"\n"] {
            let (config, diags) = InterfaceConfig::with_override(bad, "user.toml");
            assert_eq!(config, InterfaceConfig::defaults());
            assert_eq!(diags.len(), 1, "{diags:?}");
            assert!(diags[0].message.contains("lanczos_sharpen"), "{diags:?}");
        }
    }

    #[test]
    fn menu_art_accepts_custom_plugin_and_rejects_empty() {
        assert_eq!(
            MenuArt::Interface800x600.plugin_name(),
            Some(mandrake_tag::tag_files::INTERFACE_800X600)
        );
        assert_eq!(MenuArt::Stock.plugin_name(), None);
        let custom = MenuArt::Plugin("Expansive Interface 1024x768".to_owned());
        assert_eq!(custom.plugin_name(), Some("Expansive Interface 1024x768"));

        let (config, diags) = InterfaceConfig::with_override(
            "menu_art = \"Expansive Interface 1024x768\"\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config.menu_art, custom);

        assert_eq!(
            InterfaceConfig::defaults()
                .with_menu_art(Some(custom.clone()))
                .menu_art,
            custom
        );
        assert_eq!(config.clone().with_menu_art(None).menu_art, custom);
        assert_eq!(
            config.with_menu_art(Some(MenuArt::Stock)).menu_art,
            MenuArt::Stock
        );

        for bad in [
            "menu_art = \"\"\n",
            "menu_art = \"   \"\n",
            "menu_art = 1024\n",
        ] {
            let (config, diags) = InterfaceConfig::with_override(bad, "user.toml");
            assert_eq!(config.menu_art, MenuArt::Interface800x600);
            assert_eq!(diags.len(), 1, "{diags:?}");
            assert!(diags[0].message.contains("menu_art"), "{diags:?}");
        }
    }

    #[test]
    fn fullscreen_is_the_default_and_a_user_file_turns_it_off() {
        assert!(InterfaceConfig::defaults().fullscreen);
        assert!(InterfaceConfig::defaults().for_game(true).fullscreen);
        let (config, diags) = InterfaceConfig::with_override("fullscreen = false\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!config.fullscreen);
        assert_eq!(
            config,
            InterfaceConfig {
                fullscreen: false,
                ..InterfaceConfig::defaults()
            }
        );
        for bad in ["fullscreen = \"no\"\n", "fullscreen = 0\n"] {
            let (config, diags) = InterfaceConfig::with_override(bad, "user.toml");
            assert!(config.fullscreen);
            assert_eq!(diags.len(), 1, "{diags:?}");
            assert_eq!(diags[0].line, Some(1));
            assert!(
                diags[0]
                    .message
                    .contains("`fullscreen` must be true or false"),
                "{diags:?}"
            );
        }
    }

    #[test]
    fn a_user_file_merges_over_the_shipped_one() {
        let (config, diags) = InterfaceConfig::with_override("control_bar = false\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!config.control_bar);
        let (config, diags) = InterfaceConfig::with_override("# nothing\n", "user");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(config, InterfaceConfig::defaults());
    }

    #[test]
    fn bad_entries_are_reported_and_keep_the_value() {
        let (config, diags) =
            InterfaceConfig::with_override("control_bar = \"off\"\nstatus = 1\n", "user.toml");
        assert!(config.control_bar);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(diags[0].line, Some(1));
        assert!(diags[0].message.contains("true or false"), "{diags:?}");
        assert_eq!(diags[1].line, Some(2));
        assert!(
            diags[1].message.contains("unknown key `status`"),
            "{diags:?}"
        );

        let (config, diags) =
            InterfaceConfig::with_override("wrong = 1\ncontrol_bar = false\n", "user.toml");
        assert!(!config.control_bar);
        assert_eq!(diags.len(), 1, "{diags:?}");

        let (config, diags) = InterfaceConfig::with_override("control_bar = = \n", "user.toml");
        assert_eq!(config, InterfaceConfig::defaults());
        assert!(diags[0].message.contains("TOML syntax error"), "{diags:?}");
    }
}
