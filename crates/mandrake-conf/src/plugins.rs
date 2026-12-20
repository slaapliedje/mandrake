use std::collections::BTreeMap;
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

pub use mandrake_tag::Game as PluginGame;

use crate::toml_patch::{Value, key_repr, toml_string};

pub const DEFAULT_PROFILE_NAME: &str = "Default";
pub const PLUGINS_CONFIG_FILENAME: &str = "plugins.toml";
const MAX_PROFILE_NAME_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AddonChoice {
    #[default]
    Auto,
    Stock,
    Named(String),
}

impl AddonChoice {
    pub fn as_toml_str(&self) -> &str {
        match self {
            Self::Auto => "auto",
            Self::Stock => "stock",
            Self::Named(name) => name.as_str(),
        }
    }

    pub fn from_toml_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            Self::Auto
        } else if trimmed.eq_ignore_ascii_case("stock") {
            Self::Stock
        } else {
            Self::Named(trimmed.to_owned())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnhancementMode {
    #[default]
    Auto,
    None,
    Custom,
}

impl EnhancementMode {
    pub const fn as_toml_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Custom => "custom",
        }
    }

    pub fn from_toml_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "none" => Some(Self::None),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::None => "None",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Myth2PluginProfile {
    pub interface: Option<String>,
    pub enhancement_mode: EnhancementMode,
    pub enhancement_packs: Vec<String>,
    pub formation_addon: AddonChoice,
    pub camera_addon: AddonChoice,
    pub metaserver: Option<String>,
    pub disabled_plugins: Vec<String>,
    pub local_overrides: bool,
}

impl Default for Myth2PluginProfile {
    fn default() -> Self {
        Self {
            interface: None,
            enhancement_mode: EnhancementMode::default(),
            enhancement_packs: Vec::new(),
            formation_addon: AddonChoice::default(),
            camera_addon: AddonChoice::default(),
            metaserver: None,
            disabled_plugins: Vec::new(),
            local_overrides: true,
        }
    }
}

impl Myth2PluginProfile {
    pub fn cli_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(iface) = self
            .interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--menu-art".to_owned());
            args.push(iface.to_owned());
        }
        push_enhancement_args(&mut args, self.enhancement_mode, &self.enhancement_packs);
        push_addon_arg(&mut args, "--formation-addon", &self.formation_addon);
        push_addon_arg(&mut args, "--camera-addon", &self.camera_addon);
        if let Some(meta) = self
            .metaserver
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--metaserver-plugin".to_owned());
            args.push(meta.to_owned());
        }
        for disabled in &self.disabled_plugins {
            let trimmed = disabled.trim();
            if !trimmed.is_empty() {
                args.push("--disabled-plugins".to_owned());
                args.push(trimmed.to_owned());
            }
        }
        if !self.local_overrides {
            args.push("--no-local".to_owned());
        }
        args
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TflPluginProfile {
    pub external_plugin: Option<String>,
    pub enhancement_mode: EnhancementMode,
    pub enhancement_packs: Vec<String>,
}

impl TflPluginProfile {
    pub fn cli_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(plugin) = self
            .external_plugin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--tfl-plugin".to_owned());
            args.push(plugin.to_owned());
        }
        push_enhancement_args(&mut args, self.enhancement_mode, &self.enhancement_packs);
        args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3PluginProfile {
    pub plugins: Vec<String>,
    pub local_overrides: bool,
}

impl Default for M3PluginProfile {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            local_overrides: true,
        }
    }
}

impl M3PluginProfile {
    pub fn cli_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for plugin in &self.plugins {
            let trimmed = plugin.trim();
            if !trimmed.is_empty() {
                args.push("--plugin".to_owned());
                args.push(trimmed.to_owned());
            }
        }
        if !self.local_overrides {
            args.push("--no-local".to_owned());
        }
        args
    }
}

fn push_enhancement_args(args: &mut Vec<String>, mode: EnhancementMode, packs: &[String]) {
    match mode {
        EnhancementMode::Auto => {}
        EnhancementMode::None => {
            args.push("--enhancement-pack".to_owned());
            args.push("none".to_owned());
        }
        EnhancementMode::Custom => {
            let mut emitted = false;
            for pack in packs {
                let trimmed = pack.trim();
                if !trimmed.is_empty() {
                    args.push("--enhancement-pack".to_owned());
                    args.push(trimmed.to_owned());
                    emitted = true;
                }
            }
            if !emitted {
                // Passing "none" prevents the client from auto-discovering packs when Custom is empty.
                args.push("--enhancement-pack".to_owned());
                args.push("none".to_owned());
            }
        }
    }
}

fn push_addon_arg(args: &mut Vec<String>, flag: &str, choice: &AddonChoice) {
    match choice {
        AddonChoice::Auto => {}
        AddonChoice::Stock => {
            args.push(flag.to_owned());
            args.push("stock".to_owned());
        }
        AddonChoice::Named(name) => {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                args.push(flag.to_owned());
                args.push(trimmed.to_owned());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginProfilesConfig {
    pub active_myth2: String,
    pub active_tfl: String,
    pub active_myth3: String,
    pub myth2: BTreeMap<String, Myth2PluginProfile>,
    pub tfl: BTreeMap<String, TflPluginProfile>,
    pub myth3: BTreeMap<String, M3PluginProfile>,
}

impl Default for PluginProfilesConfig {
    fn default() -> Self {
        let mut myth2 = BTreeMap::new();
        myth2.insert(
            DEFAULT_PROFILE_NAME.to_owned(),
            Myth2PluginProfile::default(),
        );
        let mut tfl = BTreeMap::new();
        tfl.insert(DEFAULT_PROFILE_NAME.to_owned(), TflPluginProfile::default());
        let mut myth3 = BTreeMap::new();
        myth3.insert(DEFAULT_PROFILE_NAME.to_owned(), M3PluginProfile::default());
        Self {
            active_myth2: DEFAULT_PROFILE_NAME.to_owned(),
            active_tfl: DEFAULT_PROFILE_NAME.to_owned(),
            active_myth3: DEFAULT_PROFILE_NAME.to_owned(),
            myth2,
            tfl,
            myth3,
        }
    }
}

fn validate_profile_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Profile name cannot be empty".to_owned());
    }
    if trimmed.chars().count() > MAX_PROFILE_NAME_LEN {
        return Err(format!(
            "Profile name exceeds {MAX_PROFILE_NAME_LEN} characters"
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Profile name cannot contain control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn ensure_map_valid<T: Default>(map: &mut BTreeMap<String, T>, active: &mut String) {
    if map.is_empty() {
        map.insert(DEFAULT_PROFILE_NAME.to_owned(), T::default());
    }
    if !map.contains_key(active) {
        if map.contains_key(DEFAULT_PROFILE_NAME) {
            *active = DEFAULT_PROFILE_NAME.to_owned();
        } else if let Some(first) = map.keys().next().cloned() {
            *active = first;
        }
    }
}

fn has_duplicate_ci<T>(
    map: &BTreeMap<String, T>,
    candidate: &str,
    ignore_key: Option<&str>,
) -> bool {
    map.keys().any(|existing| {
        ignore_key != Some(existing.as_str()) && existing.eq_ignore_ascii_case(candidate)
    })
}

fn create_in_map<T: Default>(
    map: &mut BTreeMap<String, T>,
    active: &mut String,
    name: &str,
) -> Result<String, String> {
    let clean = validate_profile_name(name)?;
    if has_duplicate_ci(map, &clean, None) {
        return Err(format!("Profile '{clean}' already exists"));
    }
    map.insert(clean.clone(), T::default());
    *active = clean.clone();
    Ok(clean)
}

fn clone_in_map<T: Clone>(
    map: &mut BTreeMap<String, T>,
    active: &mut String,
    source_name: &str,
    new_name: &str,
) -> Result<String, String> {
    let source = map
        .get(source_name)
        .cloned()
        .ok_or_else(|| format!("Profile '{source_name}' does not exist"))?;
    let clean = validate_profile_name(new_name)?;
    if has_duplicate_ci(map, &clean, None) {
        return Err(format!("Profile '{clean}' already exists"));
    }
    map.insert(clean.clone(), source);
    *active = clean.clone();
    Ok(clean)
}

fn rename_in_map<T>(
    map: &mut BTreeMap<String, T>,
    active: &mut String,
    old_name: &str,
    new_name: &str,
) -> Result<String, String> {
    if !map.contains_key(old_name) {
        return Err(format!("Profile '{old_name}' does not exist"));
    }
    let clean = validate_profile_name(new_name)?;
    if clean == old_name {
        return Ok(clean);
    }
    if has_duplicate_ci(map, &clean, Some(old_name)) {
        return Err(format!("Profile '{clean}' already exists"));
    }
    let profile = map
        .remove(old_name)
        .ok_or_else(|| format!("Profile '{old_name}' does not exist"))?;
    map.insert(clean.clone(), profile);
    if active == old_name {
        *active = clean.clone();
    }
    Ok(clean)
}

fn delete_in_map<T: Default>(
    map: &mut BTreeMap<String, T>,
    active: &mut String,
    name: &str,
) -> Result<(), String> {
    if !map.contains_key(name) {
        return Err(format!("Profile '{name}' does not exist"));
    }
    if map.len() <= 1 {
        return Err("Cannot delete the last profile".to_owned());
    }
    map.remove(name);
    ensure_map_valid(map, active);
    Ok(())
}

impl PluginProfilesConfig {
    pub fn ensure_valid(&mut self) {
        ensure_map_valid(&mut self.myth2, &mut self.active_myth2);
        ensure_map_valid(&mut self.tfl, &mut self.active_tfl);
        ensure_map_valid(&mut self.myth3, &mut self.active_myth3);
    }

    pub fn active_profile_name(&self, game: PluginGame) -> &str {
        match game {
            PluginGame::Myth2 => &self.active_myth2,
            PluginGame::Tfl => &self.active_tfl,
            PluginGame::Myth3 => &self.active_myth3,
        }
    }

    pub fn profile_names(&self, game: PluginGame) -> Vec<&str> {
        match game {
            PluginGame::Myth2 => self.myth2.keys().map(String::as_str).collect(),
            PluginGame::Tfl => self.tfl.keys().map(String::as_str).collect(),
            PluginGame::Myth3 => self.myth3.keys().map(String::as_str).collect(),
        }
    }

    pub fn set_active_profile(&mut self, game: PluginGame, name: &str) -> Result<(), String> {
        let exists = match game {
            PluginGame::Myth2 => self.myth2.contains_key(name),
            PluginGame::Tfl => self.tfl.contains_key(name),
            PluginGame::Myth3 => self.myth3.contains_key(name),
        };
        if !exists {
            return Err(format!("Profile '{name}' does not exist"));
        }
        match game {
            PluginGame::Myth2 => self.active_myth2 = name.to_owned(),
            PluginGame::Tfl => self.active_tfl = name.to_owned(),
            PluginGame::Myth3 => self.active_myth3 = name.to_owned(),
        }
        Ok(())
    }

    pub fn create_profile(&mut self, game: PluginGame, name: &str) -> Result<String, String> {
        match game {
            PluginGame::Myth2 => create_in_map(&mut self.myth2, &mut self.active_myth2, name),
            PluginGame::Tfl => create_in_map(&mut self.tfl, &mut self.active_tfl, name),
            PluginGame::Myth3 => create_in_map(&mut self.myth3, &mut self.active_myth3, name),
        }
    }

    pub fn clone_profile(
        &mut self,
        game: PluginGame,
        source_name: &str,
        new_name: &str,
    ) -> Result<String, String> {
        match game {
            PluginGame::Myth2 => clone_in_map(
                &mut self.myth2,
                &mut self.active_myth2,
                source_name,
                new_name,
            ),
            PluginGame::Tfl => {
                clone_in_map(&mut self.tfl, &mut self.active_tfl, source_name, new_name)
            }
            PluginGame::Myth3 => clone_in_map(
                &mut self.myth3,
                &mut self.active_myth3,
                source_name,
                new_name,
            ),
        }
    }

    pub fn rename_profile(
        &mut self,
        game: PluginGame,
        old_name: &str,
        new_name: &str,
    ) -> Result<String, String> {
        match game {
            PluginGame::Myth2 => {
                rename_in_map(&mut self.myth2, &mut self.active_myth2, old_name, new_name)
            }
            PluginGame::Tfl => {
                rename_in_map(&mut self.tfl, &mut self.active_tfl, old_name, new_name)
            }
            PluginGame::Myth3 => {
                rename_in_map(&mut self.myth3, &mut self.active_myth3, old_name, new_name)
            }
        }
    }

    pub fn delete_profile(&mut self, game: PluginGame, name: &str) -> Result<(), String> {
        match game {
            PluginGame::Myth2 => delete_in_map(&mut self.myth2, &mut self.active_myth2, name),
            PluginGame::Tfl => delete_in_map(&mut self.tfl, &mut self.active_tfl, name),
            PluginGame::Myth3 => delete_in_map(&mut self.myth3, &mut self.active_myth3, name),
        }
    }

    pub fn active_myth2(&self) -> Option<&Myth2PluginProfile> {
        self.myth2
            .get(&self.active_myth2)
            .or_else(|| self.myth2.get(DEFAULT_PROFILE_NAME))
            .or_else(|| self.myth2.values().next())
    }

    pub fn active_myth2_mut(&mut self) -> &mut Myth2PluginProfile {
        ensure_map_valid(&mut self.myth2, &mut self.active_myth2);
        self.myth2
            .get_mut(&self.active_myth2)
            .expect("ensure_map_valid guarantees active profile exists")
    }

    pub fn active_tfl(&self) -> Option<&TflPluginProfile> {
        self.tfl
            .get(&self.active_tfl)
            .or_else(|| self.tfl.get(DEFAULT_PROFILE_NAME))
            .or_else(|| self.tfl.values().next())
    }

    pub fn active_tfl_mut(&mut self) -> &mut TflPluginProfile {
        ensure_map_valid(&mut self.tfl, &mut self.active_tfl);
        self.tfl
            .get_mut(&self.active_tfl)
            .expect("ensure_map_valid guarantees active profile exists")
    }

    pub fn active_myth3(&self) -> Option<&M3PluginProfile> {
        self.myth3
            .get(&self.active_myth3)
            .or_else(|| self.myth3.get(DEFAULT_PROFILE_NAME))
            .or_else(|| self.myth3.values().next())
    }

    pub fn active_myth3_mut(&mut self) -> &mut M3PluginProfile {
        ensure_map_valid(&mut self.myth3, &mut self.active_myth3);
        self.myth3
            .get_mut(&self.active_myth3)
            .expect("ensure_map_valid guarantees active profile exists")
    }

    pub fn active_cli_args(&self, game: PluginGame) -> Vec<String> {
        match game {
            PluginGame::Myth2 => self
                .active_myth2()
                .map(Myth2PluginProfile::cli_args)
                .unwrap_or_default(),
            PluginGame::Tfl => self
                .active_tfl()
                .map(TflPluginProfile::cli_args)
                .unwrap_or_default(),
            PluginGame::Myth3 => self
                .active_myth3()
                .map(M3PluginProfile::cli_args)
                .unwrap_or_default(),
        }
    }

    pub fn cli_args_for_profile(&self, game: PluginGame, name: &str) -> Option<Vec<String>> {
        match game {
            PluginGame::Myth2 => self.myth2.get(name).map(Myth2PluginProfile::cli_args),
            PluginGame::Tfl => self.tfl.get(name).map(TflPluginProfile::cli_args),
            PluginGame::Myth3 => self.myth3.get(name).map(M3PluginProfile::cli_args),
        }
    }

    pub fn from_toml_str(text: &str) -> Result<Self, String> {
        let doc = text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("Invalid plugins.toml: {e}"))?;

        let mut cfg = Self {
            active_myth2: DEFAULT_PROFILE_NAME.to_owned(),
            active_tfl: DEFAULT_PROFILE_NAME.to_owned(),
            active_myth3: DEFAULT_PROFILE_NAME.to_owned(),
            myth2: BTreeMap::new(),
            tfl: BTreeMap::new(),
            myth3: BTreeMap::new(),
        };

        if let Some(active) = doc.get("active").and_then(toml_edit::Item::as_table) {
            if let Some(name) = read_optional_string(active, "myth2")? {
                cfg.active_myth2 = name;
            }
            if let Some(name) = read_optional_string(active, "tfl")? {
                cfg.active_tfl = name;
            }
            if let Some(name) = read_optional_string(active, "myth3")? {
                cfg.active_myth3 = name;
            }
        }

        if let Some(profiles) = nested_profiles_table(&doc, "myth2") {
            for (name, item) in profiles.iter() {
                let table = item
                    .as_table_like()
                    .ok_or_else(|| format!("myth2.profiles.{name} must be a table"))?;
                cfg.myth2
                    .insert(name.to_owned(), parse_myth2_profile(name, table)?);
            }
        }

        if let Some(profiles) = nested_profiles_table(&doc, "tfl") {
            for (name, item) in profiles.iter() {
                let table = item
                    .as_table_like()
                    .ok_or_else(|| format!("tfl.profiles.{name} must be a table"))?;
                cfg.tfl
                    .insert(name.to_owned(), parse_tfl_profile(name, table)?);
            }
        }

        if let Some(profiles) = nested_profiles_table(&doc, "myth3") {
            for (name, item) in profiles.iter() {
                let table = item
                    .as_table_like()
                    .ok_or_else(|| format!("myth3.profiles.{name} must be a table"))?;
                cfg.myth3
                    .insert(name.to_owned(), parse_m3_profile(name, table)?);
            }
        }

        cfg.ensure_valid();
        Ok(cfg)
    }

    pub fn to_toml_string(&self) -> String {
        let mut out = String::new();
        writeln!(out, "[active]").unwrap();
        writeln!(out, "myth2 = {}", toml_string(&self.active_myth2)).unwrap();
        writeln!(out, "tfl = {}", toml_string(&self.active_tfl)).unwrap();
        writeln!(out, "myth3 = {}", toml_string(&self.active_myth3)).unwrap();

        for (name, profile) in &self.myth2 {
            writeln!(out).unwrap();
            writeln!(out, "[myth2.profiles.{}]", key_repr(name)).unwrap();
            if let Some(iface) = profile
                .interface
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                writeln!(out, "interface = {}", toml_string(iface)).unwrap();
            }
            writeln!(
                out,
                "enhancement_mode = {}",
                toml_string(profile.enhancement_mode.as_toml_str())
            )
            .unwrap();
            writeln!(
                out,
                "enhancement_packs = {}",
                Value::Strs(profile.enhancement_packs.clone()).repr()
            )
            .unwrap();
            writeln!(
                out,
                "formation_addon = {}",
                toml_string(profile.formation_addon.as_toml_str())
            )
            .unwrap();
            writeln!(
                out,
                "camera_addon = {}",
                toml_string(profile.camera_addon.as_toml_str())
            )
            .unwrap();
            if let Some(meta) = profile
                .metaserver
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                writeln!(out, "metaserver = {}", toml_string(meta)).unwrap();
            }
            writeln!(
                out,
                "disabled_plugins = {}",
                Value::Strs(profile.disabled_plugins.clone()).repr()
            )
            .unwrap();
            writeln!(out, "local_overrides = {}", profile.local_overrides).unwrap();
        }

        for (name, profile) in &self.tfl {
            writeln!(out).unwrap();
            writeln!(out, "[tfl.profiles.{}]", key_repr(name)).unwrap();
            if let Some(plugin) = profile
                .external_plugin
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                writeln!(out, "external_plugin = {}", toml_string(plugin)).unwrap();
            }
            writeln!(
                out,
                "enhancement_mode = {}",
                toml_string(profile.enhancement_mode.as_toml_str())
            )
            .unwrap();
            writeln!(
                out,
                "enhancement_packs = {}",
                Value::Strs(profile.enhancement_packs.clone()).repr()
            )
            .unwrap();
        }

        for (name, profile) in &self.myth3 {
            writeln!(out).unwrap();
            writeln!(out, "[myth3.profiles.{}]", key_repr(name)).unwrap();
            writeln!(
                out,
                "plugins = {}",
                Value::Strs(profile.plugins.clone()).repr()
            )
            .unwrap();
            writeln!(out, "local_overrides = {}", profile.local_overrides).unwrap();
        }

        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn config_path(config_dir: &Path) -> PathBuf {
        config_dir.join(PLUGINS_CONFIG_FILENAME)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Self::from_toml_str(&text)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_from_config_dir(config_dir: &Path) -> Result<Self, String> {
        Self::load_from_file(&Self::config_path(config_dir))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        crate::toml_patch::write_replacing(path, &self.to_toml_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save_to_config_dir(&self, config_dir: &Path) -> Result<(), String> {
        self.save_to_file(&Self::config_path(config_dir))
    }
}

fn nested_profiles_table<'a>(
    doc: &'a toml_edit::DocumentMut,
    game_key: &str,
) -> Option<&'a dyn toml_edit::TableLike> {
    doc.get(game_key)?
        .as_table_like()?
        .get("profiles")?
        .as_table_like()
}

fn read_optional_string(
    table: &dyn toml_edit::TableLike,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(item) = table.get(key) else {
        return Ok(None);
    };
    let s = item
        .as_str()
        .ok_or_else(|| format!("Key '{key}' must be a string"))?;
    let trimmed = s.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn read_string_array(table: &dyn toml_edit::TableLike, key: &str) -> Result<Vec<String>, String> {
    let Some(item) = table.get(key) else {
        return Ok(Vec::new());
    };
    let arr = item
        .as_array()
        .ok_or_else(|| format!("Key '{key}' must be an array of strings"))?;
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr.iter() {
        let s = elem
            .as_str()
            .ok_or_else(|| format!("Key '{key}' must contain only strings"))?;
        out.push(s.to_owned());
    }
    Ok(out)
}

fn read_enhancement_mode(
    profile_name: &str,
    table: &dyn toml_edit::TableLike,
) -> Result<EnhancementMode, String> {
    let Some(raw) = read_optional_string(table, "enhancement_mode")? else {
        return Ok(EnhancementMode::Auto);
    };
    EnhancementMode::from_toml_str(&raw).ok_or_else(|| {
        format!(
            "Profile '{profile_name}' has invalid enhancement_mode '{raw}' (expected auto, none, or custom)"
        )
    })
}

fn parse_myth2_profile(
    profile_name: &str,
    table: &dyn toml_edit::TableLike,
) -> Result<Myth2PluginProfile, String> {
    let interface = read_optional_string(table, "interface")?;
    let enhancement_mode = read_enhancement_mode(profile_name, table)?;
    let enhancement_packs = read_string_array(table, "enhancement_packs")?;
    let formation_addon = read_optional_string(table, "formation_addon")?
        .map(|s| AddonChoice::from_toml_str(&s))
        .unwrap_or_default();
    let camera_addon = read_optional_string(table, "camera_addon")?
        .map(|s| AddonChoice::from_toml_str(&s))
        .unwrap_or_default();
    let metaserver = read_optional_string(table, "metaserver")?;
    let disabled_plugins = read_string_array(table, "disabled_plugins")?;
    let local_overrides = match table.get("local_overrides") {
        None => true,
        Some(item) => item.as_bool().ok_or_else(|| {
            format!("Profile '{profile_name}' key 'local_overrides' must be a bool")
        })?,
    };
    Ok(Myth2PluginProfile {
        interface,
        enhancement_mode,
        enhancement_packs,
        formation_addon,
        camera_addon,
        metaserver,
        disabled_plugins,
        local_overrides,
    })
}

fn parse_tfl_profile(
    profile_name: &str,
    table: &dyn toml_edit::TableLike,
) -> Result<TflPluginProfile, String> {
    let external_plugin = read_optional_string(table, "external_plugin")?;
    let enhancement_mode = read_enhancement_mode(profile_name, table)?;
    let enhancement_packs = read_string_array(table, "enhancement_packs")?;
    Ok(TflPluginProfile {
        external_plugin,
        enhancement_mode,
        enhancement_packs,
    })
}

fn parse_m3_profile(
    profile_name: &str,
    table: &dyn toml_edit::TableLike,
) -> Result<M3PluginProfile, String> {
    let plugins = read_string_array(table, "plugins")?;
    let local_overrides = match table.get("local_overrides") {
        None => true,
        Some(item) => item.as_bool().ok_or_else(|| {
            format!("Profile '{profile_name}' key 'local_overrides' must be a bool")
        })?,
    };
    Ok(M3PluginProfile {
        plugins,
        local_overrides,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn toml_round_trip_preserves_all_games_and_special_profile_names() {
        let mut cfg = PluginProfilesConfig::default();
        cfg.create_profile(PluginGame::Myth2, "Tournament 1.8.5")
            .unwrap();
        let m2 = cfg.active_myth2_mut();
        m2.interface = Some("800x600".to_owned());
        m2.enhancement_mode = EnhancementMode::Custom;
        m2.enhancement_packs = vec![
            "Magma - Detail Textures".to_owned(),
            "Magma - HD Megapack 1of2".to_owned(),
        ];
        m2.formation_addon = AddonChoice::Named("Asmo's Competitive Formations".to_owned());
        m2.camera_addon = AddonChoice::Stock;
        m2.metaserver = Some("GateofStormsNet".to_owned());
        m2.disabled_plugins = vec!["Chimera Multiplayer".to_owned(), "Old Mod".to_owned()];
        m2.local_overrides = false;

        cfg.create_profile(PluginGame::Tfl, "Purist").unwrap();
        let tfl = cfg.active_tfl_mut();
        tfl.external_plugin = Some("Fallen Campaign.gor".to_owned());
        tfl.enhancement_mode = EnhancementMode::None;

        cfg.create_profile(PluginGame::Myth3, "Wolf Age Modded")
            .unwrap();
        let m3 = cfg.active_myth3_mut();
        m3.plugins = vec!["First.tag".to_owned(), "Second.tag".to_owned()];
        m3.local_overrides = false;

        let serialized = cfg.to_toml_string();
        let parsed = PluginProfilesConfig::from_toml_str(&serialized).unwrap();
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn empty_or_partial_toml_creates_default_profiles() {
        let parsed = PluginProfilesConfig::from_toml_str("").unwrap();
        assert_eq!(parsed, PluginProfilesConfig::default());
        assert_eq!(parsed.active_profile_name(PluginGame::Myth2), "Default");
        assert_eq!(parsed.active_profile_name(PluginGame::Tfl), "Default");
        assert_eq!(parsed.active_profile_name(PluginGame::Myth3), "Default");

        let partial = r#"
[active]
myth2 = "Missing"

[myth2.profiles."Custom"]
enhancement_mode = "none"
"#;
        let parsed = PluginProfilesConfig::from_toml_str(partial).unwrap();
        assert_eq!(parsed.active_profile_name(PluginGame::Myth2), "Custom");
        assert!(parsed.active_myth2().unwrap().local_overrides);
        assert_eq!(parsed.active_profile_name(PluginGame::Tfl), "Default");
        assert_eq!(parsed.active_profile_name(PluginGame::Myth3), "Default");
        assert!(parsed.active_myth3().unwrap().local_overrides);
    }

    #[test]
    fn profile_crud_enforces_invariants() {
        let mut cfg = PluginProfilesConfig::default();

        assert!(cfg.delete_profile(PluginGame::Myth2, "Default").is_err());
        assert!(cfg.create_profile(PluginGame::Myth2, "   ").is_err());
        assert!(cfg.create_profile(PluginGame::Myth2, "default").is_err());
        assert!(cfg.create_profile(PluginGame::Myth2, "bad\nname").is_err());

        cfg.create_profile(PluginGame::Myth2, "Campaign").unwrap();
        cfg.active_myth2_mut().metaserver = Some("bagrada metaserver".to_owned());
        assert_eq!(cfg.active_profile_name(PluginGame::Myth2), "Campaign");

        cfg.clone_profile(PluginGame::Myth2, "Campaign", "Campaign Copy")
            .unwrap();
        assert_eq!(cfg.active_profile_name(PluginGame::Myth2), "Campaign Copy");
        assert_eq!(
            cfg.active_myth2().unwrap().metaserver.as_deref(),
            Some("bagrada metaserver")
        );

        assert!(
            cfg.rename_profile(PluginGame::Myth2, "Campaign Copy", "campaign")
                .is_err()
        );
        cfg.rename_profile(PluginGame::Myth2, "Campaign Copy", "Co-op")
            .unwrap();
        assert_eq!(cfg.active_profile_name(PluginGame::Myth2), "Co-op");
        assert!(cfg.myth2.contains_key("Co-op"));
        assert!(!cfg.myth2.contains_key("Campaign Copy"));

        cfg.delete_profile(PluginGame::Myth2, "Co-op").unwrap();
        assert_eq!(cfg.active_profile_name(PluginGame::Myth2), "Default");

        cfg.delete_profile(PluginGame::Myth2, "Default").unwrap();
        assert_eq!(cfg.profile_names(PluginGame::Myth2), vec!["Campaign"]);
        assert_eq!(cfg.active_profile_name(PluginGame::Myth2), "Campaign");
        assert!(cfg.delete_profile(PluginGame::Myth2, "Campaign").is_err());
    }

    #[test]
    fn cli_arg_builders_are_deterministic_and_empty_for_defaults() {
        let cfg = PluginProfilesConfig::default();
        assert!(cfg.active_cli_args(PluginGame::Myth2).is_empty());
        assert!(cfg.active_cli_args(PluginGame::Tfl).is_empty());
        assert!(cfg.active_cli_args(PluginGame::Myth3).is_empty());

        let m2 = Myth2PluginProfile {
            interface: Some("Expansive 1024".to_owned()),
            enhancement_mode: EnhancementMode::Custom,
            enhancement_packs: vec!["Pack One".to_owned(), "Pack Two".to_owned()],
            formation_addon: AddonChoice::Named("Asmo's Competitive Formations".to_owned()),
            camera_addon: AddonChoice::Stock,
            metaserver: Some("GateofStormsNet".to_owned()),
            disabled_plugins: vec!["Mod A".to_owned(), "Mod B".to_owned()],
            local_overrides: false,
        };
        assert_eq!(
            m2.cli_args(),
            vec![
                "--menu-art",
                "Expansive 1024",
                "--enhancement-pack",
                "Pack One",
                "--enhancement-pack",
                "Pack Two",
                "--formation-addon",
                "Asmo's Competitive Formations",
                "--camera-addon",
                "stock",
                "--metaserver-plugin",
                "GateofStormsNet",
                "--disabled-plugins",
                "Mod A",
                "--disabled-plugins",
                "Mod B",
                "--no-local",
            ]
        );

        let m2_custom_empty = Myth2PluginProfile {
            enhancement_mode: EnhancementMode::Custom,
            enhancement_packs: Vec::new(),
            ..Default::default()
        };
        assert_eq!(
            m2_custom_empty.cli_args(),
            vec!["--enhancement-pack", "none"]
        );

        let tfl_none = TflPluginProfile {
            external_plugin: None,
            enhancement_mode: EnhancementMode::None,
            enhancement_packs: vec!["Ignored".to_owned()],
        };
        assert_eq!(tfl_none.cli_args(), vec!["--enhancement-pack", "none"]);

        let tfl_custom = TflPluginProfile {
            external_plugin: Some("  Campaign Mod.gor  ".to_owned()),
            enhancement_mode: EnhancementMode::Custom,
            enhancement_packs: vec!["TFL Detail".to_owned()],
        };
        assert_eq!(
            tfl_custom.cli_args(),
            vec![
                "--tfl-plugin",
                "Campaign Mod.gor",
                "--enhancement-pack",
                "TFL Detail",
            ]
        );

        let tfl_blank_plugin = TflPluginProfile {
            external_plugin: Some("   ".to_owned()),
            enhancement_mode: EnhancementMode::Auto,
            enhancement_packs: Vec::new(),
        };
        assert!(tfl_blank_plugin.cli_args().is_empty());

        let m3 = M3PluginProfile {
            plugins: vec!["WolfPack.tag".to_owned(), "Extras.tag".to_owned()],
            local_overrides: true,
        };
        assert_eq!(
            m3.cli_args(),
            vec!["--plugin", "WolfPack.tag", "--plugin", "Extras.tag",]
        );

        let m3_no_local = M3PluginProfile {
            plugins: vec!["WolfPack.tag".to_owned()],
            local_overrides: false,
        };
        assert_eq!(
            m3_no_local.cli_args(),
            vec!["--plugin", "WolfPack.tag", "--no-local"]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn atomic_file_load_and_save_round_trip() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("mandrake-conf-plugins-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let initial = PluginProfilesConfig::load_from_config_dir(&dir).unwrap();
        assert_eq!(initial, PluginProfilesConfig::default());

        let mut updated = initial;
        updated.create_profile(PluginGame::Myth3, "Custom").unwrap();
        updated
            .active_myth3_mut()
            .plugins
            .push("Mod.tag".to_owned());
        updated.active_myth3_mut().local_overrides = true;
        updated.save_to_config_dir(&dir).unwrap();

        let reloaded = PluginProfilesConfig::load_from_config_dir(&dir).unwrap();
        assert_eq!(reloaded, updated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tfl_external_plugin_normalizes_whitespace_and_omits_blank_in_toml() {
        let raw = r#"
[active]
tfl = "Trimmed"

[tfl.profiles."Blank"]
external_plugin = "   "
enhancement_mode = "auto"
enhancement_packs = []

[tfl.profiles."Trimmed"]
external_plugin = "  CustomCampaign.gor  "
enhancement_mode = "auto"
enhancement_packs = []
"#;
        let parsed = PluginProfilesConfig::from_toml_str(raw).unwrap();
        assert_eq!(parsed.tfl["Blank"].external_plugin, None);
        assert_eq!(
            parsed.tfl["Trimmed"].external_plugin.as_deref(),
            Some("CustomCampaign.gor")
        );

        let mut with_blank = PluginProfilesConfig::default();
        with_blank.active_tfl_mut().external_plugin = Some(" \t ".to_owned());
        let serialized = with_blank.to_toml_string();
        assert!(!serialized.contains("external_plugin"));
        let reparsed = PluginProfilesConfig::from_toml_str(&serialized).unwrap();
        assert_eq!(reparsed.active_tfl().unwrap().external_plugin, None);
    }
}
