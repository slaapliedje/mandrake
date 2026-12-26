use crate::conf::layered::{
    Layer, LayeredFile, parse_layer_field, parse_layer_in, parse_map_tables,
};
use crate::controls::{Diagnostic, line_of};
use crate::fog_config::FogLayer;
use crate::landscape_override::{EMBEDDED_PRESET_TAG_NAME, PresetOrigin};
use crate::lighting::LightingLayer;
use crate::lighting::projectiles::{GameRules, RuleSet, parse_game_rules_table, parse_tag_table};
use crate::water_config::{WaterPresetLayer, parse_water_section_with_origin};
use mandrake_tag::TagArchive;
use mandrake_tag::header::SBMonoHeader;
use mandrake_tag::tfl::Game;
use mandrake_tag::tfl::gor::GorHeader;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub(crate) const SCHEMA_VERSION: i64 = 1;
pub(crate) const MAX_PRESET_FILE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActivePlugin {
    pub(crate) name: String,
    pub(crate) checksum: Option<u32>,
}

impl ActivePlugin {
    pub(crate) fn new(name: impl Into<String>, checksum: Option<u32>) -> Self {
        Self {
            name: name.into(),
            checksum,
        }
    }

    pub(crate) fn from_name(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            checksum: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresetMeta {
    pub(crate) author: Option<String>,
    pub(crate) notes: Option<String>,
    pub(crate) homepage: Option<String>,
    pub(crate) version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresetDiagnostics {
    pub(crate) common: Vec<Diagnostic>,
    pub(crate) lighting: Vec<Diagnostic>,
    pub(crate) fog: Vec<Diagnostic>,
    pub(crate) water: Vec<Diagnostic>,
    pub(crate) projectile_lighting: Vec<Diagnostic>,
}

impl PresetDiagnostics {
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.common.is_empty()
            && self.lighting.is_empty()
            && self.fog.is_empty()
            && self.water.is_empty()
            && self.projectile_lighting.is_empty()
    }

    pub(crate) fn for_lighting(&self) -> Vec<Diagnostic> {
        let mut out = Vec::with_capacity(self.common.len() + self.lighting.len());
        out.extend(self.common.iter().cloned());
        out.extend(self.lighting.iter().cloned());
        out
    }

    pub(crate) fn for_fog(&self) -> Vec<Diagnostic> {
        let mut out = Vec::with_capacity(self.common.len() + self.fog.len());
        out.extend(self.common.iter().cloned());
        out.extend(self.fog.iter().cloned());
        out
    }

    pub(crate) fn for_projectiles(&self) -> Vec<Diagnostic> {
        let mut out = Vec::with_capacity(self.common.len() + self.projectile_lighting.len());
        out.extend(self.common.iter().cloned());
        out.extend(self.projectile_lighting.iter().cloned());
        out
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.common.extend(other.common);
        self.lighting.extend(other.lighting);
        self.fog.extend(other.fog);
        self.water.extend(other.water);
        self.projectile_lighting.extend(other.projectile_lighting);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedPresetFile {
    pub(crate) schema_version: Option<i64>,
    pub(crate) has_scope: bool,
    pub(crate) plugin_names: Vec<String>,
    pub(crate) checksums: Vec<u32>,
    pub(crate) explicit_game: Option<Game>,
    pub(crate) default_game: Game,
    pub(crate) meta: PresetMeta,
    pub(crate) lighting: LayeredFile<LightingLayer>,
    pub(crate) fog: LayeredFile<FogLayer>,
    pub(crate) water: WaterPresetLayer,
    pub(crate) projectile_lighting: GameRules,
}

impl Default for ParsedPresetFile {
    fn default() -> Self {
        Self {
            schema_version: None,
            has_scope: false,
            plugin_names: Vec::new(),
            checksums: Vec::new(),
            explicit_game: None,
            default_game: Game::Myth2,
            meta: PresetMeta::default(),
            lighting: LayeredFile::default(),
            fog: LayeredFile::default(),
            water: WaterPresetLayer::default(),
            projectile_lighting: GameRules::default(),
        }
    }
}

impl ParsedPresetFile {
    pub(crate) fn has_any_scope_entry(&self) -> bool {
        !self.plugin_names.is_empty() || !self.checksums.is_empty()
    }

    pub(crate) fn matches_game(&self, active_game: Game) -> bool {
        self.explicit_game.is_none_or(|g| g == active_game)
    }

    pub(crate) fn matches_active(&self, active_plugins: &[ActivePlugin]) -> bool {
        if !self.has_scope {
            return true;
        }
        let checksum_match = self.checksums.iter().any(|&c| {
            active_plugins
                .iter()
                .any(|active| active.checksum == Some(c))
        });
        if checksum_match {
            return true;
        }
        self.plugin_names.iter().any(|rule| {
            active_plugins
                .iter()
                .any(|active| plugin_name_matches(rule, &active.name))
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PluginPresets {
    pub(crate) lighting: Vec<LayeredFile<LightingLayer>>,
    pub(crate) fog: Vec<LayeredFile<FogLayer>>,
    pub(crate) water: Vec<WaterPresetLayer>,
    pub(crate) projectile_lighting: Vec<GameRules>,
    pub(crate) diagnostics: PresetDiagnostics,
}

impl PluginPresets {
    pub(crate) fn log_diagnostics(&self) {
        for d in &self.diagnostics.common {
            eprintln!("presets: {d}");
        }
        for d in &self.diagnostics.lighting {
            eprintln!("lighting: {d}");
        }
        for d in &self.diagnostics.fog {
            eprintln!("fog: {d}");
        }
        for d in &self.diagnostics.water {
            tracing::warn!("water: {d}");
        }
        for d in &self.diagnostics.projectile_lighting {
            eprintln!("projectile_lighting: {d}");
        }
    }

    fn push_file(&mut self, parsed: ParsedPresetFile) {
        if parsed.lighting.default.is_set() || !parsed.lighting.maps.is_empty() {
            self.lighting.push(parsed.lighting);
        }
        if parsed.fog.default.is_set() || !parsed.fog.maps.is_empty() {
            self.fog.push(parsed.fog);
        }
        if !parsed.water.is_empty() {
            self.water.push(parsed.water);
        }
        if !parsed.projectile_lighting.is_empty() {
            self.projectile_lighting.push(parsed.projectile_lighting);
        }
    }
}

pub(crate) fn myth2_plugins_dir(archive: &Path) -> Option<PathBuf> {
    archive
        .parent()
        .and_then(Path::parent)
        .map(|g| g.join("plugins"))
}

pub(crate) fn tfl_plugins_dir(args: &crate::args::Args) -> PathBuf {
    args.tfl_data
        .clone()
        .unwrap_or_else(crate::tfl_map::default_tfl_dir)
        .join("plugins")
}

pub(crate) fn resolve_ci_subdir(base: &Path, name: &str) -> PathBuf {
    if let Ok(entries) = std::fs::read_dir(base) {
        let mut matches: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
                    && e.path().is_dir()
            })
            .map(|e| e.path())
            .collect();
        if let Some(exact) = matches
            .iter()
            .find(|p| p.file_name().and_then(|s| s.to_str()) == Some(name))
        {
            return exact.clone();
        }
        matches.sort();
        if let Some(found) = matches.into_iter().next() {
            return found;
        }
    }
    base.join(name)
}

pub(crate) fn plugin_sidecar_dirs(active_game: Game, plugins_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = plugins_dir else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_unique = |candidate: PathBuf| {
        let key = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if seen.insert(key) {
            dirs.push(candidate);
        }
    };

    if dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("plugins"))
        && let Some(parent) = dir.parent()
    {
        let parent_is_tags = parent
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("tags"));
        if !parent_is_tags {
            let tags_dir = resolve_ci_subdir(parent, "tags");
            let tags_plugins = resolve_ci_subdir(&tags_dir, "plugins");
            if active_game == Game::Tfl || tags_plugins.is_dir() {
                push_unique(tags_plugins);
            }
        }
    }

    push_unique(dir.to_path_buf());
    dirs
}

pub(crate) fn sidecar_config_dir(
    conf: Option<&Path>,
    used_path: Option<&Path>,
    headless: bool,
) -> Option<PathBuf> {
    if headless {
        conf.and_then(Path::parent).map(Path::to_path_buf)
    } else {
        used_path
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(crate::user_dirs::config_dir)
    }
}

pub(crate) fn non_numeric_stem(name: &str) -> Option<&str> {
    let trimmed = name.trim();
    let (stem, ext) = trimmed.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    ext.chars().any(|c| c.is_ascii_alphabetic()).then_some(stem)
}

pub(crate) fn plugin_name_matches(rule_name: &str, active_name: &str) -> bool {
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

pub(crate) fn parse_checksum(s: &str) -> Option<u32> {
    let trimmed = s.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    } else if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        u32::from_str_radix(trimmed, 16).ok()
    } else {
        None
    }
}

fn read_plugin_header_bytes(buf: &[u8], file_len: u64) -> Option<(String, Option<u32>)> {
    if buf.len() >= SBMonoHeader::SIZE {
        let mut cursor = Cursor::new(&buf[..SBMonoHeader::SIZE]);
        if let Ok(header) = SBMonoHeader::read(&mut cursor)
            && (header.signature == SBMonoHeader::SIG_DNG2
                || header.signature == SBMonoHeader::SIG_MTH2)
        {
            let checksum = u32::from_be_bytes(header.checksum);
            return Some((
                header.name_as_str().into_owned(),
                (checksum != u32::MAX).then_some(checksum),
            ));
        }
    }

    if buf.len() >= GorHeader::SIZE
        && let Ok(header) = GorHeader::parse(&buf[..GorHeader::SIZE])
        && header.matches_length(file_len)
    {
        return Some((header.name, Some(header.checksum)));
    }

    None
}

pub(crate) fn read_plugin_header_info(path: &Path) -> Option<(String, Option<u32>)> {
    if let Ok(meta) = std::fs::metadata(path)
        && meta.is_file()
    {
        let file_len = meta.len();
        if file_len < GorHeader::SIZE as u64 {
            return None;
        }
        let mut file = std::fs::File::open(path).ok()?;
        let to_read = (file_len as usize).min(SBMonoHeader::SIZE);
        let mut buf = vec![0u8; to_read];
        file.read_exact(&mut buf).ok()?;
        return read_plugin_header_bytes(&buf, file_len);
    }

    let path_str = path.to_string_lossy();
    let vfs = mandrake_common::game_vfs();
    if !vfs.is_file(&path_str) {
        return None;
    }
    let mut reader = vfs.open_reader(&path_str).ok()?;
    let file_len = reader.seek(SeekFrom::End(0)).ok()?;
    if file_len < GorHeader::SIZE as u64 {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let to_read = (file_len as usize).min(SBMonoHeader::SIZE);
    let mut buf = vec![0u8; to_read];
    reader.read_exact(&mut buf).ok()?;
    read_plugin_header_bytes(&buf, file_len)
}

#[derive(Clone, Debug)]
struct ScannedPluginArchive {
    file_name: String,
    header_name: String,
    checksum: Option<u32>,
    path: PathBuf,
}

fn is_non_archive_sidecar_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".toml")
        || lower.ends_with(".txt")
        || lower.ends_with(".json")
        || lower.ends_with(".md")
        || lower.ends_with(".part")
        || lower.ends_with(".etag")
}

fn scan_plugin_archives_in_dir(dir: &Path, out: &mut Vec<ScannedPluginArchive>) {
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_paths: BTreeSet<PathBuf> = BTreeSet::new();

    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_non_archive_sidecar_ext(&name) && seen_paths.insert(p.clone()) {
                candidates.push((name, p));
            }
        }
    }

    let vfs = mandrake_common::game_vfs();
    for entry_str in vfs.list_dir(&dir.to_string_lossy()) {
        if !vfs.is_file(&entry_str) {
            continue;
        }
        let p = PathBuf::from(&entry_str);
        let Some(name_os) = p.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy().into_owned();
        if !is_non_archive_sidecar_ext(&name) && seen_paths.insert(p.clone()) {
            candidates.push((name, p));
        }
    }

    candidates.sort_by_key(|a| a.0.to_ascii_lowercase());
    for (file_name, path) in candidates {
        if let Some((header_name, checksum)) = read_plugin_header_info(&path) {
            out.push(ScannedPluginArchive {
                file_name,
                header_name,
                checksum,
                path,
            });
        }
    }
}

fn scan_plugin_headers(dir: &Path, out: &mut Vec<(String, String, Option<u32>)>) {
    let mut archives = Vec::new();
    scan_plugin_archives_in_dir(dir, &mut archives);
    for a in archives {
        out.push((a.file_name, a.header_name, a.checksum));
    }
}

fn plugin_archive_search_dirs(
    active_game: Game,
    sidecar_dirs: &[PathBuf],
    config_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = sidecar_dirs.to_vec();
    if active_game == Game::Myth2 {
        let mut push_unique = |dir: PathBuf| {
            let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !dirs.iter().any(|existing| {
                std::fs::canonicalize(existing).unwrap_or_else(|_| existing.clone()) == key
            }) {
                dirs.push(dir);
            }
        };
        if let Some(dl) = mandrake_tag::tag_files::downloads_dir() {
            push_unique(dl);
        }
        if let Some(cfg) = config_dir {
            push_unique(resolve_ci_subdir(cfg, "downloads"));
        }
    }
    dirs
}

fn open_archive_for_embedded_preset(path: &Path) -> Option<TagArchive> {
    if path.is_file()
        && let Ok(file) = std::fs::File::open(path)
        && let Ok(archive) = TagArchive::from_reader(Box::new(file))
    {
        return Some(archive);
    }
    TagArchive::open(mandrake_common::game_vfs(), &path.to_string_lossy()).ok()
}

pub(crate) fn normalize_preset_line_endings(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

pub(crate) fn load_embedded_presets_from_archive(
    active_game: Game,
    archive: &TagArchive,
    archive_label: &str,
    effective_active: &[ActivePlugin],
    presets: &mut PluginPresets,
) {
    let text_group = mandrake_common::FourCC(*b"text");
    for entry in archive.list_tags() {
        if entry.tag_type != text_group
            || !entry
                .name
                .trim()
                .eq_ignore_ascii_case(EMBEDDED_PRESET_TAG_NAME)
        {
            continue;
        }
        let source = format!("{archive_label}:text:{}", entry.tag_id);
        if entry.header.tag_data_size < 0 || (entry.size as usize) > MAX_PRESET_FILE_BYTES {
            presets.diagnostics.common.push(Diagnostic {
                source,
                line: None,
                message: format!(
                    "embedded preset text tag exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes); ignored",
                    entry.size
                ),
            });
            continue;
        }
        let raw = match archive.get_tag_data(entry) {
            Ok(bytes) => bytes,
            Err(e) => {
                presets.diagnostics.common.push(Diagnostic {
                    source,
                    line: None,
                    message: format!("cannot read embedded preset text tag: {e}"),
                });
                continue;
            }
        };
        if raw.len() > MAX_PRESET_FILE_BYTES {
            presets.diagnostics.common.push(Diagnostic {
                source,
                line: None,
                message: format!(
                    "embedded preset text tag exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes); ignored",
                    raw.len()
                ),
            });
            continue;
        }
        let sliced = mandrake_tag::mesh_links::text_bytes(&raw);
        let decoded = match std::str::from_utf8(&sliced) {
            Ok(utf8) => Cow::Borrowed(utf8),
            Err(_) => Cow::Owned(mandrake_common::mac_roman::decode(&sliced)),
        };
        let normalized = normalize_preset_line_endings(&decoded);
        let (mut parsed, file_diags) =
            parse_preset_file_with_origin(&normalized, &source, PresetOrigin::EmbeddedTag);
        if !parsed.matches_game(active_game) || !parsed.matches_active(effective_active) {
            continue;
        }
        presets.diagnostics.extend(file_diags);
        if parsed.default_game != active_game {
            parsed.lighting.default = LightingLayer::default();
            parsed.fog.default = FogLayer::default();
            parsed.water.default = crate::water_config::WaterTablePatch::default();
        }
        presets.push_file(parsed);
    }
}

pub(crate) fn resolve_active_plugins(
    names: &[String],
    plugins_dir: Option<&Path>,
) -> Vec<ActivePlugin> {
    resolve_active_plugins_with_hints(names, plugins_dir, &[])
}

pub(crate) fn resolve_active_plugins_with_hints(
    names: &[String],
    plugins_dir: Option<&Path>,
    hints: &[ActivePlugin],
) -> Vec<ActivePlugin> {
    if names.is_empty() {
        return Vec::new();
    }
    let mut scanned = Vec::new();
    for sidecar_dir in plugin_sidecar_dirs(Game::Tfl, plugins_dir) {
        scan_plugin_headers(&sidecar_dir, &mut scanned);
    }
    names
        .iter()
        .map(|name| {
            let checksum = scanned
                .iter()
                .find(|(file_name, header_name, _)| {
                    plugin_name_matches(file_name, name)
                        || (!header_name.is_empty() && plugin_name_matches(header_name, name))
                })
                .and_then(|(_, _, c)| *c)
                .or_else(|| {
                    hints
                        .iter()
                        .find(|h| plugin_name_matches(&h.name, name))
                        .and_then(|h| h.checksum)
                });
            ActivePlugin::new(name.clone(), checksum)
        })
        .collect()
}

pub(crate) fn active_plugin_from_path(path: &Path) -> Option<ActivePlugin> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let fallback_name = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gor"))
    {
        path.file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or(file_name)
    } else {
        file_name
    };
    match read_plugin_header_info(path) {
        Some((header_name, checksum)) => {
            let trimmed = header_name.trim();
            let name = if trimmed.is_empty() {
                fallback_name
            } else {
                trimmed.to_owned()
            };
            Some(ActivePlugin::new(name, checksum))
        }
        None => Some(ActivePlugin::from_name(fallback_name)),
    }
}

pub(crate) fn discover_for_run(
    active_game: Game,
    conf: Option<&Path>,
    headless: bool,
    plugins_dir: Option<&Path>,
    active_plugins: &[ActivePlugin],
) -> PluginPresets {
    let conf_path = crate::conf::to_read(conf, headless);
    let config_dir = sidecar_config_dir(conf, conf_path.as_deref(), headless);
    discover_presets(
        active_game,
        plugins_dir,
        config_dir.as_deref(),
        active_plugins,
    )
}

pub(crate) fn discover_presets(
    active_game: Game,
    plugins_dir: Option<&Path>,
    config_dir: Option<&Path>,
    active_plugins: &[ActivePlugin],
) -> PluginPresets {
    let mut presets = PluginPresets::default();
    let mut loaded_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let sidecar_dirs = plugin_sidecar_dirs(active_game, plugins_dir);

    let mut scanned_archives = Vec::new();
    let archive_dirs = plugin_archive_search_dirs(active_game, &sidecar_dirs, config_dir);
    if !active_plugins.is_empty() {
        for dir in &archive_dirs {
            scan_plugin_archives_in_dir(dir, &mut scanned_archives);
        }
    }
    let scanned_headers: Vec<(String, String, Option<u32>)> = scanned_archives
        .iter()
        .map(|a| (a.file_name.clone(), a.header_name.clone(), a.checksum))
        .collect();
    let effective_active = expand_active_plugins(active_plugins, &scanned_headers);

    if let Some(dir) = config_dir {
        let presets_dir = resolve_ci_subdir(dir, "presets");
        scan_preset_subdir(
            active_game,
            &resolve_ci_subdir(&presets_dir, "synced"),
            &effective_active,
            true,
            &mut loaded_paths,
            &mut presets,
        );
    }

    if !active_plugins.is_empty() {
        let mut loaded_archives: BTreeSet<PathBuf> = BTreeSet::new();
        for active in active_plugins {
            let matched = scanned_archives
                .iter()
                .find(|a| active.checksum.is_some() && a.checksum == active.checksum)
                .or_else(|| {
                    scanned_archives.iter().find(|a| {
                        header_matches_active(&a.file_name, &a.header_name, a.checksum, active)
                    })
                });
            if let Some(found) = matched {
                let key = std::fs::canonicalize(&found.path).unwrap_or_else(|_| found.path.clone());
                if loaded_archives.insert(key)
                    && let Some(archive) = open_archive_for_embedded_preset(&found.path)
                {
                    let label = found.path.display().to_string();
                    load_embedded_presets_from_archive(
                        active_game,
                        &archive,
                        &label,
                        &effective_active,
                        &mut presets,
                    );
                }
            }
        }
    }

    for dir in &sidecar_dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut files: Vec<(String, PathBuf)> = entries
                .filter_map(Result::ok)
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let lower = name.to_ascii_lowercase();
                    (lower.ends_with(".lighting.toml") || lower.ends_with(".preset.toml"))
                        .then_some((lower, e.path()))
                })
                .collect();
            files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

            for active in active_plugins {
                let stems = candidate_stems_for_active(active, &scanned_headers);
                for ext in [".lighting.toml", ".preset.toml"] {
                    for stem in &stems {
                        let cand = format!("{stem}{ext}");
                        for (lower, path) in &files {
                            if *lower == cand && mark_loaded_path(&mut loaded_paths, path) {
                                load_preset_path(
                                    active_game,
                                    path,
                                    &effective_active,
                                    false,
                                    &mut presets,
                                );
                            }
                        }
                    }
                }
            }
        }

        scan_preset_subdir(
            active_game,
            &resolve_ci_subdir(dir, "lighting"),
            &effective_active,
            false,
            &mut loaded_paths,
            &mut presets,
        );
        scan_preset_subdir(
            active_game,
            &resolve_ci_subdir(dir, "presets"),
            &effective_active,
            false,
            &mut loaded_paths,
            &mut presets,
        );
    }

    if let Some(dir) = config_dir {
        scan_preset_subdir(
            active_game,
            &resolve_ci_subdir(dir, "lighting"),
            &effective_active,
            false,
            &mut loaded_paths,
            &mut presets,
        );
        scan_preset_subdir(
            active_game,
            &resolve_ci_subdir(dir, "presets"),
            &effective_active,
            false,
            &mut loaded_paths,
            &mut presets,
        );
    }

    presets
}

fn push_stem_variants(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !out.contains(&lower) {
        out.push(lower);
    }
    if let Some(stem) = non_numeric_stem(trimmed) {
        let stem_lower = stem.to_ascii_lowercase();
        if !out.contains(&stem_lower) {
            out.push(stem_lower);
        }
    }
}

fn header_matches_active(
    file_name: &str,
    header_name: &str,
    checksum: Option<u32>,
    active: &ActivePlugin,
) -> bool {
    (checksum.is_some() && checksum == active.checksum)
        || plugin_name_matches(file_name, &active.name)
        || (!header_name.is_empty() && plugin_name_matches(header_name, &active.name))
}

fn candidate_stems_for_active(
    active: &ActivePlugin,
    scanned_headers: &[(String, String, Option<u32>)],
) -> Vec<String> {
    let mut stems = Vec::new();
    push_stem_variants(&mut stems, &active.name);
    for (file_name, header_name, checksum) in scanned_headers {
        if header_matches_active(file_name, header_name, *checksum, active) {
            push_stem_variants(&mut stems, file_name);
            push_stem_variants(&mut stems, header_name);
        }
    }
    stems
}

fn expand_active_plugins(
    active_plugins: &[ActivePlugin],
    scanned_headers: &[(String, String, Option<u32>)],
) -> Vec<ActivePlugin> {
    if active_plugins.is_empty() {
        return Vec::new();
    }
    let mut out = active_plugins.to_vec();
    for active in active_plugins {
        for (file_name, header_name, checksum) in scanned_headers {
            if header_matches_active(file_name, header_name, *checksum, active) {
                let resolved_ck = active.checksum.or(*checksum);
                for alias in [
                    file_name.as_str(),
                    header_name.as_str(),
                    active.name.as_str(),
                ] {
                    let trimmed = alias.trim();
                    if !trimmed.is_empty() {
                        let candidate = ActivePlugin::new(trimmed.to_owned(), resolved_ck);
                        if !out.contains(&candidate) {
                            out.push(candidate);
                        }
                    }
                }
            }
        }
    }
    out
}

fn mark_loaded_path(loaded_paths: &mut BTreeSet<PathBuf>, path: &Path) -> bool {
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    loaded_paths.insert(key)
}

fn scan_preset_subdir(
    active_game: Game,
    dir: &Path,
    active_plugins: &[ActivePlugin],
    require_scope: bool,
    loaded_paths: &mut BTreeSet<PathBuf>,
    presets: &mut PluginPresets,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".toml").then_some((lower, e.path()))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, path) in files {
        if mark_loaded_path(loaded_paths, &path) {
            load_preset_path(active_game, &path, active_plugins, require_scope, presets);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
type PresetSnapshot = BTreeMap<PathBuf, (std::time::SystemTime, u64)>;

#[cfg(not(target_arch = "wasm32"))]
fn collect_watched_dir(dir: &Path, root_sidecar_only: bool, out: &mut PresetSnapshot) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        let matches = if root_sidecar_only {
            lower.ends_with(".preset.toml") || lower.ends_with(".lighting.toml")
        } else {
            lower.ends_with(".toml")
        };
        if !matches {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let key = std::fs::canonicalize(&path).unwrap_or(path);
        out.insert(key, (modified, meta.len()));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn snapshot_preset_files(
    active_game: Game,
    plugins_dir: Option<&Path>,
    config_dir: Option<&Path>,
) -> PresetSnapshot {
    let mut out = PresetSnapshot::new();
    if let Some(dir) = config_dir {
        let presets_dir = resolve_ci_subdir(dir, "presets");
        collect_watched_dir(&resolve_ci_subdir(&presets_dir, "synced"), false, &mut out);
        collect_watched_dir(&resolve_ci_subdir(dir, "lighting"), false, &mut out);
        collect_watched_dir(&presets_dir, false, &mut out);
    }
    for dir in plugin_sidecar_dirs(active_game, plugins_dir) {
        collect_watched_dir(&dir, true, &mut out);
        collect_watched_dir(&resolve_ci_subdir(&dir, "lighting"), false, &mut out);
        collect_watched_dir(&resolve_ci_subdir(&dir, "presets"), false, &mut out);
    }
    out
}

#[derive(Debug)]
pub(crate) struct PresetWatch {
    #[cfg(not(target_arch = "wasm32"))]
    active_game: Game,
    #[cfg(not(target_arch = "wasm32"))]
    plugins_dir: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    config_dir: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    seen: PresetSnapshot,
    #[cfg(not(target_arch = "wasm32"))]
    pending: Option<PresetSnapshot>,
    #[cfg(not(target_arch = "wasm32"))]
    next: std::time::Instant,
}

impl PresetWatch {
    pub(crate) fn new(
        active_game: Game,
        plugins_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (active_game, plugins_dir, config_dir);
            Self {}
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let seen = snapshot_preset_files(active_game, plugins_dir, config_dir);
            Self {
                active_game,
                plugins_dir: plugins_dir.map(Path::to_path_buf),
                config_dir: config_dir.map(Path::to_path_buf),
                seen,
                pending: None,
                next: std::time::Instant::now() + crate::config_watch::INTERVAL,
            }
        }
    }

    pub(crate) fn poll(&mut self) -> Option<PathBuf> {
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.poll_at(std::time::Instant::now())
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_at(&mut self, now: std::time::Instant) -> Option<PathBuf> {
        if now < self.next {
            return None;
        }
        self.next = now + crate::config_watch::INTERVAL;
        let current = snapshot_preset_files(
            self.active_game,
            self.plugins_dir.as_deref(),
            self.config_dir.as_deref(),
        );
        if current == self.seen {
            self.pending = None;
            return None;
        }
        if self.pending.as_ref() != Some(&current) {
            self.pending = Some(current);
            return None;
        }
        let changed = current
            .iter()
            .find(|(path, stamp)| self.seen.get(*path) != Some(*stamp))
            .map(|(path, _)| path.clone())
            .or_else(|| {
                self.seen
                    .keys()
                    .find(|path| !current.contains_key(*path))
                    .cloned()
            });
        self.pending = None;
        self.seen = current;
        changed
    }
}

fn load_preset_path(
    active_game: Game,
    path: &Path,
    active_plugins: &[ActivePlugin],
    require_scope: bool,
    presets: &mut PluginPresets,
) {
    let source = path.display().to_string();
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() > MAX_PRESET_FILE_BYTES as u64
    {
        presets.diagnostics.common.push(Diagnostic {
            source,
            line: None,
            message: format!(
                "preset file exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes); ignored",
                meta.len()
            ),
        });
        return;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            presets.diagnostics.common.push(Diagnostic {
                source,
                line: None,
                message: format!("cannot read preset sidecar: {e}"),
            });
            return;
        }
    };
    if text.len() > MAX_PRESET_FILE_BYTES {
        presets.diagnostics.common.push(Diagnostic {
            source,
            line: None,
            message: format!(
                "preset file exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes); ignored",
                text.len()
            ),
        });
        return;
    }
    let (mut parsed, file_diags) =
        parse_preset_file_with_origin(&text, &source, PresetOrigin::Filesystem(path.parent()));
    if require_scope && !parsed.has_any_scope_entry() {
        presets.diagnostics.common.push(Diagnostic {
            source,
            line: None,
            message: "synced preset must declare at least one `plugin`, `plugins`, or `checksums` entry; ignored".to_owned(),
        });
        return;
    }
    if !parsed.matches_game(active_game) || !parsed.matches_active(active_plugins) {
        return;
    }
    presets.diagnostics.extend(file_diags);
    if parsed.default_game != active_game {
        parsed.lighting.default = LightingLayer::default();
        parsed.fog.default = FogLayer::default();
        parsed.water.default = crate::water_config::WaterTablePatch::default();
    }
    presets.push_file(parsed);
}

pub(crate) fn parse_preset_file(text: &str, source: &str) -> (ParsedPresetFile, PresetDiagnostics) {
    parse_preset_file_with_origin(text, source, PresetOrigin::Filesystem(None))
}

pub(crate) fn parse_preset_file_with_origin(
    text: &str,
    source: &str,
    origin: PresetOrigin<'_>,
) -> (ParsedPresetFile, PresetDiagnostics) {
    let mut diags = PresetDiagnostics::default();
    let mut out = ParsedPresetFile::default();
    let diag = |line: Option<usize>, message: String| Diagnostic {
        source: source.to_owned(),
        line,
        message,
    };

    if text.len() > MAX_PRESET_FILE_BYTES {
        diags.common.push(diag(
            None,
            format!(
                "preset file exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes); ignored",
                text.len()
            ),
        ));
        return (out, diags);
    }

    let doc = match toml_edit::Document::parse(text.to_owned()) {
        Ok(doc) => doc,
        Err(e) => {
            diags.common.push(diag(
                e.span().map(|r| line_of(text, r.start)),
                format!("TOML syntax error: {}", e.message().trim()),
            ));
            return (out, diags);
        }
    };
    let line = |table: &dyn toml_edit::TableLike, key: &str| table_key_line(table, key, text);

    let root = doc.as_table();

    if let Some(sv_item) = root.get("schema_version") {
        let at = line(root, "schema_version");
        match sv_item.as_integer() {
            Some(v) if v >= 1 => {
                out.schema_version = Some(v);
                if v > SCHEMA_VERSION {
                    diags.common.push(diag(
                        at,
                        format!(
                            "preset `schema_version` {v} is newer than supported version {SCHEMA_VERSION}; unknown fields will be skipped"
                        ),
                    ));
                }
            }
            _ => diags.common.push(diag(
                at,
                "`schema_version` must be a positive integer".to_owned(),
            )),
        }
    }

    let mut default_game = Game::Myth2;
    let mut explicit_game = None;
    if let Some(game_item) = root.get("game") {
        let at = line(root, "game");
        match game_item.as_str().map(str::trim) {
            Some(s)
                if s.eq_ignore_ascii_case("myth2") || s.eq_ignore_ascii_case("soulblighter") =>
            {
                default_game = Game::Myth2;
                explicit_game = Some(Game::Myth2);
            }
            Some(s) if s.eq_ignore_ascii_case("tfl") => {
                default_game = Game::Tfl;
                explicit_game = Some(Game::Tfl);
            }
            _ => diags
                .common
                .push(diag(at, "`game` must be \"myth2\" or \"tfl\"".to_owned())),
        }
    }
    out.explicit_game = explicit_game;
    out.default_game = default_game;

    if let Some(item) = root.get("plugin") {
        let at = line(root, "plugin");
        match item.as_str().map(str::trim) {
            Some(s) if !s.is_empty() => {
                out.has_scope = true;
                out.plugin_names.push(s.to_owned());
            }
            _ => diags
                .common
                .push(diag(at, "`plugin` must be a non-empty string".to_owned())),
        }
    }
    if let Some(item) = root.get("plugins") {
        let at = line(root, "plugins");
        if let Some(arr) = item.as_array() {
            out.has_scope = true;
            for v in arr.iter() {
                match v.as_str().map(str::trim) {
                    Some(s) if !s.is_empty() => out.plugin_names.push(s.to_owned()),
                    _ => diags.common.push(diag(
                        at,
                        "`plugins` entries must be non-empty strings".to_owned(),
                    )),
                }
            }
        } else {
            diags
                .common
                .push(diag(at, "`plugins` must be an array of strings".to_owned()));
        }
    }
    if let Some(item) = root.get("checksums") {
        let at = line(root, "checksums");
        if let Some(arr) = item.as_array() {
            out.has_scope = true;
            for v in arr.iter() {
                match v.as_str().and_then(parse_checksum) {
                    Some(ck) => out.checksums.push(ck),
                    None => diags.common.push(diag(
                        at,
                        "`checksums` entries must be 32-bit hex strings (as \"0x1a2b3c4d\")"
                            .to_owned(),
                    )),
                }
            }
        } else {
            diags.common.push(diag(
                at,
                "`checksums` must be an array of 32-bit hex strings (as \"0x1a2b3c4d\")".to_owned(),
            ));
        }
    }

    let mut report_common = |at: Option<usize>, message: String| {
        diags.common.push(diag(at, message));
    };
    let mut report_lighting = |at: Option<usize>, message: String| {
        diags.lighting.push(diag(at, message));
    };
    let mut report_fog = |at: Option<usize>, message: String| {
        diags.fog.push(diag(at, message));
    };
    let mut report_water = |at: Option<usize>, message: String| {
        diags.water.push(diag(at, message));
    };
    let mut report_proj = |at: Option<usize>, message: String| {
        diags.projectile_lighting.push(diag(at, message));
    };

    let mut shorthand_lighting_maps: BTreeMap<String, LightingLayer> = BTreeMap::new();
    let mut full_lighting = LayeredFile::<LightingLayer>::default();
    let mut shorthand_proj = GameRules::default();
    let mut full_proj = GameRules::default();

    for (key, item) in root.iter() {
        if matches!(
            key,
            "schema_version" | "game" | "plugin" | "plugins" | "checksums"
        ) {
            continue;
        }
        let at = line(root, key);
        match (key, item.as_table_like()) {
            ("meta", Some(tbl)) => {
                parse_meta_table(tbl, &mut out.meta, &line, &mut report_common);
            }
            ("meta", None) => {
                report_common(at, "`meta` must be a table".to_owned());
            }
            ("lighting", Some(tbl)) => {
                let parsed = parse_layered_section::<LightingLayer>(
                    tbl,
                    "lighting",
                    default_game,
                    origin,
                    &line,
                    &mut report_lighting,
                );
                full_lighting.default.apply(&parsed.default);
                for (k, v) in parsed.maps {
                    full_lighting.maps.entry(k).or_default().apply(&v);
                }
            }
            ("lighting", None) => {
                report_lighting(at, "`lighting` must be a table".to_owned());
            }
            ("fog", Some(tbl)) => {
                let parsed = parse_layered_section::<FogLayer>(
                    tbl,
                    "fog",
                    default_game,
                    origin,
                    &line,
                    &mut report_fog,
                );
                out.fog.default.apply(&parsed.default);
                for (k, v) in parsed.maps {
                    out.fog.maps.entry(k).or_default().apply(&v);
                }
            }
            ("fog", None) => {
                report_fog(at, "`fog` must be a table".to_owned());
            }
            ("water", Some(tbl)) => {
                let parsed = parse_water_section_with_origin(
                    tbl,
                    "water",
                    default_game,
                    origin,
                    &line,
                    &mut report_water,
                );
                out.water.default.extend(&parsed.default);
                for (k, v) in parsed.maps {
                    out.water.maps.entry(k).or_default().extend(&v);
                }
            }
            ("water", None) => {
                report_water(at, "`water` must be a table".to_owned());
            }
            ("projectile_lighting", Some(tbl)) => {
                parse_game_rules_table(
                    tbl,
                    "projectile_lighting",
                    default_game,
                    &mut full_proj,
                    &line,
                    &mut report_proj,
                );
            }
            ("projectile_lighting", None) => {
                report_proj(at, "`projectile_lighting` must be a table".to_owned());
            }
            ("map", Some(tbl)) => {
                parse_map_tables::<LightingLayer>(
                    tbl,
                    "map",
                    default_game,
                    origin,
                    &mut shorthand_lighting_maps,
                    &line,
                    &mut report_lighting,
                );
            }
            ("proj", Some(tbl)) => {
                parse_tag_table(
                    tbl,
                    "[proj]",
                    &mut shorthand_proj.for_game_mut(default_game).proj,
                    &line,
                    &mut report_proj,
                );
            }
            ("ligh", Some(tbl)) => {
                parse_tag_table(
                    tbl,
                    "[ligh]",
                    &mut shorthand_proj.for_game_mut(default_game).ligh,
                    &line,
                    &mut report_proj,
                );
            }
            ("tfl", Some(tbl)) => {
                parse_shorthand_tfl_subtable(
                    tbl,
                    origin,
                    &mut shorthand_proj.tfl,
                    &mut shorthand_lighting_maps,
                    &line,
                    &mut report_common,
                    &mut report_lighting,
                    &mut report_proj,
                );
            }
            ("map", None) => {
                report_lighting(at, "`map` must be a table".to_owned());
            }
            ("proj" | "ligh", None) => {
                report_proj(at, format!("`{key}` must be a table"));
            }
            ("tfl", None) => {
                report_common(at, "`tfl` must be a table".to_owned());
            }
            _ => report_common(
                at,
                format!(
                    "unknown key `{key}` (expected schema_version, plugin, plugins, checksums, \
                     game, [meta], [lighting], [fog], [water], [projectile_lighting], \
                     [map.<tag>], [tfl.map.<tag>], [proj.<tag>], [ligh.<tag>], \
                     [tfl.proj.<tag>] or [tfl.ligh.<tag>])"
                ),
            ),
        }
    }

    out.lighting.default = full_lighting.default;
    out.lighting.maps = shorthand_lighting_maps;
    for (key, layer) in full_lighting.maps {
        if out.lighting.maps.contains_key(&key) {
            diags.lighting.push(diag(
                None,
                format!(
                    "duplicate lighting map table `{key}` defined in both shorthand and [lighting.*]; applying [lighting.*] over shorthand"
                ),
            ));
        }
        out.lighting.maps.entry(key).or_default().apply(&layer);
    }

    out.projectile_lighting = shorthand_proj;
    merge_proj_rules_with_warnings(
        &mut out.projectile_lighting.myth2,
        &full_proj.myth2,
        "",
        &mut |msg| diags.projectile_lighting.push(diag(None, msg)),
    );
    merge_proj_rules_with_warnings(
        &mut out.projectile_lighting.tfl,
        &full_proj.tfl,
        "tfl.",
        &mut |msg| diags.projectile_lighting.push(diag(None, msg)),
    );

    (out, diags)
}

fn merge_proj_rules_with_warnings(
    target: &mut RuleSet,
    full: &RuleSet,
    game_prefix: &str,
    report: &mut dyn FnMut(String),
) {
    for (&tag, patch) in &full.proj {
        if target.proj.contains_key(&tag) {
            report(format!(
                "duplicate projectile lighting table `{game_prefix}proj.{tag}` defined in both shorthand and [projectile_lighting.*]; applying [projectile_lighting.*] over shorthand"
            ));
        }
        target.proj.entry(tag).or_default().apply(patch);
    }
    for (&tag, patch) in &full.ligh {
        if target.ligh.contains_key(&tag) {
            report(format!(
                "duplicate projectile lighting table `{game_prefix}ligh.{tag}` defined in both shorthand and [projectile_lighting.*]; applying [projectile_lighting.*] over shorthand"
            ));
        }
        target.ligh.entry(tag).or_default().apply(patch);
    }
}

fn parse_meta_table(
    table: &dyn toml_edit::TableLike,
    meta: &mut PresetMeta,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) {
    for (key, item) in table.iter() {
        let at = line(table, key);
        match key {
            "author" | "notes" | "homepage" | "version" => match item.as_str() {
                Some(s) => {
                    let slot = match key {
                        "author" => &mut meta.author,
                        "notes" => &mut meta.notes,
                        "homepage" => &mut meta.homepage,
                        _ => &mut meta.version,
                    };
                    *slot = Some(s.to_owned());
                }
                None => report(at, format!("[meta]: `{key}` must be a string")),
            },
            _ => report(
                at,
                format!(
                    "[meta]: unknown key `{key}` (expected author, notes, homepage, or version)"
                ),
            ),
        }
    }
}

fn parse_layered_section<L: Layer>(
    table: &dyn toml_edit::TableLike,
    section: &str,
    default_game: Game,
    origin: PresetOrigin<'_>,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) -> LayeredFile<L> {
    let mut file = LayeredFile::<L>::default();
    let mut direct_default = L::default();
    let mut explicit_default: Option<L> = None;
    let section_title = format!("[{section}]");

    for (key, item) in table.iter() {
        let at = line(table, key);
        match key {
            "default" => match item.as_table_like() {
                Some(tbl) => {
                    explicit_default = Some(parse_layer_in(
                        tbl,
                        &format!("[{section}.default]"),
                        false,
                        origin,
                        line,
                        report,
                    ));
                }
                None => report(at, format!("`{section}.default` must be a table")),
            },
            "map" => match item.as_table_like() {
                Some(maps) => {
                    parse_map_tables::<L>(
                        maps,
                        &format!("{section}.map"),
                        default_game,
                        origin,
                        &mut file.maps,
                        line,
                        report,
                    );
                }
                None => report(at, format!("`{section}.map` must be a table")),
            },
            "tfl" => match item.as_table_like() {
                Some(tfl) => {
                    for (tkey, titem) in tfl.iter() {
                        let tat = line(tfl, tkey);
                        match (tkey, titem.as_table_like()) {
                            ("map", Some(maps)) => {
                                parse_map_tables::<L>(
                                    maps,
                                    &format!("{section}.tfl.map"),
                                    Game::Tfl,
                                    origin,
                                    &mut file.maps,
                                    line,
                                    report,
                                );
                            }
                            ("map", None) => {
                                report(tat, format!("`{section}.tfl.map` must be a table"));
                            }
                            _ => report(
                                tat,
                                format!(
                                    "unknown key `{section}.tfl.{tkey}` (expected [{section}.tfl.map.<mesh tag>])"
                                ),
                            ),
                        }
                    }
                }
                None => report(at, format!("`{section}.tfl` must be a table")),
            },
            _ => {
                parse_layer_field(
                    &mut direct_default,
                    key,
                    item,
                    &section_title,
                    false,
                    origin,
                    at,
                    report,
                );
            }
        }
    }

    file.default.apply(&direct_default);
    if let Some(explicit) = explicit_default {
        file.default.apply(&explicit);
    }
    file
}

#[allow(clippy::too_many_arguments)]
fn parse_shorthand_tfl_subtable(
    table: &dyn toml_edit::TableLike,
    origin: PresetOrigin<'_>,
    out_rules: &mut RuleSet,
    out_maps: &mut BTreeMap<String, LightingLayer>,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report_common: &mut dyn FnMut(Option<usize>, String),
    report_lighting: &mut dyn FnMut(Option<usize>, String),
    report_proj: &mut dyn FnMut(Option<usize>, String),
) {
    for (key, item) in table.iter() {
        let at = line(table, key);
        match (key, item.as_table_like()) {
            ("map", Some(tbl)) => {
                parse_map_tables::<LightingLayer>(
                    tbl,
                    "tfl.map",
                    Game::Tfl,
                    origin,
                    out_maps,
                    line,
                    report_lighting,
                );
            }
            ("proj", Some(tbl)) => {
                parse_tag_table(tbl, "[tfl.proj]", &mut out_rules.proj, line, report_proj);
            }
            ("ligh", Some(tbl)) => {
                parse_tag_table(tbl, "[tfl.ligh]", &mut out_rules.ligh, line, report_proj);
            }
            ("map", None) => {
                report_lighting(at, "`tfl.map` must be a table".to_owned());
            }
            ("proj" | "ligh", None) => {
                report_proj(at, format!("`tfl.{key}` must be a table"));
            }
            _ => report_common(
                at,
                format!(
                    "unknown key `tfl.{key}` (expected [tfl.map.<tag>], [tfl.proj.<tag>] or \
                     [tfl.ligh.<tag>])"
                ),
            ),
        }
    }
}

fn item_span_start(item: &toml_edit::Item) -> Option<usize> {
    if let Some(span) = item.span() {
        return Some(span.start);
    }
    if let Some(tbl) = item.as_table_like() {
        let mut best: Option<usize> = None;
        for (k, v) in tbl.iter() {
            let candidate = tbl
                .get_key_value(k)
                .and_then(|(key, _)| key.span())
                .map(|r| r.start)
                .or_else(|| item_span_start(v));
            if let Some(pos) = candidate {
                best = Some(best.map_or(pos, |cur| cur.min(pos)));
            }
        }
        return best;
    }
    None
}

fn table_key_line(table: &dyn toml_edit::TableLike, key: &str, text: &str) -> Option<usize> {
    let (k, v) = table.get_key_value(key)?;
    k.span()
        .map(|r| r.start)
        .or_else(|| item_span_start(v))
        .map(|pos| line_of(text, pos))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckSeverity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetCheckDiagnostic {
    pub(crate) severity: CheckSeverity,
    pub(crate) diagnostic: Diagnostic,
}

impl std::fmt::Display for PresetCheckDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let level = match self.severity {
            CheckSeverity::Error => "error",
            CheckSeverity::Warning => "warning",
        };
        match self.diagnostic.line {
            Some(line) => write!(
                f,
                "{}:{}: {}: {}",
                self.diagnostic.source, line, level, self.diagnostic.message
            ),
            None => write!(
                f,
                "{}: {}: {}",
                self.diagnostic.source, level, self.diagnostic.message
            ),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresetCheckResult {
    pub(crate) diagnostics: Vec<PresetCheckDiagnostic>,
}

#[cfg(test)]
impl PresetCheckResult {
    pub(crate) fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == CheckSeverity::Error)
            .count()
    }

    pub(crate) fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == CheckSeverity::Warning)
            .count()
    }

    pub(crate) fn is_ok(&self, strict: bool) -> bool {
        self.error_count() == 0 && (!strict || self.warning_count() == 0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresetCheckReport {
    pub(crate) files_checked: usize,
    pub(crate) diagnostics: Vec<PresetCheckDiagnostic>,
}

impl PresetCheckReport {
    pub(crate) fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == CheckSeverity::Error)
            .count()
    }

    pub(crate) fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == CheckSeverity::Warning)
            .count()
    }

    pub(crate) fn is_ok(&self, strict: bool) -> bool {
        self.error_count() == 0 && (!strict || self.warning_count() == 0)
    }
}

fn is_warning_diagnostic(message: &str) -> bool {
    message.contains("unknown key `")
        || message.contains("is newer than supported version")
        || message.contains("landscape_file is not supported in embedded plugin presets")
        || message.starts_with("duplicate lighting map table ")
        || message.starts_with("duplicate projectile lighting table ")
}

pub(crate) fn validate_preset_text(text: &str, source: &str, strict: bool) -> PresetCheckResult {
    let mut diagnostics = Vec::new();
    let push = |out: &mut Vec<PresetCheckDiagnostic>,
                severity: CheckSeverity,
                line: Option<usize>,
                message: String| {
        out.push(PresetCheckDiagnostic {
            severity,
            diagnostic: Diagnostic {
                source: source.to_owned(),
                line,
                message,
            },
        });
    };

    if text.len() > MAX_PRESET_FILE_BYTES {
        push(
            &mut diagnostics,
            CheckSeverity::Error,
            None,
            format!(
                "preset file exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes)",
                text.len()
            ),
        );
        return PresetCheckResult { diagnostics };
    }

    let (parsed, file_diags) = parse_preset_file(text, source);
    let mut all_raw = Vec::new();
    all_raw.extend(file_diags.common);
    all_raw.extend(file_diags.lighting);
    all_raw.extend(file_diags.fog);
    all_raw.extend(file_diags.water);
    all_raw.extend(file_diags.projectile_lighting);

    for diagnostic in all_raw {
        if strict
            && diagnostic
                .message
                .contains("is newer than supported version")
        {
            continue;
        }
        let severity = if is_warning_diagnostic(&diagnostic.message) {
            CheckSeverity::Warning
        } else {
            CheckSeverity::Error
        };
        diagnostics.push(PresetCheckDiagnostic {
            severity,
            diagnostic,
        });
    }

    if strict && let Ok(doc) = toml_edit::Document::parse(text.to_owned()) {
        let root = doc.as_table();

        match parsed.schema_version {
            Some(SCHEMA_VERSION) => {}
            Some(other) => {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    table_key_line(root, "schema_version", text),
                    format!(
                        "strict mode requires `schema_version = {SCHEMA_VERSION}` (got {other})"
                    ),
                );
            }
            None if !root.contains_key("schema_version") => {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    None,
                    format!("missing required `schema_version = {SCHEMA_VERSION}`"),
                );
            }
            None => {}
        }

        match root.get("meta") {
            None => {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    None,
                    "missing required `[meta]` table with non-empty `author`".to_owned(),
                );
            }
            Some(meta_item) => {
                if let Some(meta_tbl) = meta_item.as_table_like() {
                    match meta_tbl.get("author") {
                        None => {
                            push(
                                &mut diagnostics,
                                CheckSeverity::Error,
                                table_key_line(root, "meta", text),
                                "[meta]: missing required non-empty `author`".to_owned(),
                            );
                        }
                        Some(author_item) => {
                            if let Some(author) = author_item.as_str()
                                && author.trim().is_empty()
                            {
                                push(
                                    &mut diagnostics,
                                    CheckSeverity::Error,
                                    table_key_line(meta_tbl, "author", text),
                                    "[meta]: `author` must be a non-empty string".to_owned(),
                                );
                            }
                        }
                    }
                }
            }
        }

        if let Some(game_item) = root.get("game")
            && let Some(raw_game) = game_item.as_str()
        {
            let trimmed = raw_game.trim();
            let accepted_non_strict = trimmed.eq_ignore_ascii_case("myth2")
                || trimmed.eq_ignore_ascii_case("soulblighter")
                || trimmed.eq_ignore_ascii_case("tfl");
            if accepted_non_strict && raw_game != "myth2" && raw_game != "tfl" {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    table_key_line(root, "game", text),
                    "strict mode requires `game` to be lowercase \"myth2\" or \"tfl\"".to_owned(),
                );
            }
        }

        if let Some(item) = root.get("plugins")
            && let Some(arr) = item.as_array()
            && arr.is_empty()
        {
            push(
                &mut diagnostics,
                CheckSeverity::Error,
                table_key_line(root, "plugins", text),
                "strict mode requires `plugins` to be a non-empty array when present".to_owned(),
            );
        }

        if let Some(item) = root.get("checksums")
            && let Some(arr) = item.as_array()
        {
            let at = table_key_line(root, "checksums", text);
            if arr.is_empty() {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    at,
                    "strict mode requires `checksums` to be a non-empty array when present"
                        .to_owned(),
                );
            } else {
                for v in arr.iter() {
                    if let Some(s) = v.as_str()
                        && parse_checksum(s).is_some()
                    {
                        let strict_ok = s.strip_prefix("0x").is_some_and(|hex| {
                            hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        });
                        if !strict_ok {
                            push(
                                &mut diagnostics,
                                CheckSeverity::Error,
                                at,
                                format!(
                                    "strict mode requires `checksums` entries to be \"0x\" + 8 hex digits (got \"{s}\")"
                                ),
                            );
                        }
                    }
                }
            }
        }

        if !parsed.has_any_scope_entry() {
            let scope_line = table_key_line(root, "plugin", text)
                .or_else(|| table_key_line(root, "plugins", text))
                .or_else(|| table_key_line(root, "checksums", text));
            push(
                &mut diagnostics,
                CheckSeverity::Error,
                scope_line,
                "strict mode requires at least one valid `plugin`, `plugins`, or `checksums` target"
                    .to_owned(),
            );
        }

        for shorthand in ["map", "proj", "ligh", "tfl"] {
            if root.contains_key(shorthand) {
                push(
                    &mut diagnostics,
                    CheckSeverity::Error,
                    table_key_line(root, shorthand, text),
                    format!(
                        "legacy shorthand table `[{shorthand}]` is not allowed in strict mode; \
                         use `[lighting.*]` or `[projectile_lighting.*]` instead"
                    ),
                );
            }
        }
    }

    diagnostics.sort_by_key(|d| d.diagnostic.line.unwrap_or(0));
    PresetCheckResult { diagnostics }
}

pub(crate) fn validate_preset_file(path: &Path, strict: bool) -> PresetCheckResult {
    let source = path.display().to_string();
    let error = |message: String| PresetCheckResult {
        diagnostics: vec![PresetCheckDiagnostic {
            severity: CheckSeverity::Error,
            diagnostic: Diagnostic {
                source: source.clone(),
                line: None,
                message,
            },
        }],
    };

    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return error(format!("cannot read preset file: {e}")),
    };
    if !meta.is_file() {
        return error("preset path is not a regular file".to_owned());
    }
    if meta.len() > MAX_PRESET_FILE_BYTES as u64 {
        return error(format!(
            "preset file exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes)",
            meta.len()
        ));
    }

    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return error(format!("cannot read preset file: {e}")),
    };
    validate_preset_text(&text, &source, strict)
}

pub(crate) fn check_preset_paths(paths: &[PathBuf], strict: bool) -> PresetCheckReport {
    let mut report = PresetCheckReport {
        files_checked: paths.len(),
        diagnostics: Vec::new(),
    };
    for path in paths {
        let result = validate_preset_file(path, strict);
        report.diagnostics.extend(result.diagnostics);
    }
    report
}

pub(crate) fn write_check_preset_report(
    report: &PresetCheckReport,
    strict: bool,
    out: &mut dyn std::io::Write,
    err: &mut dyn std::io::Write,
) -> i32 {
    for diag in &report.diagnostics {
        let _ = writeln!(err, "{diag}");
    }
    if report.is_ok(strict) {
        let warnings = report.warning_count();
        if warnings == 0 {
            let _ = writeln!(out, "OK: checked {} preset file(s)", report.files_checked);
        } else {
            let _ = writeln!(
                out,
                "OK: checked {} preset file(s) ({warnings} warning(s))",
                report.files_checked
            );
        }
        0
    } else {
        let _ = writeln!(
            err,
            "FAILED: checked {} preset file(s): {} error(s), {} warning(s)",
            report.files_checked,
            report.error_count(),
            report.warning_count()
        );
        1
    }
}

pub(crate) fn run_check_preset_cli(paths: &[PathBuf], strict: bool) -> i32 {
    let report = check_preset_paths(paths, strict);
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    write_check_preset_report(&report, strict, &mut stdout, &mut stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    use mandrake_common::FourCC;

    fn unique_tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "m2-presets-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn schema_version_future_and_unknown_keys_warn_gracefully_without_rejecting() {
        let toml = r#"
schema_version = 99
future_flag = true

[meta]
author = "Future Author"
future_meta_key = "ignored"

[lighting.map.ab12]
darkness = 0.72
"#;
        let (parsed, diags) = parse_preset_file(toml, "future.preset.toml");
        assert_eq!(parsed.schema_version, Some(99));
        assert_eq!(parsed.meta.author.as_deref(), Some("Future Author"));
        assert_eq!(
            parsed.lighting.maps.get("ab12").and_then(|l| l.darkness),
            Some(0.72)
        );
        assert!(
            diags
                .common
                .iter()
                .any(|d| d.message.contains("schema_version") && d.message.contains("99")),
            "{diags:?}"
        );
        assert!(
            diags
                .common
                .iter()
                .any(|d| d.message.contains("future_flag")),
            "{diags:?}"
        );
        assert!(
            diags
                .common
                .iter()
                .any(|d| d.message.contains("future_meta_key")),
            "{diags:?}"
        );
        assert!(diags.lighting.is_empty());
    }

    #[test]
    fn shorthand_and_full_path_overlap_warns_and_full_path_wins_deterministically() {
        let toml = r#"
[map.sg10]
darkness = 0.50
ambient_color = [0.20, 0.30, 0.40]

[lighting.map.sg10]
darkness = 0.85

[tfl.map.03di]
darkness = 0.40

[lighting.tfl.map.03di]
darkness = 0.75

[proj.sgfb]
color = [1.0, 0.2, 0.1]
radius = 9.0
intensity = 1.2

[projectile_lighting.proj.sgfb]
radius = 14.0

[tfl.ligh.weba]
intensity = 1.1

[projectile_lighting.tfl.ligh.weba]
intensity = 2.2
"#;
        let (parsed, diags) = parse_preset_file(toml, "overlap.preset.toml");
        assert_eq!(diags.lighting.len(), 2, "{:?}", diags.lighting);
        assert_eq!(
            diags.projectile_lighting.len(),
            2,
            "{:?}",
            diags.projectile_lighting
        );

        let sg10 = parsed.lighting.maps.get("sg10").unwrap();
        assert_eq!(sg10.darkness, Some(0.85));
        assert_eq!(sg10.ambient_color, Some([0.20, 0.30, 0.40]));
        assert_eq!(
            parsed
                .lighting
                .maps
                .get("tfl.03di")
                .and_then(|l| l.darkness),
            Some(0.75)
        );

        let sgfb = parsed
            .projectile_lighting
            .myth2
            .proj
            .get(&FourCC(*b"sgfb"))
            .unwrap();
        assert_eq!(sgfb.radius, Some(14.0));
        assert_eq!(sgfb.color, Some([1.0, 0.2, 0.1]));
        assert_eq!(
            parsed
                .projectile_lighting
                .tfl
                .ligh
                .get(&FourCC(*b"weba"))
                .and_then(|p| p.intensity),
            Some(2.2)
        );
    }

    #[test]
    fn validate_unified_preset_passes_normal_and_strict() {
        let toml = r#"
schema_version = 1
plugin = "Night Campaign"
checksums = ["0x1a2b3c4d"]
game = "myth2"

[meta]
author = "Mapmaker"
notes = "All four visual sections"

[lighting.map.ex01]
darkness = 0.85
ambient_color = [0.3, 0.4, 0.5]
light_intensity = 1.0

[fog.map.ex01]
opacity = 0.4
falloff = 0.3
color = [0.2, 0.3, 0.4]

[water.map.ex01]
color_mode = "color"
water_color = [0.1, 0.2, 0.3]
turbidity = 1.1

[projectile_lighting.proj.exfb]
color = [1.0, 0.5, 0.2]
radius = 12.0
intensity = 1.5
glow = "fire"
spark_style = "fire"
"#;
        let normal = validate_preset_text(toml, "ok.toml", false);
        assert!(normal.is_ok(false), "{normal:?}");
        assert!(normal.diagnostics.is_empty());

        let strict = validate_preset_text(toml, "ok.toml", true);
        assert!(strict.is_ok(true), "{strict:?}");
        assert!(strict.diagnostics.is_empty());
    }

    #[test]
    fn validate_legacy_shorthand_passes_normal_and_fails_strict_with_line_numbers() {
        let toml = r#"
[map.sg10]
darkness = 0.80

[proj.sgfb]
color = [1.0, 0.5, 0.2]
radius = 12.0
intensity = 1.4

[ligh.sgli]
intensity = 1.6

[tfl.map.03di]
darkness = 0.70
"#;
        let normal = validate_preset_text(toml, "legacy.lighting.toml", false);
        assert!(normal.is_ok(false), "{normal:?}");
        assert!(normal.diagnostics.is_empty());

        let strict = validate_preset_text(toml, "legacy.lighting.toml", true);
        assert!(!strict.is_ok(true));
        let rendered: Vec<String> = strict.diagnostics.iter().map(ToString::to_string).collect();
        for shorthand in ["[map]", "[proj]", "[ligh]", "[tfl]"] {
            assert!(
                rendered
                    .iter()
                    .any(|line| line.contains("legacy shorthand table")
                        && line.contains(shorthand)),
                "missing strict error for {shorthand}: {rendered:?}"
            );
        }
        assert!(
            strict
                .diagnostics
                .iter()
                .filter(|d| d.diagnostic.message.contains("legacy shorthand table"))
                .all(|d| d.diagnostic.line.is_some()),
            "{:?}",
            strict.diagnostics
        );
    }

    #[test]
    fn validate_forward_compat_warnings_pass_normal_and_fail_strict() {
        let toml = r#"
schema_version = 2
plugin = "Future Mod"
future_top_key = true

[meta]
author = "Future Author"
future_meta = "x"

[lighting.map.ex01]
darkness = 0.75
future_light = 1.0

[fog.map.ex01]
opacity = 0.4
future_fog = 2.0

[water.map.ex01]
turbidity = 1.0
future_water = 3.0

[projectile_lighting.proj.exfb]
radius = 10.0
future_proj = true
"#;
        let normal = validate_preset_text(toml, "future.toml", false);
        assert!(normal.is_ok(false), "{normal:?}");
        assert_eq!(normal.error_count(), 0);
        assert!(normal.warning_count() >= 6, "{normal:?}");

        let strict = validate_preset_text(toml, "future.toml", true);
        assert!(!strict.is_ok(true));
        assert!(
            strict
                .diagnostics
                .iter()
                .any(|d| d.severity == CheckSeverity::Error
                    && d.diagnostic.message.contains("schema_version = 1")),
            "{strict:?}"
        );
        assert!(strict.warning_count() >= 5, "{strict:?}");
    }

    #[test]
    fn validate_errors_fail_both_modes_with_path_and_line() {
        let bad_toml = "[lighting.map.ex01\ndarkness = 0.5\n";
        for strict in [false, true] {
            let res = validate_preset_text(bad_toml, "bad.toml", strict);
            assert!(!res.is_ok(strict));
            assert_eq!(res.error_count(), 1);
            let formatted = res.diagnostics[0].to_string();
            assert!(
                formatted.starts_with("bad.toml:1: error: TOML syntax error:"),
                "{formatted}"
            );
        }

        let out_of_range = r#"
schema_version = 1
plugin = "Bad Values"
checksums = ["not-a-checksum"]

[meta]
author = "Tester"

[lighting.map.ex01]
darkness = 1.5

[fog.default]
opacity = 1.0
color = [0.2, 0.3, 0.4]

[water.map.ex01]
color_mode = "neon"

[projectile_lighting.proj.exfb]
radius = -2.0
glow = "plasma"
"#;
        for strict in [false, true] {
            let res = validate_preset_text(out_of_range, "range.toml", strict);
            assert!(!res.is_ok(strict));
            assert!(res.error_count() >= 6, "{res:?}");
            for d in &res.diagnostics {
                let s = d.to_string();
                assert!(
                    s.starts_with("range.toml:") && d.diagnostic.line.is_some(),
                    "expected path:line formatting, got {s}"
                );
            }
        }
    }

    #[test]
    fn validate_strict_registry_requirements() {
        let missing_all = "[lighting.map.ex01]\ndarkness = 0.7\n";
        let res = validate_preset_text(missing_all, "bare.toml", true);
        assert!(!res.is_ok(true));
        let msgs: Vec<&str> = res
            .diagnostics
            .iter()
            .map(|d| d.diagnostic.message.as_str())
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("schema_version = 1")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("[meta]")), "{msgs:?}");
        assert!(
            msgs.iter()
                .any(|m| m.contains("plugin") && m.contains("checksums")),
            "{msgs:?}"
        );

        let empty_author_and_targets = r#"
schema_version = 1
plugins = []
checksums = []

[meta]
author = "   "

[lighting.map.ex01]
darkness = 0.7
"#;
        let res2 = validate_preset_text(empty_author_and_targets, "empty.toml", true);
        assert!(!res2.is_ok(true));
        assert!(
            res2.diagnostics.iter().any(|d| d
                .diagnostic
                .message
                .contains("`author` must be a non-empty")),
            "{res2:?}"
        );
        assert!(
            res2.diagnostics
                .iter()
                .any(|d| d.diagnostic.message.contains("at least one valid")),
            "{res2:?}"
        );
    }

    #[test]
    fn validate_files_handles_missing_oversized_and_multi_file_reporting() {
        let root = unique_tmp("check-preset");
        let missing = root.join("does-not-exist.toml");
        let oversized = root.join("huge.toml");
        let bad_a = root.join("bad_a.toml");
        let bad_b = root.join("bad_b.toml");
        let good = root.join("good.toml");

        let mut big = String::from("schema_version = 1\nplugin = \"Big\"\n# ");
        big.push_str(&"x".repeat(MAX_PRESET_FILE_BYTES + 1));
        std::fs::write(&oversized, big).unwrap();

        std::fs::write(&bad_a, "[lighting.map.aa01]\ndarkness = 2.0\n").unwrap();
        std::fs::write(&bad_b, "[fog.map.bb01]\nfalloff = -1.0\n").unwrap();
        std::fs::write(
            &good,
            "schema_version = 1\nplugin = \"Good\"\n[meta]\nauthor = \"Dev\"\n[lighting.map.gg01]\ndarkness = 0.6\n",
        )
        .unwrap();

        let report = check_preset_paths(
            &[
                missing.clone(),
                oversized.clone(),
                bad_a.clone(),
                bad_b.clone(),
                good.clone(),
            ],
            false,
        );
        assert_eq!(report.files_checked, 5);
        assert!(!report.is_ok(false));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = write_check_preset_report(&report, false, &mut out, &mut err);
        assert_eq!(code, 1);
        assert!(out.is_empty());
        let stderr_text = String::from_utf8(err).unwrap();
        assert!(
            stderr_text.contains("does-not-exist.toml: error:"),
            "{stderr_text}"
        );
        assert!(
            stderr_text.contains("huge.toml: error:")
                && stderr_text.contains("exceeds maximum size"),
            "{stderr_text}"
        );
        assert!(
            stderr_text.contains("bad_a.toml:2: error:"),
            "{stderr_text}"
        );
        assert!(
            stderr_text.contains("bad_b.toml:2: error:"),
            "{stderr_text}"
        );
        assert!(
            stderr_text.contains("FAILED: checked 5 preset file(s):"),
            "{stderr_text}"
        );

        let ok_report = check_preset_paths(&[good], true);
        let mut ok_out = Vec::new();
        let mut ok_err = Vec::new();
        let ok_code = write_check_preset_report(&ok_report, true, &mut ok_out, &mut ok_err);
        assert_eq!(ok_code, 0);
        assert!(ok_err.is_empty());
        assert_eq!(
            String::from_utf8(ok_out).unwrap().trim(),
            "OK: checked 1 preset file(s)"
        );

        let mut exact_limit =
            String::from("schema_version = 1\nplugin = \"Exact\"\n[meta]\nauthor = \"Dev\"\n# ");
        exact_limit.push_str(&"x".repeat(MAX_PRESET_FILE_BYTES - exact_limit.len()));
        assert_eq!(exact_limit.len(), MAX_PRESET_FILE_BYTES);
        let exact_file = root.join("exact_256k.toml");
        std::fs::write(&exact_file, &exact_limit).unwrap();
        let exact_res = validate_preset_file(&exact_file, true);
        assert!(
            exact_res.is_ok(true) && exact_res.diagnostics.is_empty(),
            "{exact_res:?}"
        );

        let overlap = "[map.sg10]\ndarkness = 0.5\n[lighting.map.sg10]\ndarkness = 0.8\n";
        let overlap_normal = validate_preset_text(overlap, "overlap.toml", false);
        assert!(overlap_normal.is_ok(false));
        assert_eq!(overlap_normal.warning_count(), 1);
        let overlap_strict = validate_preset_text(overlap, "overlap.toml", true);
        assert!(!overlap_strict.is_ok(true));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_preset_strict_accepts_directional_sun_keys_and_rejects_bad_ranges() {
        let valid = r#"
schema_version = 1
plugin = "Morte Della Luna 1.0"

[meta]
author = "Dev"

[lighting.map.lots]
darkness = 0.58
ambient_color = [0.72, 0.46, 0.42]
light_intensity = 0.85
sun_elevation = 14.0
sun_azimuth = -134.3
sun_color = [1.0, 0.56, 0.24]
sun_intensity = 0.65
sun_shadow_strength = 0.60
sun_softness = 1.40
"#;
        let res = validate_preset_text(valid, "mdl-sunset.toml", true);
        assert!(
            res.is_ok(true) && res.diagnostics.is_empty(),
            "expected clean strict validation, got {:?}",
            res.diagnostics
        );

        let (parsed, diags) = parse_preset_file(valid, "mdl-sunset.toml");
        assert!(diags.is_empty(), "got {diags:?}");
        let layer = parsed.lighting.maps.get("lots").expect("lots map table");
        assert_eq!(layer.sun_elevation, Some(14.0));
        assert_eq!(layer.sun_azimuth, Some(-134.3));
        assert_eq!(layer.sun_color, Some([1.0, 0.56, 0.24]));
        assert_eq!(layer.sun_intensity, Some(0.65));
        assert_eq!(layer.sun_shadow_strength, Some(0.60));
        assert_eq!(layer.sun_softness, Some(1.40));

        let invalid = r#"
schema_version = 1
plugin = "Bad Sun"

[meta]
author = "Dev"

[lighting.map.lots]
sun_elevation = 0.5
sun_azimuth = -400.0
sun_color = [1.0, 2.0, 0.0]
sun_intensity = -0.1
sun_shadow_strength = 1.5
sun_softness = -0.25
"#;
        let bad = validate_preset_text(invalid, "bad-sun.toml", true);
        assert!(!bad.is_ok(true));
        assert_eq!(bad.error_count(), 6, "got {:?}", bad.diagnostics);
    }

    #[test]
    fn check_preset_strict_enforces_checksum_hex_lowercase_game_and_non_empty_arrays() {
        let bad = r#"
schema_version = 1
plugin = "Test Mod"
plugins = []
checksums = ["0x123", "1a2b3c4d", "0X1a2b3c4d"]
game = "MYTH2"

[meta]
author = "Dev"

[lighting.map.ok01]
darkness = 0.7
"#;
        let res = validate_preset_text(bad, "strict-bad.toml", true);
        assert!(!res.is_ok(true));
        let msgs: Vec<&str> = res
            .diagnostics
            .iter()
            .map(|d| d.diagnostic.message.as_str())
            .collect();
        assert!(msgs.iter().any(|m| m.contains("lowercase")), "{msgs:?}");
        assert!(
            msgs.iter()
                .any(|m| m.contains("`plugins` to be a non-empty")),
            "{msgs:?}"
        );
        assert_eq!(
            msgs.iter()
                .filter(|m| m.contains("\"0x\" + 8 hex digits"))
                .count(),
            3,
            "{msgs:?}"
        );

        let empty_ck = r#"
schema_version = 1
plugin = "Test Mod"
checksums = []
game = "soulblighter"

[meta]
author = "Dev"

[lighting.map.ok01]
darkness = 0.7
"#;
        let res2 = validate_preset_text(empty_ck, "empty-ck.toml", true);
        assert!(!res2.is_ok(true));
        assert!(
            res2.diagnostics.iter().any(|d| d
                .diagnostic
                .message
                .contains("`checksums` to be a non-empty")),
            "{:?}",
            res2.diagnostics
        );
        assert!(
            res2.diagnostics
                .iter()
                .any(|d| d.diagnostic.message.contains("lowercase")),
            "{:?}",
            res2.diagnostics
        );
    }

    #[test]
    fn tfl_tags_plugins_sidecars_discover_all_locations_and_match_gor_headers() {
        let root = unique_tmp("tfl-tags-plugins");
        let plugins_dir = root.join("plugins");
        let tags_plugins = root.join("tags").join("plugins");
        let tp_presets = tags_plugins.join("presets");
        let tp_lighting = tags_plugins.join("lighting");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&tp_presets).unwrap();
        std::fs::create_dir_all(&tp_lighting).unwrap();

        let gor_bytes = mandrake_tag::tfl::gor::write_gor(
            "Northern Valley 1.1",
            0,
            Some(0x1357_2468),
            &[mandrake_tag::tfl::gor::GorTagEntry::new(
                "intro",
                FourCC(*b"text"),
                FourCC(*b"nv01"),
                1,
                b"Hello\r".to_vec(),
            )],
        )
        .unwrap();
        let gor_path = tags_plugins.join("north_valley.gor");
        std::fs::write(&gor_path, &gor_bytes).unwrap();

        std::fs::write(
            tags_plugins.join("north_valley.preset.toml"),
            r#"
schema_version = 1
plugin = "north_valley"
game = "tfl"

[meta]
author = "Tester"

[lighting.tfl.map.nv01]
darkness = 0.72
light_intensity = 1.25

[water.tfl.map.nv01]
color_mode = "color"
water_color = [0.12, 0.28, 0.34]
"#,
        )
        .unwrap();

        std::fs::write(
            tags_plugins.join("Northern Valley 1.1.lighting.toml"),
            r#"
[tfl.map.nv02]
darkness = 0.64
"#,
        )
        .unwrap();

        std::fs::write(
            tp_presets.join("scoped_by_checksum.toml"),
            r#"
schema_version = 1
checksums = ["0x13572468"]
game = "tfl"

[meta]
author = "Tester"

[fog.tfl.map.nv01]
opacity = 0.45
color = [0.3, 0.4, 0.5]
"#,
        )
        .unwrap();

        std::fs::write(
            tp_lighting.join("shared_tfl.toml"),
            r#"
[lighting.tfl.map.nv03]
darkness = 0.55
"#,
        )
        .unwrap();

        std::fs::write(
            tags_plugins.join("other_campaign.preset.toml"),
            r#"
[lighting.tfl.map.nv99]
darkness = 0.90
"#,
        )
        .unwrap();

        let active_from_gor = vec![active_plugin_from_path(&gor_path).unwrap()];
        assert_eq!(active_from_gor[0].name, "Northern Valley 1.1");
        assert_eq!(active_from_gor[0].checksum, Some(0x1357_2468));

        let discovered = discover_presets(Game::Tfl, Some(&plugins_dir), None, &active_from_gor);
        assert!(
            discovered.diagnostics.is_empty(),
            "{:?}",
            discovered.diagnostics
        );

        let lighting_maps: BTreeMap<String, f32> = discovered
            .lighting
            .iter()
            .flat_map(|f| f.maps.iter())
            .filter_map(|(k, v)| v.darkness.map(|d| (k.clone(), d)))
            .collect();
        assert_eq!(lighting_maps.get("tfl.nv01"), Some(&0.72));
        assert_eq!(lighting_maps.get("tfl.nv02"), Some(&0.64));
        assert_eq!(lighting_maps.get("tfl.nv03"), Some(&0.55));
        assert!(!lighting_maps.contains_key("tfl.nv99"));

        let fog_opacity = discovered
            .fog
            .iter()
            .find_map(|f| f.maps.get("tfl.nv01").and_then(|l| l.opacity));
        assert_eq!(fog_opacity, Some(0.45));
        assert_eq!(discovered.water.len(), 1);

        let resolved_by_stem =
            resolve_active_plugins(&["north_valley".to_owned()], Some(&plugins_dir));
        assert_eq!(resolved_by_stem[0].checksum, Some(0x1357_2468));
        let discovered_by_stem =
            discover_presets(Game::Tfl, Some(&plugins_dir), None, &resolved_by_stem);
        assert_eq!(discovered_by_stem.lighting.len(), discovered.lighting.len());
        assert_eq!(discovered_by_stem.fog.len(), discovered.fog.len());

        let same_dir_discovered =
            discover_presets(Game::Tfl, Some(&tags_plugins), None, &active_from_gor);
        assert_eq!(
            same_dir_discovered.lighting.len(),
            discovered.lighting.len()
        );

        std::fs::write(
            plugins_dir.join("north_valley.preset.toml"),
            r#"
[lighting.tfl.map.nv01]
darkness = 0.81
"#,
        )
        .unwrap();
        let layered = discover_presets(Game::Tfl, Some(&plugins_dir), None, &active_from_gor);
        assert_eq!(
            layered
                .lighting
                .last()
                .and_then(|f| f.maps.get("tfl.nv01"))
                .and_then(|l| l.darkness),
            Some(0.81)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn preset_watch_detects_settled_edits_in_tfl_tags_plugins_and_ignores_gor_binaries() {
        let root = unique_tmp("tfl-preset-watch");
        let plugins_dir = root.join("plugins");
        let tags_plugins = root.join("tags").join("plugins");
        let tp_presets = tags_plugins.join("presets");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&tp_presets).unwrap();

        let sidecar = tags_plugins.join("valley.preset.toml");
        std::fs::write(&sidecar, "[lighting.tfl.map.nv01]\ndarkness = 0.60\n").unwrap();

        let mut watch = PresetWatch::new(Game::Tfl, Some(&plugins_dir), None);
        let t = std::cell::Cell::new(std::time::Instant::now());
        let step = |watch: &mut PresetWatch| {
            t.set(t.get() + crate::config_watch::INTERVAL);
            watch.poll_at(t.get())
        };

        assert_eq!(step(&mut watch), None);

        std::fs::write(tags_plugins.join("valley.gor"), b"not-a-toml-sidecar").unwrap();
        assert_eq!(step(&mut watch), None);
        assert_eq!(step(&mut watch), None);

        std::fs::write(
            &sidecar,
            "[lighting.tfl.map.nv01]\ndarkness = 0.78\nlight_intensity = 1.4\n",
        )
        .unwrap();
        let f = std::fs::File::options()
            .append(true)
            .open(&sidecar)
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(step(&mut watch), None);
        let changed = step(&mut watch).expect("settled sidecar change");
        assert_eq!(
            changed.file_name().and_then(|s| s.to_str()),
            Some("valley.preset.toml")
        );
        assert_eq!(step(&mut watch), None);

        let extra = tp_presets.join("tune.toml");
        std::fs::write(&extra, "[fog.tfl.map.nv01]\nopacity = 0.35\n").unwrap();
        assert_eq!(step(&mut watch), None);
        let added = step(&mut watch).expect("new preset in tags/plugins/presets");
        assert_eq!(
            added.file_name().and_then(|s| s.to_str()),
            Some("tune.toml")
        );

        let conf_path = root.join("mandrake.toml");
        std::fs::write(&conf_path, "[lighting]\n").unwrap();
        let conf_str = conf_path.display().to_string();
        let tfl_str = root.display().to_string();
        let args = <crate::args::Args as clap::Parser>::try_parse_from([
            "mandrake",
            "--tfl-data",
            &tfl_str,
            "--conf",
            &conf_str,
        ])
        .unwrap();
        let active = vec![ActivePlugin::from_name("valley")];
        let initial_presets = discover_presets(Game::Tfl, Some(&plugins_dir), None, &active);
        let initial_cfg = crate::lighting::LightingConfig::defaults()
            .with_sidecars(initial_presets.lighting.clone());
        let mut lighting = crate::lighting::resolve_lighting_in(
            Game::Tfl,
            crate::args::Lighting::On,
            &initial_cfg,
            &LightingLayer::default(),
            "nv01",
        );
        assert!(lighting.enabled);
        let initial_tint = lighting.ambient_tint;

        let mut reload = crate::lighting::LightingReload::for_tfl_with_active_plugins(
            &args,
            "nv01",
            plugins_dir.clone(),
            active,
        )
        .unwrap();
        std::fs::write(
            &sidecar,
            "[lighting.tfl.map.nv01]\ndarkness = 0.30\nambient_color = [0.9, 0.8, 0.7]\n",
        )
        .unwrap();
        let f2 = std::fs::File::options()
            .append(true)
            .open(&sidecar)
            .unwrap();
        f2.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        for _ in 0..3 {
            std::thread::sleep(crate::config_watch::INTERVAL);
            reload.poll(&mut lighting);
        }
        assert_ne!(lighting.ambient_tint, initial_tint);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_preset_validates_landscape_overrides_and_neutral_landscape_shading() {
        let valid = r#"
schema_version = 1
plugin = "Riverbed & Unlit Pack"

[meta]
author = "Cartographer"

[lighting]
neutral_landscape_shading = false

[lighting.default]
neutral_landscape_shading = false

[lighting.map.01tf]
landscape_tag = "ul01"
neutral_landscape_shading = true

[water.map.01tf]
landscape_file = "colormaps/01tf_bed.256"

[lighting.tfl.map.03di]
landscape_file = "tfl/03di_unlit.256"
neutral_landscape_shading = true

[water.tfl.map.03di]
landscape_tag = "tw03"
"#;
        for strict in [false, true] {
            let res = validate_preset_text(valid, "landscape-ok.preset.toml", strict);
            assert!(
                res.is_ok(strict) && res.diagnostics.is_empty(),
                "strict={strict}: {:?}",
                res.diagnostics
            );
        }

        for (label, bad_toml) in [
            (
                "lighting_root_tag",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting]\nlandscape_tag = \"ul01\"\n",
            ),
            (
                "lighting_default_file",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.default]\nlandscape_file = \"a.256\"\n",
            ),
            (
                "water_root_file",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nlandscape_file = \"a.256\"\n",
            ),
            (
                "lighting_both_keys",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nlandscape_tag = \"ul01\"\nlandscape_file = \"a.256\"\n",
            ),
            (
                "water_both_keys",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_tag = \"ul01\"\nlandscape_file = \"a.256\"\n",
            ),
            (
                "bad_fourcc_spaces",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nlandscape_tag = \"    \"\n",
            ),
            (
                "bad_path_traversal",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_file = \"../escape.256\"\n",
            ),
            (
                "bad_path_windows_dev",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_file = \"sub/COM1.256\"\n",
            ),
            (
                "bad_neutral_type",
                "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nneutral_landscape_shading = \"yes\"\n",
            ),
        ] {
            for strict in [false, true] {
                let res = validate_preset_text(bad_toml, label, strict);
                assert!(
                    !res.is_ok(strict) && res.error_count() >= 1,
                    "case `{label}` strict={strict} should fail: {:?}",
                    res.diagnostics
                );
            }
        }
    }

    #[test]
    fn embedded_text_tag_presets_handle_nul_cr_mac_roman_size_guard_and_layering() {
        use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};

        let root = unique_tmp("embedded-preset-tag");
        let plugins_dir = root.join("plugins");
        let config_dir = root.join("config");
        let synced_dir = config_dir.join("presets").join("synced");
        let local_presets_dir = config_dir.join("presets");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&synced_dir).unwrap();
        std::fs::create_dir_all(&local_presets_dir).unwrap();

        // Classic Mac `\r` line endings, non-UTF-8 Mac Roman byte (0x8e = 'é') in [meta],
        // embedded `landscape_file` (warn + ignore), `landscape_tag`, and trailing garbage past NUL.
        let mut embedded_payload = Vec::new();
        embedded_payload.extend_from_slice(b"schema_version = 1\r[meta]\rauthor = \"Ren");
        embedded_payload.push(0x8e);
        embedded_payload.extend_from_slice(
            b"\"\r[lighting.map.em01]\rdarkness = 0.45\rlandscape_tag = \"em25\"\r[lighting.map.em02]\rlandscape_file = \"ignored.256\"\r[water.map.em01]\rturbidity = 1.6\r",
        );
        embedded_payload.push(0);
        embedded_payload.extend_from_slice(b"TRAILING GARBAGE THAT MUST NOT PARSE");

        let mono_hdr = SBMonoHeader {
            r#type: 1,
            version: 1,
            name: encode_c_string("Embedded Map Pack"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0xde, 0xad, 0xbe, 0xef],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let text_tag = MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("mandrake.preset.toml"),
                tag_type: FourCC(*b"text"),
                tag_id: FourCC(*b"mpre"),
                tag_data_offset: 0,
                tag_data_size: embedded_payload.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: embedded_payload,
        };
        let plugin_bytes = write_monolith(&mono_hdr, &[], &[text_tag]).unwrap();
        std::fs::write(plugins_dir.join("EmbeddedMod"), &plugin_bytes).unwrap();

        std::fs::write(
            synced_dir.join("synced.preset.toml"),
            "plugin = \"EmbeddedMod\"\n[lighting.map.em01]\ndarkness = 0.30\nlight_intensity = 0.70\n",
        )
        .unwrap();

        let active = resolve_active_plugins(&["EmbeddedMod".to_owned()], Some(&plugins_dir));
        assert_eq!(active[0].checksum, Some(0xdead_beef));

        let step1 = discover_presets(Game::Myth2, Some(&plugins_dir), Some(&config_dir), &active);
        assert!(
            step1.diagnostics.for_lighting().iter().any(|d| d
                .message
                .contains("not supported in embedded plugin presets")),
            "embedded landscape_file must emit warning diagnostic: {:?}",
            step1.diagnostics
        );
        let cfg1 = crate::lighting::LightingConfig::defaults().with_sidecars(step1.lighting);
        let layer1 = cfg1.resolved_map_layer_in(
            Game::Myth2,
            "em01",
            "em01",
            &crate::lighting::LightingLayer::default(),
        );
        assert_eq!(
            layer1.darkness,
            Some(0.45),
            "embedded preset overrides synced"
        );
        assert_eq!(
            layer1.light_intensity,
            Some(0.70),
            "synced key not in embedded survives"
        );
        assert_eq!(
            layer1.landscape,
            Some(crate::landscape_override::LandscapeSource::Tag(FourCC(
                *b"em25"
            )))
        );

        std::fs::write(
            plugins_dir.join("EmbeddedMod.preset.toml"),
            "[lighting.map.em01]\ndarkness = 0.60\n",
        )
        .unwrap();
        let step2 = discover_presets(Game::Myth2, Some(&plugins_dir), Some(&config_dir), &active);
        let cfg2 = crate::lighting::LightingConfig::defaults().with_sidecars(step2.lighting);
        assert_eq!(
            cfg2.resolved_map_layer_in(
                Game::Myth2,
                "em01",
                "em01",
                &crate::lighting::LightingLayer::default(),
            )
            .darkness,
            Some(0.60),
            "filesystem plugin-bundled sidecar overrides embedded preset"
        );

        std::fs::write(
            local_presets_dir.join("user_override.preset.toml"),
            "plugin = \"EmbeddedMod\"\n[lighting.map.em01]\ndarkness = 0.75\n",
        )
        .unwrap();
        let step3 = discover_presets(Game::Myth2, Some(&plugins_dir), Some(&config_dir), &active);
        let cfg3 = crate::lighting::LightingConfig::defaults().with_sidecars(step3.lighting);
        assert_eq!(
            cfg3.resolved_map_layer_in(
                Game::Myth2,
                "em01",
                "em01",
                &crate::lighting::LightingLayer::default(),
            )
            .darkness,
            Some(0.75),
            "user <config_dir>/presets sidecar overrides filesystem plugin sidecar and embedded preset"
        );

        // Oversized embedded text tag (> 256 KiB declared in header) must be rejected before reading.
        let mut lied_bytes = write_monolith(
            &mono_hdr,
            &[],
            &[MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string("mandrake.preset.toml"),
                    tag_type: FourCC(*b"text"),
                    tag_id: FourCC(*b"huge"),
                    tag_data_offset: 0,
                    tag_data_size: 4,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: b"test".to_vec(),
            }],
        )
        .unwrap();
        let lied_size = (MAX_PRESET_FILE_BYTES as i32) + 16;
        let tag_size_off = SBMonoHeader::SIZE + 0x30;
        lied_bytes[tag_size_off..tag_size_off + 4].copy_from_slice(&lied_size.to_be_bytes());
        let lied_archive = TagArchive::from_bytes(lied_bytes).unwrap();
        let mut oversized_presets = PluginPresets::default();
        load_embedded_presets_from_archive(
            Game::Myth2,
            &lied_archive,
            "OversizedMod",
            &active,
            &mut oversized_presets,
        );
        assert!(oversized_presets.lighting.is_empty());
        assert!(
            oversized_presets
                .diagnostics
                .common
                .iter()
                .any(|d| d.message.contains("exceeds maximum size")),
            "{:?}",
            oversized_presets.diagnostics.common
        );

        // TFL `.gor` embedded `mandrake.preset.toml` discovery.
        let tfl_tags_plugins = root.join("tags").join("plugins");
        std::fs::create_dir_all(&tfl_tags_plugins).unwrap();
        let gor_bytes = mandrake_tag::tfl::gor::write_gor(
            "TFL Embedded Campaign",
            0,
            Some(0x2468_ace0),
            &[mandrake_tag::tfl::gor::GorTagEntry::new(
                "mandrake.preset.toml",
                FourCC(*b"text"),
                FourCC(*b"tpre"),
                1,
                b"game = \"tfl\"\r\n[lighting.tfl.map.tf01]\r\ndarkness = 0.52\r\n\0".to_vec(),
            )],
        )
        .unwrap();
        let gor_path = tfl_tags_plugins.join("tfl_embedded.gor");
        std::fs::write(&gor_path, &gor_bytes).unwrap();
        let tfl_active = vec![active_plugin_from_path(&gor_path).unwrap()];
        let tfl_discovered = discover_presets(Game::Tfl, Some(&plugins_dir), None, &tfl_active);
        assert!(
            tfl_discovered.diagnostics.is_empty(),
            "{:?}",
            tfl_discovered.diagnostics
        );
        assert_eq!(
            tfl_discovered
                .lighting
                .first()
                .and_then(|f| f.maps.get("tfl.tf01"))
                .and_then(|l| l.darkness),
            Some(0.52)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_ci_subdir_preserves_on_disk_casing_prefers_exact_and_falls_back() {
        let root = unique_tmp("resolve-ci-subdir");
        std::fs::create_dir_all(&root).unwrap();

        assert_eq!(
            resolve_ci_subdir(&root, "enhancements"),
            root.join("enhancements")
        );

        let mixed = root.join("Enhancements");
        std::fs::create_dir(&mixed).unwrap();
        assert_eq!(resolve_ci_subdir(&root, "enhancements"), mixed);

        let exact = root.join("enhancements");
        if std::fs::create_dir(&exact).is_ok() {
            assert_eq!(resolve_ci_subdir(&root, "enhancements"), exact);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
