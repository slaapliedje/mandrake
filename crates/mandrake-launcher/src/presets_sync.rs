use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mandrake_tag::plugin_catalog::{Myth2PluginInfo, TflEnhancementEntry, TflGorEntry};
use mandrake_tag::tfl::Game;

use crate::updater::{
    CURRENT_VERSION, is_loopback_http_url, is_valid_sha256_hex, read_bounded_response,
    sha256_file_hex, sha256_hex, verify_sha256_hex,
};

pub const DEFAULT_PRESETS_BASE_URL: &str = "https://bbeazley.github.io/mandrake-presets";
pub const PRESETS_URL_ENV: &str = "MANDRAKE_PRESETS_URL";
pub const SUPPORTED_INDEX_FORMAT_VERSION: u64 = 1;
pub const SUPPORTED_PRESET_SCHEMA_VERSION: u64 = 1;
pub const MAX_INDEX_JSON_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_PRESET_TOML_BYTES: u64 = 256 * 1024;

const MANIFEST_FORMAT_VERSION: u64 = 1;
const MANIFEST_FILE_NAME: &str = "manifest.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDocument {
    pub format_version: u64,
    pub generated_at: String,
    pub presets: Vec<IndexPresetEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPresetEntry {
    pub id: String,
    pub game: String,
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub schema_version: u64,
    pub plugins: Vec<String>,
    pub checksums: Vec<String>,
    pub author: Option<String>,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedManifestEntry {
    pub id: String,
    pub file_name: String,
    pub game: String,
    pub sha256: String,
    pub author: Option<String>,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncedManifest {
    pub format_version: u64,
    pub entries: Vec<SyncedManifestEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPluginRef {
    pub game: Game,
    pub name: String,
    pub stem: String,
    pub checksum: Option<u32>,
}

impl InstalledPluginRef {
    pub fn from_myth2(info: &Myth2PluginInfo) -> Self {
        let stem = non_numeric_stem(&info.file_name)
            .unwrap_or(&info.file_name)
            .to_owned();
        Self {
            game: Game::Myth2,
            name: info.plugin_name.clone(),
            stem,
            checksum: Some(info.checksum),
        }
    }

    pub fn from_tfl_enhancement(entry: &TflEnhancementEntry) -> Self {
        let stem = non_numeric_stem(&entry.file_name)
            .unwrap_or(&entry.file_name)
            .to_owned();
        Self {
            game: Game::Tfl,
            name: entry.plugin_name.clone(),
            stem,
            checksum: Some(entry.checksum),
        }
    }

    pub fn from_tfl_gor(entry: &TflGorEntry) -> Self {
        let stem = non_numeric_stem(&entry.file_name)
            .unwrap_or(&entry.file_name)
            .to_owned();
        let name = if entry.archive_name.trim().is_empty() {
            entry.file_name.clone()
        } else {
            entry.archive_name.clone()
        };
        Self {
            game: Game::Tfl,
            name,
            stem,
            checksum: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetSyncReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub installed_plugins_checked: usize,
    pub warnings: Vec<String>,
}

impl PresetSyncReport {
    pub fn summary_message(&self) -> String {
        let total_synced = self.added + self.updated + self.unchanged;
        if total_synced == 0 && self.removed == 0 {
            if self.installed_plugins_checked == 0 {
                return "No installed Myth II or TFL plugins found to sync presets for.".to_owned();
            }
            if self.installed_plugins_checked == 1 {
                return "No community presets matched your 1 installed plugin.".to_owned();
            }
            return format!(
                "No community presets matched your {} installed plugins.",
                self.installed_plugins_checked
            );
        }

        if self.added == 0 && self.updated == 0 && self.removed == 0 {
            return format!(
                "All installed plugin presets are up to date ({} synced).",
                self.unchanged
            );
        }

        let mut parts = Vec::new();
        if self.added > 0 {
            parts.push(format!("{} added", self.added));
        }
        if self.updated > 0 {
            parts.push(format!("{} updated", self.updated));
        }
        if self.unchanged > 0 {
            parts.push(format!("{} up to date", self.unchanged));
        }
        if self.removed > 0 {
            parts.push(format!("{} removed", self.removed));
        }
        let plugin_word = if self.installed_plugins_checked == 1 {
            "plugin"
        } else {
            "plugins"
        };
        format!(
            "Synced plugin presets: {} ({} {plugin_word} checked).",
            parts.join(", "),
            self.installed_plugins_checked
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetSource {
    Local,
    Bundled,
    Synced,
}

impl PresetSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Bundled => "Bundled",
            Self::Synced => "Synced",
        }
    }

    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Local => "Preset: Local",
            Self::Bundled => "Preset: Bundled",
            Self::Synced => "Preset: Synced",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPresetInfo {
    pub source: PresetSource,
    pub author: Option<String>,
    pub notes: Option<String>,
    pub path: PathBuf,
}

pub fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_PRESETS_BASE_URL.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn validate_presets_base_url(raw: &str) -> Result<String, String> {
    let normalized = normalize_base_url(raw);
    if normalized.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(format!(
            "Invalid presets URL `{normalized}`: contains control characters or whitespace."
        ));
    }
    let uri: ureq::http::Uri = normalized
        .parse()
        .map_err(|_| format!("Invalid presets URL `{normalized}`."))?;
    let scheme = uri
        .scheme_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("Invalid presets URL `{normalized}`: missing scheme."))?;
    let authority = uri
        .authority()
        .ok_or_else(|| format!("Invalid presets URL `{normalized}`: missing host."))?;
    if authority.as_str().contains('@') || authority.host().is_empty() {
        return Err(format!(
            "Invalid presets URL `{normalized}`: invalid host or userinfo."
        ));
    }
    match scheme.as_str() {
        "https" => Ok(normalized),
        "http" if is_loopback_http_url(&normalized) => Ok(normalized),
        "http" => Err(format!(
            "Refused insecure non-loopback presets URL `{normalized}` (HTTPS is required)."
        )),
        _ => Err(format!(
            "Unsupported scheme in presets URL `{normalized}` (expected https://)."
        )),
    }
}

pub fn resolve_presets_base_url() -> Result<String, String> {
    match std::env::var(PRESETS_URL_ENV) {
        Ok(val) => validate_presets_base_url(&val),
        Err(_) => Ok(DEFAULT_PRESETS_BASE_URL.to_owned()),
    }
}

pub fn synced_presets_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("presets").join("synced")
}

pub fn non_numeric_stem(name: &str) -> Option<&str> {
    let trimmed = name.trim();
    let (stem, ext) = trimmed.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    ext.chars().any(|c| c.is_ascii_alphabetic()).then_some(stem)
}

pub fn plugin_name_matches(rule_name: &str, active_name: &str) -> bool {
    let rule = rule_name.trim();
    let active = active_name.trim();
    if rule.is_empty() || active.is_empty() {
        return false;
    }
    if rule.eq_ignore_ascii_case(active) {
        return true;
    }
    let rule_stem = non_numeric_stem(rule);
    let active_stem = non_numeric_stem(active);
    if let Some(rs) = rule_stem
        && rs.eq_ignore_ascii_case(active)
    {
        return true;
    }
    if let Some(as_) = active_stem
        && rule.eq_ignore_ascii_case(as_)
    {
        return true;
    }
    if let (Some(rs), Some(as_)) = (rule_stem, active_stem)
        && rs.eq_ignore_ascii_case(as_)
    {
        return true;
    }
    false
}

pub fn parse_checksum_u32(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn game_str(game: Game) -> Option<&'static str> {
    match game {
        Game::Myth2 => Some("myth2"),
        Game::Tfl => Some("tfl"),
        Game::Myth3 => None,
    }
}

fn parse_game_str(raw: &str) -> Option<Game> {
    match raw.trim() {
        "myth2" => Some(Game::Myth2),
        "tfl" => Some(Game::Tfl),
        _ => None,
    }
}

pub fn validate_preset_rel_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("Preset path is empty.".to_owned());
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(format!("Preset path `{path}` must be relative."));
    }
    if path.contains('\\') || path.contains(':') || path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!(
            "Preset path `{path}` contains forbidden characters."
        ));
    }
    if !path.to_ascii_lowercase().ends_with(".toml") {
        return Err(format!("Preset path `{path}` must end with .toml."));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('.') {
            return Err(format!(
                "Preset path `{path}` contains an unsafe path segment."
            ));
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(format!(
                "Preset path `{path}` contains unsupported characters in segment `{segment}`."
            ));
        }
    }
    Ok(())
}

pub fn safe_synced_filename(id: &str) -> Result<String, String> {
    if id.is_empty() {
        return Err("Preset id is empty.".to_owned());
    }
    if id.starts_with('/')
        || id.ends_with('/')
        || id.contains('\\')
        || id.contains(':')
        || id.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(format!("Preset id `{id}` contains forbidden characters."));
    }

    let mut clean_parts = Vec::new();
    for segment in id.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('.') {
            return Err(format!("Preset id `{id}` contains an unsafe segment."));
        }
        let seg_no_ext = segment.strip_suffix(".toml").unwrap_or(segment);
        if seg_no_ext.is_empty()
            || !seg_no_ext
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(format!(
                "Preset id `{id}` contains unsupported characters in segment `{segment}`."
            ));
        }
        clean_parts.push(seg_no_ext.to_ascii_lowercase());
    }

    let file_name = format!("{}.toml", clean_parts.join("__"));
    if file_name.len() > 200 || file_name.eq_ignore_ascii_case(MANIFEST_FILE_NAME) {
        return Err(format!("Preset id `{id}` produces an invalid filename."));
    }
    Ok(file_name)
}

fn is_safe_manifest_filename(file_name: &str) -> bool {
    !file_name.is_empty()
        && file_name != "."
        && file_name != ".."
        && !file_name.starts_with('.')
        && !file_name.contains('/')
        && !file_name.contains('\\')
        && !file_name.contains(':')
        && file_name.to_ascii_lowercase().ends_with(".toml")
        && !file_name.eq_ignore_ascii_case(MANIFEST_FILE_NAME)
}

fn non_empty_trimmed(val: Option<&str>) -> Option<String> {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_string_list(val: Option<&serde_json::Value>) -> Vec<String> {
    val.and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_index_json(bytes: &[u8]) -> Result<IndexDocument, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| format!("Invalid plugin presets index.json: {e}"))?;

    let format_version = value
        .get("format_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "Presets index.json is missing integer format_version.".to_owned())?;

    if format_version != SUPPORTED_INDEX_FORMAT_VERSION {
        return Err(format!(
            "Unsupported presets index format_version {format_version} (this launcher supports version {SUPPORTED_INDEX_FORMAT_VERSION})."
        ));
    }

    let generated_at = value
        .get("generated_at")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();

    let raw_presets = value
        .get("presets")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "Presets index.json is missing presets array.".to_owned())?;

    let mut presets = Vec::with_capacity(raw_presets.len());
    for item in raw_presets {
        let Some(id) = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(game) = item
            .get("game")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| parse_game_str(s).is_some())
        else {
            continue;
        };
        let Some(path) = item
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(sha256) = item
            .get("sha256")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let bytes = item
            .get("bytes")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let schema_version = item
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let plugins = parse_string_list(item.get("plugins"));
        let checksums = parse_string_list(item.get("checksums"));
        let author = non_empty_trimmed(item.get("author").and_then(serde_json::Value::as_str));
        let notes = non_empty_trimmed(item.get("notes").and_then(serde_json::Value::as_str));

        presets.push(IndexPresetEntry {
            id: id.to_owned(),
            game: game.to_ascii_lowercase(),
            path: path.to_owned(),
            sha256: sha256.to_ascii_lowercase(),
            bytes,
            schema_version,
            plugins,
            checksums,
            author,
            notes,
        });
    }

    Ok(IndexDocument {
        format_version,
        generated_at,
        presets,
    })
}

fn load_synced_manifest(synced_dir: &Path) -> Result<Option<SyncedManifest>, String> {
    let path = synced_dir.join(MANIFEST_FILE_NAME);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;

    let format_version = value
        .get("format_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(MANIFEST_FORMAT_VERSION);

    let mut entries = Vec::new();
    if let Some(arr) = value.get("entries").and_then(serde_json::Value::as_array) {
        for item in arr {
            let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(file_name) = item.get("file_name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let game = item
                .get("game")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let sha256 = item
                .get("sha256")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let author = non_empty_trimmed(item.get("author").and_then(serde_json::Value::as_str));
            let notes = non_empty_trimmed(item.get("notes").and_then(serde_json::Value::as_str));

            entries.push(SyncedManifestEntry {
                id: id.to_owned(),
                file_name: file_name.to_owned(),
                game,
                sha256,
                author,
                notes,
            });
        }
    }

    Ok(Some(SyncedManifest {
        format_version,
        entries,
    }))
}

fn save_synced_manifest(synced_dir: &Path, manifest: &SyncedManifest) -> Result<(), String> {
    let entries_json: Vec<serde_json::Value> = manifest
        .entries
        .iter()
        .map(|entry| {
            let mut obj = serde_json::Map::new();
            obj.insert("id".to_owned(), serde_json::Value::String(entry.id.clone()));
            obj.insert(
                "file_name".to_owned(),
                serde_json::Value::String(entry.file_name.clone()),
            );
            obj.insert(
                "game".to_owned(),
                serde_json::Value::String(entry.game.clone()),
            );
            obj.insert(
                "sha256".to_owned(),
                serde_json::Value::String(entry.sha256.clone()),
            );
            if let Some(author) = &entry.author {
                obj.insert(
                    "author".to_owned(),
                    serde_json::Value::String(author.clone()),
                );
            }
            if let Some(notes) = &entry.notes {
                obj.insert("notes".to_owned(), serde_json::Value::String(notes.clone()));
            }
            serde_json::Value::Object(obj)
        })
        .collect();

    let payload = serde_json::json!({
        "format_version": manifest.format_version,
        "entries": entries_json,
    });
    let mut bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|e| format!("Failed to serialize synced preset manifest: {e}"))?;
    bytes.push(b'\n');
    let dest = synced_dir.join(MANIFEST_FILE_NAME);
    mandrake_common::desktop::write_replacing(&dest, &bytes)
        .map_err(|e| format!("Failed to write {}: {e}", dest.display()))
}

fn build_presets_agent(allow_loopback_http: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(20)))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build()
        .into()
}

fn entry_matches_installed(
    entry: &IndexPresetEntry,
    installed_plugins: &[InstalledPluginRef],
) -> bool {
    let Some(entry_game) = parse_game_str(&entry.game) else {
        return false;
    };
    let parsed_checksums: Vec<u32> = entry
        .checksums
        .iter()
        .filter_map(|raw| parse_checksum_u32(raw))
        .collect();

    installed_plugins.iter().any(|plugin| {
        if plugin.game != entry_game {
            return false;
        }
        if let Some(cs) = plugin.checksum
            && parsed_checksums.contains(&cs)
        {
            return true;
        }
        entry.plugins.iter().any(|rule| {
            plugin_name_matches(rule, &plugin.name)
                || (!plugin.stem.is_empty() && plugin_name_matches(rule, &plugin.stem))
        })
    })
}

fn validate_downloaded_preset_bytes(
    bytes: &[u8],
    expected_sha256: &str,
    entry_id: &str,
    expected_game: &str,
) -> Result<(), String> {
    let actual_sha256 = sha256_hex(bytes);
    verify_sha256_hex(&actual_sha256, expected_sha256, entry_id)?;

    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("Preset `{entry_id}` is not valid UTF-8: {e}"))?;
    let doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("Preset `{entry_id}` is not valid TOML: {e}"))?;

    let table = doc.as_table();
    let sv_item = table.get("schema_version").ok_or_else(|| {
        format!("Preset `{entry_id}` is missing required `schema_version = {SUPPORTED_PRESET_SCHEMA_VERSION}`.")
    })?;
    let Some(sv) = sv_item.as_integer() else {
        return Err(format!(
            "Preset `{entry_id}` has a non-integer schema_version."
        ));
    };
    if sv < 1 || sv as u64 > SUPPORTED_PRESET_SCHEMA_VERSION {
        return Err(format!(
            "Preset `{entry_id}` uses unsupported schema_version {sv}."
        ));
    }

    if let Some(game_item) = table.get("game") {
        let Some(raw_game) = game_item.as_str() else {
            return Err(format!(
                "Preset `{entry_id}` has a non-string `game` field."
            ));
        };
        if parse_game_str(raw_game).is_none() {
            return Err(format!(
                "Preset `{entry_id}` has invalid `game = \"{raw_game}\"` (expected \"myth2\" or \"tfl\")."
            ));
        }
        if raw_game.trim() != expected_game {
            return Err(format!(
                "Preset `{entry_id}` declares `game = \"{raw_game}\"` which does not match index game `{expected_game}`."
            ));
        }
    }

    let has_plugin = table
        .get("plugin")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let has_plugins = table
        .get("plugins")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .any(|s| !s.trim().is_empty())
        });

    let mut has_checksums = false;
    if let Some(cs_item) = table.get("checksums") {
        let Some(arr) = cs_item.as_array() else {
            return Err(format!(
                "Preset `{entry_id}` has a non-array `checksums` field."
            ));
        };
        for v in arr.iter() {
            let Some(raw) = v.as_str() else {
                return Err(format!(
                    "Preset `{entry_id}` has a non-string `checksums` entry (expected 8-hex-digit string)."
                ));
            };
            if parse_checksum_u32(raw).is_none() {
                return Err(format!(
                    "Preset `{entry_id}` has invalid checksum `{raw}` (expected 8-hex-digit string)."
                ));
            }
            has_checksums = true;
        }
    }

    if !has_plugin && !has_plugins && !has_checksums {
        return Err(format!(
            "Preset `{entry_id}` is missing required plugin/plugins/checksums scope."
        ));
    }

    Ok(())
}

pub fn sync_plugin_presets(
    config_dir: &Path,
    installed_plugins: &[InstalledPluginRef],
    base_url: &str,
) -> Result<PresetSyncReport, String> {
    let base = validate_presets_base_url(base_url)?;
    let agent = build_presets_agent(is_loopback_http_url(&base));

    let index_url = format!("{base}/index.json");
    let mut index_resp = agent.get(&index_url).call().map_err(|e| {
        format!("Could not reach plugin presets server (offline or unreachable): {e}")
    })?;
    let index_status = index_resp.status().as_u16();
    let index_bytes = read_bounded_response(&mut index_resp, MAX_INDEX_JSON_BYTES)?;
    if index_status != 200 {
        return Err(format!(
            "Failed to fetch plugin presets index (HTTP {index_status})."
        ));
    }
    let index = parse_index_json(&index_bytes)?;

    let mut report = PresetSyncReport {
        installed_plugins_checked: installed_plugins.len(),
        ..Default::default()
    };

    let synced_dir = synced_presets_dir(config_dir);
    let old_manifest_opt = match load_synced_manifest(&synced_dir) {
        Ok(m) => m,
        Err(err) => {
            report.warnings.push(err);
            None
        }
    };
    let had_old_manifest = old_manifest_opt.is_some();
    let old_manifest = old_manifest_opt.unwrap_or(SyncedManifest {
        format_version: MANIFEST_FORMAT_VERSION,
        entries: Vec::new(),
    });

    let mut seen_filenames = HashSet::new();
    let mut new_entries = Vec::new();

    for entry in &index.presets {
        if let Err(err) = validate_preset_rel_path(&entry.path) {
            report
                .warnings
                .push(format!("Skipped `{}`: {err}", entry.id));
            continue;
        }
        let file_name = match safe_synced_filename(&entry.id) {
            Ok(name) => name,
            Err(err) => {
                report
                    .warnings
                    .push(format!("Skipped `{}`: {err}", entry.id));
                continue;
            }
        };
        if entry.schema_version < 1 || entry.schema_version > SUPPORTED_PRESET_SCHEMA_VERSION {
            report.warnings.push(format!(
                "Skipped `{}`: unsupported schema_version {}.",
                entry.id, entry.schema_version
            ));
            continue;
        }
        if !is_valid_sha256_hex(&entry.sha256) {
            report.warnings.push(format!(
                "Skipped `{}`: invalid SHA-256 digest in index.",
                entry.id
            ));
            continue;
        }
        if entry.bytes > MAX_PRESET_TOML_BYTES {
            report.warnings.push(format!(
                "Skipped `{}`: preset size ({} bytes) exceeds 256 KiB limit.",
                entry.id, entry.bytes
            ));
            continue;
        }

        if !entry_matches_installed(entry, installed_plugins) {
            continue;
        }

        if !seen_filenames.insert(file_name.clone()) {
            report.warnings.push(format!(
                "Skipped duplicate preset filename `{file_name}` for `{}`.",
                entry.id
            ));
            continue;
        }

        let dest_path = synced_dir.join(&file_name);
        let existed_before = dest_path.is_file()
            || old_manifest
                .entries
                .iter()
                .any(|e| e.file_name == file_name);

        if dest_path.is_file()
            && let Ok(existing_sha) = sha256_file_hex(&dest_path)
            && existing_sha.eq_ignore_ascii_case(&entry.sha256)
        {
            report.unchanged += 1;
            new_entries.push(SyncedManifestEntry {
                id: entry.id.clone(),
                file_name,
                game: entry.game.clone(),
                sha256: entry.sha256.clone(),
                author: entry.author.clone(),
                notes: entry.notes.clone(),
            });
            continue;
        }

        let preset_url = format!("{base}/{}", entry.path);
        let download_res = (|| -> Result<Vec<u8>, String> {
            let mut resp = agent
                .get(&preset_url)
                .call()
                .map_err(|e| format!("Failed to download preset `{}`: {e}", entry.id))?;
            let status = resp.status().as_u16();
            let body = read_bounded_response(&mut resp, MAX_PRESET_TOML_BYTES)?;
            if status != 200 {
                return Err(format!(
                    "Failed to download preset `{}` (HTTP {status}).",
                    entry.id
                ));
            }
            validate_downloaded_preset_bytes(&body, &entry.sha256, &entry.id, &entry.game)?;
            Ok(body)
        })();

        match download_res {
            Ok(body) => {
                if let Err(err) = mandrake_common::desktop::write_replacing(&dest_path, &body)
                    .map_err(|e| format!("Failed to write {}: {e}", dest_path.display()))
                {
                    report.warnings.push(err);
                    if let Some(prev) = old_manifest
                        .entries
                        .iter()
                        .find(|e| e.file_name == file_name)
                        && dest_path.is_file()
                    {
                        new_entries.push(prev.clone());
                    }
                    continue;
                }
                if existed_before {
                    report.updated += 1;
                } else {
                    report.added += 1;
                }
                new_entries.push(SyncedManifestEntry {
                    id: entry.id.clone(),
                    file_name,
                    game: entry.game.clone(),
                    sha256: entry.sha256.clone(),
                    author: entry.author.clone(),
                    notes: entry.notes.clone(),
                });
            }
            Err(err) => {
                report.warnings.push(err);
                if let Some(prev) = old_manifest
                    .entries
                    .iter()
                    .find(|e| e.file_name == file_name)
                    && dest_path.is_file()
                {
                    new_entries.push(prev.clone());
                }
            }
        }
    }

    let kept_files: HashSet<&str> = new_entries.iter().map(|e| e.file_name.as_str()).collect();
    for old_entry in &old_manifest.entries {
        if !is_safe_manifest_filename(&old_entry.file_name) {
            continue;
        }
        if kept_files.contains(old_entry.file_name.as_str()) {
            continue;
        }
        let stale_path = synced_dir.join(&old_entry.file_name);
        if stale_path.is_file() {
            match fs::remove_file(&stale_path) {
                Ok(()) => report.removed += 1,
                Err(err) => report.warnings.push(format!(
                    "Failed to remove outdated preset {}: {err}",
                    stale_path.display()
                )),
            }
        }
    }

    if !new_entries.is_empty() || had_old_manifest || synced_dir.is_dir() {
        let next_manifest = SyncedManifest {
            format_version: MANIFEST_FORMAT_VERSION,
            entries: new_entries,
        };
        save_synced_manifest(&synced_dir, &next_manifest)?;
    }

    Ok(report)
}

#[derive(Clone, Debug)]
struct ParsedPresetFile {
    source: PresetSource,
    path: PathBuf,
    dir_game_scope: Option<Game>,
    filename_stem: Option<String>,
    declared_game: Option<Game>,
    has_tfl_tables: bool,
    plugins: Vec<String>,
    checksums: Vec<u32>,
    author: Option<String>,
    notes: Option<String>,
}

impl ParsedPresetFile {
    fn has_explicit_scope(&self) -> bool {
        !self.plugins.is_empty() || !self.checksums.is_empty()
    }

    fn matches_game(&self, game: Game) -> bool {
        if let Some(dir_game) = self.dir_game_scope
            && dir_game != game
        {
            return false;
        }
        match self.declared_game {
            Some(declared) if declared == game => true,
            Some(Game::Myth2) if game == Game::Tfl => self.has_tfl_tables,
            Some(_) => false,
            None => true,
        }
    }

    fn matches_plugin(
        &self,
        game: Game,
        plugin_name: &str,
        file_name: Option<&str>,
        checksum: Option<u32>,
    ) -> bool {
        if !self.matches_game(game) {
            return false;
        }

        if self.has_explicit_scope() {
            if let Some(cs) = checksum
                && self.checksums.contains(&cs)
            {
                return true;
            }
            return self.plugins.iter().any(|rule| {
                plugin_name_matches(rule, plugin_name)
                    || file_name.is_some_and(|fname| plugin_name_matches(rule, fname))
            });
        }

        if let Some(stem) = &self.filename_stem {
            return plugin_name_matches(stem, plugin_name)
                || file_name.is_some_and(|fname| plugin_name_matches(stem, fname));
        }

        false
    }

    fn to_info(&self) -> LocalPresetInfo {
        LocalPresetInfo {
            source: self.source,
            author: self.author.clone(),
            notes: self.notes.clone(),
            path: self.path.clone(),
        }
    }
}

fn parse_local_preset_file(
    path: &Path,
    source: PresetSource,
    dir_game_scope: Option<Game>,
    filename_stem: Option<String>,
) -> Option<ParsedPresetFile> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_PRESET_TOML_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let table = doc.as_table();

    if let Some(sv_item) = table.get("schema_version")
        && sv_item.as_integer().is_none_or(|sv| sv < 1)
    {
        return None;
    }

    let declared_game = match table.get("game") {
        Some(game_item) => Some(game_item.as_str().and_then(parse_game_str)?),
        None => None,
    };

    let has_tfl_tables = table.get("tfl").is_some()
        || ["lighting", "fog", "water", "projectile_lighting"]
            .iter()
            .any(|section| {
                table
                    .get(section)
                    .and_then(|v| v.as_table())
                    .and_then(|t| t.get("tfl"))
                    .is_some()
            });

    let mut plugins = Vec::new();
    if let Some(p) = table
        .get("plugin")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        plugins.push(p.to_owned());
    }
    if let Some(arr) = table.get("plugins").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(p) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                plugins.push(p.to_owned());
            }
        }
    }

    let mut checksums = Vec::new();
    if let Some(arr) = table.get("checksums").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(cs) = item.as_str().and_then(parse_checksum_u32) {
                checksums.push(cs);
            }
        }
    }

    let meta_table = table.get("meta").and_then(|v| v.as_table());
    let author = non_empty_trimmed(
        meta_table
            .and_then(|m| m.get("author"))
            .and_then(|v| v.as_str()),
    );
    let notes = non_empty_trimmed(
        meta_table
            .and_then(|m| m.get("notes"))
            .and_then(|v| v.as_str()),
    );

    Some(ParsedPresetFile {
        source,
        path: path.to_path_buf(),
        dir_game_scope,
        filename_stem,
        declared_game,
        has_tfl_tables,
        plugins,
        checksums,
        author,
        notes,
    })
}

fn sorted_toml_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".toml").then_some((lower, e.path()))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn scan_subdir_presets(
    dir: &Path,
    source: PresetSource,
    dir_game_scope: Option<Game>,
    out: &mut Vec<ParsedPresetFile>,
) {
    for (_, path) in sorted_toml_files(dir) {
        if let Some(parsed) = parse_local_preset_file(&path, source, dir_game_scope, None)
            && parsed.has_explicit_scope()
        {
            out.push(parsed);
        }
    }
}

fn scan_bundled_plugins_dir(plugins_dir: &Path, game: Game, out: &mut Vec<ParsedPresetFile>) {
    let files = sorted_toml_files(plugins_dir);
    for suffix in [".lighting.toml", ".preset.toml"] {
        for (lower, path) in &files {
            if let Some(stem_lower) = lower.strip_suffix(suffix)
                && !stem_lower.is_empty()
                && let Some(parsed) = parse_local_preset_file(
                    path,
                    PresetSource::Bundled,
                    Some(game),
                    Some(stem_lower.to_owned()),
                )
            {
                out.push(parsed);
            }
        }
    }

    scan_subdir_presets(
        &plugins_dir.join("lighting"),
        PresetSource::Bundled,
        Some(game),
        out,
    );
    scan_subdir_presets(
        &plugins_dir.join("presets"),
        PresetSource::Bundled,
        Some(game),
        out,
    );
}

#[derive(Clone, Debug, Default)]
pub struct PresetIndex {
    entries: Vec<ParsedPresetFile>,
}

impl PresetIndex {
    pub fn scan(
        config_dir: &Path,
        myth2_plugins_dir: Option<&Path>,
        tfl_plugins_dir: Option<&Path>,
    ) -> Self {
        let mut entries = Vec::new();

        scan_subdir_presets(
            &synced_presets_dir(config_dir),
            PresetSource::Synced,
            None,
            &mut entries,
        );

        if let Some(dir) = myth2_plugins_dir {
            scan_bundled_plugins_dir(dir, Game::Myth2, &mut entries);
        }
        if let Some(dir) = tfl_plugins_dir {
            scan_bundled_plugins_dir(dir, Game::Tfl, &mut entries);
        }

        scan_subdir_presets(
            &config_dir.join("lighting"),
            PresetSource::Local,
            None,
            &mut entries,
        );
        scan_subdir_presets(
            &config_dir.join("presets"),
            PresetSource::Local,
            None,
            &mut entries,
        );

        Self { entries }
    }

    pub fn lookup(
        &self,
        game: Game,
        plugin_name: &str,
        file_name: Option<&str>,
        checksum: Option<u32>,
    ) -> Option<LocalPresetInfo> {
        let mut best: Option<&ParsedPresetFile> = None;
        for entry in &self.entries {
            if entry.matches_plugin(game, plugin_name, file_name, checksum) {
                best = Some(entry);
            }
        }
        best.map(ParsedPresetFile::to_info)
    }
}

pub fn discover_plugin_preset_info(
    config_dir: &Path,
    plugins_dir: Option<&Path>,
    game: Game,
    plugin_name: &str,
    checksum: Option<u32>,
) -> Option<LocalPresetInfo> {
    game_str(game)?;
    let (myth2_dir, tfl_dir) = match game {
        Game::Myth2 => (plugins_dir, None),
        Game::Tfl => (None, plugins_dir),
        Game::Myth3 => (None, None),
    };
    let index = PresetIndex::scan(config_dir, myth2_dir, tfl_dir);
    index.lookup(game, plugin_name, None, checksum)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write as IoWrite};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
    use std::thread;

    use super::*;

    fn fresh_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mandrake-presets-sync-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    struct MockHttpServer {
        base_url: String,
        stop: Arc<AtomicBool>,
        preset_gets: Arc<AtomicUsize>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockHttpServer {
        fn start(routes: HashMap<String, (u16, Vec<u8>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let addr = listener.local_addr().expect("local addr");
            listener.set_nonblocking(true).expect("nonblocking");

            let stop = Arc::new(AtomicBool::new(false));
            let preset_gets = Arc::new(AtomicUsize::new(0));

            let stop_bg = Arc::clone(&stop);
            let preset_gets_bg = Arc::clone(&preset_gets);

            let handle = thread::spawn(move || {
                while !stop_bg.load(AtomicOrdering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                            let mut request_line = String::new();
                            if reader.read_line(&mut request_line).is_err() {
                                continue;
                            }
                            loop {
                                let mut header = String::new();
                                match reader.read_line(&mut header) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) if header == "\r\n" || header == "\n" => break,
                                    Ok(_) => {}
                                }
                            }
                            let path = request_line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("/")
                                .to_owned();
                            if path != "/index.json" {
                                preset_gets_bg.fetch_add(1, AtomicOrdering::Relaxed);
                            }

                            let (status, body) = routes
                                .get(&path)
                                .cloned()
                                .unwrap_or_else(|| (404, b"Not Found".to_vec()));
                            let status_text = match status {
                                200 => "OK",
                                404 => "Not Found",
                                500 => "Internal Server Error",
                                _ => "Error",
                            };
                            let response_head = format!(
                                "HTTP/1.1 {status} {status_text}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(response_head.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                base_url: format!("http://{addr}"),
                stop,
                preset_gets,
                handle: Some(handle),
            }
        }

        fn preset_get_count(&self) -> usize {
            self.preset_gets.load(AtomicOrdering::Relaxed)
        }
    }

    impl Drop for MockHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, AtomicOrdering::Relaxed);
            let _ = std::net::TcpStream::connect(self.base_url.trim_start_matches("http://"));
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn make_index_json(entries: Vec<serde_json::Value>) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "format_version": 1,
            "generated_at": "2026-12-10T00:00:00Z",
            "presets": entries,
        }))
        .expect("serialize index")
    }

    #[test]
    fn matching_helpers_handle_stems_case_and_checksums() {
        assert_eq!(non_numeric_stem("tsg.m2p"), Some("tsg"));
        assert_eq!(non_numeric_stem("Custom.GOR"), Some("Custom"));
        assert_eq!(non_numeric_stem("The Seventh God 1.2"), None);
        assert_eq!(non_numeric_stem(".hidden"), None);

        assert!(plugin_name_matches("The Seventh God", "the seventh god"));
        assert!(plugin_name_matches("tsg", "TSG.m2p"));
        assert!(plugin_name_matches("tsg.m2p", "TSG"));
        assert!(!plugin_name_matches("The Seventh God", "Chimera"));

        assert_eq!(parse_checksum_u32("0x1a2b3c4d"), Some(0x1a2b_3c4d));
        assert_eq!(parse_checksum_u32("0X1A2B3C4D"), Some(0x1a2b_3c4d));
        assert_eq!(parse_checksum_u32("1a2b3c4d"), Some(0x1a2b_3c4d));
        assert_eq!(parse_checksum_u32("0xzzzz"), None);
        assert_eq!(parse_checksum_u32(""), None);
    }

    #[test]
    fn path_and_filename_validation_rejects_traversal_and_unsafe_chars() {
        assert!(validate_preset_rel_path("presets/myth2/the-seventh-god.toml").is_ok());
        assert!(validate_preset_rel_path("../evil.toml").is_err());
        assert!(validate_preset_rel_path("presets/../evil.toml").is_err());
        assert!(validate_preset_rel_path("/etc/passwd.toml").is_err());
        assert!(validate_preset_rel_path("presets\\myth2\\foo.toml").is_err());
        assert!(validate_preset_rel_path("presets/myth2/foo.txt").is_err());

        assert_eq!(
            safe_synced_filename("myth2/the-seventh-god").unwrap(),
            "myth2__the-seventh-god.toml"
        );
        assert!(safe_synced_filename("../evil").is_err());
        assert!(safe_synced_filename("myth2\\evil").is_err());
        assert!(safe_synced_filename("/abs/path").is_err());
    }

    #[test]
    fn end_to_end_sync_add_unchanged_update_and_remove_preserves_user_files() {
        let dir = fresh_temp_dir("e2e-lifecycle");
        let cfg = dir.join("config");
        fs::create_dir_all(cfg.join("presets")).unwrap();
        fs::create_dir_all(cfg.join("lighting")).unwrap();

        let user_preset = cfg.join("presets").join("user-custom.toml");
        let user_lighting = cfg.join("lighting").join("my-tweaks.toml");
        fs::write(&user_preset, "plugin = \"User\"\n").unwrap();
        fs::write(&user_lighting, "plugin = \"User\"\n").unwrap();

        let m2_toml_v1 = br#"schema_version = 1
plugin = "The Seventh God"
game = "myth2"

[meta]
author = "TSG Team"
notes = "Swamp fog and night magic"

[lighting.map.sg10]
darkness = 0.9
"#;
        let tfl_toml = br#"schema_version = 1
checksums = ["0x1a2b3c4d"]
game = "tfl"

[meta]
author = "TFL Modder"
notes = "Enhanced TFL pack"
"#;
        let unused_toml = br#"schema_version = 1
plugin = "Not Installed Mod"
game = "myth2"
"#;

        let index_v1 = make_index_json(vec![
            serde_json::json!({
                "id": "myth2/the-seventh-god",
                "game": "myth2",
                "path": "presets/myth2/the-seventh-god.toml",
                "sha256": sha256_hex(m2_toml_v1),
                "bytes": m2_toml_v1.len(),
                "schema_version": 1,
                "plugins": ["The Seventh God"],
                "checksums": [],
                "author": "TSG Team",
                "notes": "Swamp fog and night magic"
            }),
            serde_json::json!({
                "id": "tfl/tfl-pack",
                "game": "tfl",
                "path": "presets/tfl/tfl-pack.toml",
                "sha256": sha256_hex(tfl_toml),
                "bytes": tfl_toml.len(),
                "schema_version": 1,
                "plugins": ["Different Name"],
                "checksums": ["0x1A2B3C4D"],
                "author": "TFL Modder",
                "notes": "Enhanced TFL pack"
            }),
            serde_json::json!({
                "id": "myth2/not-installed",
                "game": "myth2",
                "path": "presets/myth2/not-installed.toml",
                "sha256": sha256_hex(unused_toml),
                "bytes": unused_toml.len(),
                "schema_version": 1,
                "plugins": ["Not Installed Mod"],
                "checksums": []
            }),
        ]);

        let mut routes_v1 = HashMap::new();
        routes_v1.insert("/index.json".to_owned(), (200, index_v1));
        routes_v1.insert(
            "/presets/myth2/the-seventh-god.toml".to_owned(),
            (200, m2_toml_v1.to_vec()),
        );
        routes_v1.insert(
            "/presets/tfl/tfl-pack.toml".to_owned(),
            (200, tfl_toml.to_vec()),
        );
        routes_v1.insert(
            "/presets/myth2/not-installed.toml".to_owned(),
            (200, unused_toml.to_vec()),
        );

        let installed = vec![
            InstalledPluginRef {
                game: Game::Myth2,
                name: "the seventh god".to_owned(),
                stem: "tsg_v1".to_owned(),
                checksum: Some(0xdead_beef),
            },
            InstalledPluginRef {
                game: Game::Tfl,
                name: "My Renamed Pack".to_owned(),
                stem: "renamed".to_owned(),
                checksum: Some(0x1a2b_3c4d),
            },
        ];

        let server1 = MockHttpServer::start(routes_v1.clone());
        let report1 = sync_plugin_presets(&cfg, &installed, &server1.base_url).expect("sync 1");
        assert_eq!(report1.added, 2);
        assert_eq!(report1.updated, 0);
        assert_eq!(report1.unchanged, 0);
        assert_eq!(report1.removed, 0);
        assert_eq!(report1.installed_plugins_checked, 2);
        assert!(report1.warnings.is_empty());
        assert_eq!(server1.preset_get_count(), 2);

        let synced_dir = synced_presets_dir(&cfg);
        assert!(synced_dir.join("myth2__the-seventh-god.toml").is_file());
        assert!(synced_dir.join("tfl__tfl-pack.toml").is_file());
        assert!(!synced_dir.join("myth2__not-installed.toml").exists());
        assert!(synced_dir.join("manifest.json").is_file());
        drop(server1);

        let server2 = MockHttpServer::start(routes_v1);
        let report2 = sync_plugin_presets(&cfg, &installed, &server2.base_url).expect("sync 2");
        assert_eq!(report2.added, 0);
        assert_eq!(report2.updated, 0);
        assert_eq!(report2.unchanged, 2);
        assert_eq!(report2.removed, 0);
        assert_eq!(server2.preset_get_count(), 0);
        assert_eq!(
            report2.summary_message(),
            "All installed plugin presets are up to date (2 synced)."
        );
        drop(server2);

        let m2_toml_v2 = br#"schema_version = 1
plugin = "The Seventh God"
game = "myth2"

[meta]
author = "TSG Team"
notes = "Updated darkness values"

[lighting.map.sg10]
darkness = 0.85
"#;
        let index_v2 = make_index_json(vec![
            serde_json::json!({
                "id": "myth2/the-seventh-god",
                "game": "myth2",
                "path": "presets/myth2/the-seventh-god.toml",
                "sha256": sha256_hex(m2_toml_v2),
                "bytes": m2_toml_v2.len(),
                "schema_version": 1,
                "plugins": ["The Seventh God"],
                "checksums": [],
                "author": "TSG Team",
                "notes": "Updated darkness values"
            }),
            serde_json::json!({
                "id": "tfl/tfl-pack",
                "game": "tfl",
                "path": "presets/tfl/tfl-pack.toml",
                "sha256": sha256_hex(tfl_toml),
                "bytes": tfl_toml.len(),
                "schema_version": 1,
                "plugins": ["Different Name"],
                "checksums": ["0x1A2B3C4D"]
            }),
        ]);
        let mut routes_v2 = HashMap::new();
        routes_v2.insert("/index.json".to_owned(), (200, index_v2));
        routes_v2.insert(
            "/presets/myth2/the-seventh-god.toml".to_owned(),
            (200, m2_toml_v2.to_vec()),
        );
        routes_v2.insert(
            "/presets/tfl/tfl-pack.toml".to_owned(),
            (200, tfl_toml.to_vec()),
        );

        let server3 = MockHttpServer::start(routes_v2.clone());
        let report3 = sync_plugin_presets(&cfg, &installed, &server3.base_url).expect("sync 3");
        assert_eq!(report3.added, 0);
        assert_eq!(report3.updated, 1);
        assert_eq!(report3.unchanged, 1);
        assert_eq!(report3.removed, 0);
        assert_eq!(server3.preset_get_count(), 1);
        let written = fs::read_to_string(synced_dir.join("myth2__the-seventh-god.toml")).unwrap();
        assert!(written.contains("0.85"));
        drop(server3);

        let untracked_in_synced = synced_dir.join("manual-untracked.toml");
        fs::write(&untracked_in_synced, "plugin = \"Keep Me\"\n").unwrap();

        let only_myth2 = vec![installed[0].clone()];
        let server4 = MockHttpServer::start(routes_v2);
        let report4 = sync_plugin_presets(&cfg, &only_myth2, &server4.base_url).expect("sync 4");
        assert_eq!(report4.added, 0);
        assert_eq!(report4.updated, 0);
        assert_eq!(report4.unchanged, 1);
        assert_eq!(report4.removed, 1);
        assert!(synced_dir.join("myth2__the-seventh-god.toml").is_file());
        assert!(!synced_dir.join("tfl__tfl-pack.toml").exists());
        assert!(untracked_in_synced.is_file());
        assert!(user_preset.is_file());
        assert!(user_lighting.is_file());
        drop(server4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_mismatch_path_traversal_and_unsupported_schema_are_rejected_cleanly() {
        let dir = fresh_temp_dir("security-checks");
        let cfg = dir.join("config");
        fs::create_dir_all(&cfg).unwrap();

        let good_body = br#"schema_version = 1
plugin = "Good Mod"
game = "myth2"
"#;
        let bad_body = br#"schema_version = 1
plugin = "Corrupted Mod"
game = "myth2"
"#;
        let unscoped_body = br#"schema_version = 1
[lighting.map.sg10]
darkness = 0.5
"#;

        let index = make_index_json(vec![
            serde_json::json!({
                "id": "myth2/good-mod",
                "game": "myth2",
                "path": "presets/myth2/good-mod.toml",
                "sha256": sha256_hex(good_body),
                "bytes": good_body.len(),
                "schema_version": 1,
                "plugins": ["Good Mod"]
            }),
            serde_json::json!({
                "id": "myth2/corrupted-mod",
                "game": "myth2",
                "path": "presets/myth2/corrupted-mod.toml",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "bytes": bad_body.len(),
                "schema_version": 1,
                "plugins": ["Corrupted Mod"]
            }),
            serde_json::json!({
                "id": "myth2/unscoped-mod",
                "game": "myth2",
                "path": "presets/myth2/unscoped-mod.toml",
                "sha256": sha256_hex(unscoped_body),
                "bytes": unscoped_body.len(),
                "schema_version": 1,
                "plugins": ["Unscoped Mod"]
            }),
            serde_json::json!({
                "id": "myth2/evil",
                "game": "myth2",
                "path": "../evil.toml",
                "sha256": sha256_hex(good_body),
                "bytes": good_body.len(),
                "schema_version": 1,
                "plugins": ["Good Mod"]
            }),
            serde_json::json!({
                "id": "myth2/future",
                "game": "myth2",
                "path": "presets/myth2/future.toml",
                "sha256": sha256_hex(good_body),
                "bytes": good_body.len(),
                "schema_version": 99,
                "plugins": ["Good Mod"]
            }),
        ]);

        let mut routes = HashMap::new();
        routes.insert("/index.json".to_owned(), (200, index));
        routes.insert(
            "/presets/myth2/good-mod.toml".to_owned(),
            (200, good_body.to_vec()),
        );
        routes.insert(
            "/presets/myth2/corrupted-mod.toml".to_owned(),
            (200, bad_body.to_vec()),
        );
        routes.insert(
            "/presets/myth2/unscoped-mod.toml".to_owned(),
            (200, unscoped_body.to_vec()),
        );

        let installed = vec![
            InstalledPluginRef {
                game: Game::Myth2,
                name: "Good Mod".to_owned(),
                stem: "good".to_owned(),
                checksum: None,
            },
            InstalledPluginRef {
                game: Game::Myth2,
                name: "Corrupted Mod".to_owned(),
                stem: "corrupted".to_owned(),
                checksum: None,
            },
            InstalledPluginRef {
                game: Game::Myth2,
                name: "Unscoped Mod".to_owned(),
                stem: "unscoped".to_owned(),
                checksum: None,
            },
        ];

        let server = MockHttpServer::start(routes);
        let report = sync_plugin_presets(&cfg, &installed, &server.base_url).expect("sync");
        assert_eq!(report.added, 1);
        assert_eq!(report.warnings.len(), 4);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("SHA-256 checksum mismatch"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("unsafe path segment"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("unsupported schema_version 99"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("missing required plugin/plugins/checksums scope"))
        );

        let synced_dir = synced_presets_dir(&cfg);
        assert!(synced_dir.join("myth2__good-mod.toml").is_file());
        assert!(!synced_dir.join("myth2__corrupted-mod.toml").exists());
        assert!(!synced_dir.join("myth2__unscoped-mod.toml").exists());
        assert!(!synced_dir.join("myth2__evil.toml").exists());
        assert!(!synced_dir.join("myth2__future.toml").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_server_returns_friendly_error_and_leaves_synced_dir_intact() {
        let dir = fresh_temp_dir("offline");
        let cfg = dir.join("config");
        let synced_dir = synced_presets_dir(&cfg);
        fs::create_dir_all(&synced_dir).unwrap();
        let existing = synced_dir.join("myth2__existing.toml");
        fs::write(&existing, "plugin = \"Existing\"\n").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = listener.local_addr().unwrap();
        drop(listener);

        let err = sync_plugin_presets(&cfg, &[], &format!("http://{closed_addr}"))
            .expect_err("offline server must fail");
        assert!(err.contains("offline or unreachable"));
        assert!(existing.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_plugin_preset_info_resolves_precedence_and_meta() {
        let dir = fresh_temp_dir("discover-precedence");
        let cfg = dir.join("config");
        let plugins_dir = dir.join("myth2").join("plugins");
        fs::create_dir_all(synced_presets_dir(&cfg)).unwrap();
        fs::create_dir_all(cfg.join("presets")).unwrap();
        fs::create_dir_all(&plugins_dir).unwrap();

        let synced_path = synced_presets_dir(&cfg).join("myth2__tsg.toml");
        fs::write(
            &synced_path,
            r#"schema_version = 1
plugin = "The Seventh God"
game = "myth2"

[meta]
author = "Community Author"
notes = "Synced community notes"
"#,
        )
        .unwrap();

        let info = discover_plugin_preset_info(
            &cfg,
            Some(&plugins_dir),
            Game::Myth2,
            "The Seventh God",
            Some(0x1122_3344),
        )
        .expect("synced preset");
        assert_eq!(info.source, PresetSource::Synced);
        assert_eq!(info.author.as_deref(), Some("Community Author"));
        assert_eq!(info.notes.as_deref(), Some("Synced community notes"));
        assert_eq!(info.path, synced_path);

        let bundled_path = plugins_dir.join("The Seventh God.preset.toml");
        fs::write(
            &bundled_path,
            r#"[meta]
author = "Bundled Mapmaker"
notes = "Shipped with plugin"
"#,
        )
        .unwrap();

        let info = discover_plugin_preset_info(
            &cfg,
            Some(&plugins_dir),
            Game::Myth2,
            "The Seventh God",
            Some(0x1122_3344),
        )
        .expect("bundled preset overrides synced");
        assert_eq!(info.source, PresetSource::Bundled);
        assert_eq!(info.author.as_deref(), Some("Bundled Mapmaker"));
        assert_eq!(info.notes.as_deref(), Some("Shipped with plugin"));
        assert_eq!(info.path, bundled_path);

        let local_path = cfg.join("presets").join("local-tsg.toml");
        fs::write(
            &local_path,
            r#"checksums = ["0x11223344"]
game = "myth2"

[meta]
author = "Local User"
notes = "Custom local tweak"
"#,
        )
        .unwrap();

        let info = discover_plugin_preset_info(
            &cfg,
            Some(&plugins_dir),
            Game::Myth2,
            "The Seventh God",
            Some(0x1122_3344),
        )
        .expect("local preset overrides bundled and synced");
        assert_eq!(info.source, PresetSource::Local);
        assert_eq!(info.author.as_deref(), Some("Local User"));
        assert_eq!(info.notes.as_deref(), Some("Custom local tweak"));
        assert_eq!(info.path, local_path);

        assert!(
            discover_plugin_preset_info(
                &cfg,
                Some(&plugins_dir),
                Game::Myth2,
                "Unrelated Plugin",
                Some(0x9999_9999),
            )
            .is_none()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_presets_base_url_rejects_non_loopback_http_and_allows_https_and_loopback() {
        assert_eq!(
            validate_presets_base_url("").unwrap(),
            DEFAULT_PRESETS_BASE_URL
        );
        assert_eq!(
            validate_presets_base_url("https://example.invalid/presets/").unwrap(),
            "https://example.invalid/presets"
        );
        assert_eq!(
            validate_presets_base_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            validate_presets_base_url("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            validate_presets_base_url("http://[::1]:8080").unwrap(),
            "http://[::1]:8080"
        );

        let userinfo_url = format!("https://{}@example.invalid/presets", "user");
        for bad in [
            "http://example.invalid/presets",
            "http://192.168.1.10/presets",
            "ftp://example.invalid/presets",
            userinfo_url.as_str(),
        ] {
            assert!(
                validate_presets_base_url(bad).is_err(),
                "expected rejection for {bad}"
            );
        }

        let dir = fresh_temp_dir("http-reject");
        let err = sync_plugin_presets(&dir, &[], "http://example.invalid/presets")
            .expect_err("non-loopback http must be rejected");
        assert!(err.contains("HTTPS is required"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schema_validation_rejects_integer_checksums_short_hex_and_invalid_game_or_schema_version() {
        assert_eq!(parse_checksum_u32("0x1234"), None);
        assert_eq!(parse_checksum_u32("1234567"), None);
        assert_eq!(parse_checksum_u32("0x12345678"), Some(0x1234_5678));

        let int_checksum = b"schema_version = 1\nchecksums = [305419896]\ngame = \"myth2\"\n";
        let err = validate_downloaded_preset_bytes(
            int_checksum,
            &sha256_hex(int_checksum),
            "myth2/int-cs",
            "myth2",
        )
        .expect_err("integer checksum must be rejected");
        assert!(err.contains("non-string `checksums` entry"));

        let short_checksum = b"schema_version = 1\nchecksums = [\"0x1234\"]\ngame = \"myth2\"\n";
        assert!(
            validate_downloaded_preset_bytes(
                short_checksum,
                &sha256_hex(short_checksum),
                "myth2/short-cs",
                "myth2",
            )
            .is_err()
        );

        let missing_sv = b"plugin = \"Test\"\ngame = \"myth2\"\n";
        assert!(
            validate_downloaded_preset_bytes(
                missing_sv,
                &sha256_hex(missing_sv),
                "myth2/no-sv",
                "myth2",
            )
            .is_err()
        );

        let bad_game = b"schema_version = 1\nplugin = \"Test\"\ngame = \"doom\"\n";
        assert!(
            validate_downloaded_preset_bytes(
                bad_game,
                &sha256_hex(bad_game),
                "myth2/bad-game",
                "myth2",
            )
            .is_err()
        );

        let mismatch_game = b"schema_version = 1\nplugin = \"Test\"\ngame = \"tfl\"\n";
        assert!(
            validate_downloaded_preset_bytes(
                mismatch_game,
                &sha256_hex(mismatch_game),
                "myth2/mismatch",
                "myth2",
            )
            .is_err()
        );

        let dir = fresh_temp_dir("local-strict-scan");
        let cfg = dir.join("config");
        fs::create_dir_all(cfg.join("presets")).unwrap();
        fs::write(
            cfg.join("presets").join("int-cs.toml"),
            "schema_version = 1\nchecksums = [305419896]\ngame = \"myth2\"\n",
        )
        .unwrap();
        fs::write(
            cfg.join("presets").join("bad-game.toml"),
            "schema_version = 1\nplugin = \"BadGameMod\"\ngame = \"doom\"\n",
        )
        .unwrap();
        fs::write(
            cfg.join("presets").join("bad-sv.toml"),
            "schema_version = 0\nplugin = \"BadSvMod\"\ngame = \"myth2\"\n",
        )
        .unwrap();

        let idx = PresetIndex::scan(&cfg, None, None);
        assert!(
            idx.lookup(Game::Myth2, "Any", None, Some(0x1234_5678))
                .is_none(),
            "integer checksum in local preset must be ignored"
        );
        assert!(
            idx.lookup(Game::Myth2, "BadGameMod", None, None).is_none(),
            "invalid game in local preset must be ignored"
        );
        assert!(
            idx.lookup(Game::Myth2, "BadSvMod", None, None).is_none(),
            "invalid schema_version in local preset must be ignored"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
