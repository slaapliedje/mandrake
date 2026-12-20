use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use mandrake_tag::SBMonoHeader;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{M3_BALLISTIC_PLUGIN, M3_BASE_ARCHIVES, M3_PATCH_ARCHIVE};

use crate::balance::{M3_BALANCE_EXT, M3BalanceOverlay, is_balance_overlay_filename};
use crate::error::{M3InM2Error, Result};
use crate::manifest::M3M2Manifest;
use crate::virtual_plugin::COMPACT_BASE_ARCHIVE_NAME;

pub const M3_ASSETS_SUBDIR: &str = "m3_assets";
pub const M3_MAPS_SUBDIR: &str = "m3_maps";

const TYPE_PLUGIN: i16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M3BaseSource {
    FullDir { dir: PathBuf, files: Vec<PathBuf> },
    DropInAssets { dir: PathBuf, files: Vec<PathBuf> },
    CompactImport { path: PathBuf },
}

impl M3BaseSource {
    pub fn archive_paths(&self) -> Vec<PathBuf> {
        match self {
            Self::FullDir { files, .. } | Self::DropInAssets { files, .. } => files.clone(),
            Self::CompactImport { path } => vec![path.clone()],
        }
    }

    pub fn open_archive(&self) -> Result<TagArchive> {
        open_lazy_layered(&self.archive_paths())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3PluginFile {
    pub path: PathBuf,
    pub file_name: String,
    pub stem: String,
    pub display_name: String,
    pub header_checksum: u32,
    pub manifest: Option<M3M2Manifest>,
    pub requires_m3_base: bool,
    pub redistributable: bool,
}

impl M3PluginFile {
    pub fn open_standalone(&self) -> Result<TagArchive> {
        open_lazy_layered(std::slice::from_ref(&self.path))
    }

    pub fn open_with_base(&self, base: Option<&M3BaseSource>) -> Result<TagArchive> {
        if !self.requires_m3_base {
            return self.open_standalone();
        }
        let base = base.ok_or_else(|| {
            M3InM2Error::AssetNotFound(format!(
                "plugin '{}' requires Myth III base assets",
                self.display_name
            ))
        })?;
        let mut paths = base.archive_paths();
        paths.push(self.path.clone());
        open_lazy_layered(&paths)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3BalanceFile {
    pub path: PathBuf,
    pub file_name: String,
    pub stem: String,
    pub overlay: M3BalanceOverlay,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3AssetSources {
    pub base: Option<M3BaseSource>,
    pub plugins: Vec<M3PluginFile>,
    pub balances: Vec<M3BalanceFile>,
}

impl M3AssetSources {
    pub fn has_base(&self) -> bool {
        self.base.is_some()
    }
}

pub fn discover_m3_assets(
    mandrake_dir: &Path,
    explicit_myth3_dir: Option<&Path>,
) -> M3AssetSources {
    let resolved_m3 = explicit_myth3_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(mandrake_common::data_dirs::myth3_dir);
    discover_m3_assets_strict(mandrake_dir, Some(&resolved_m3))
}

pub fn discover_m3_assets_strict(mandrake_dir: &Path, myth3_dir: Option<&Path>) -> M3AssetSources {
    let drop_in = mandrake_dir.join(M3_ASSETS_SUBDIR);
    let m3_maps_dir = mandrake_dir.join(M3_MAPS_SUBDIR);
    discover_m3_assets_with_dirs(Some(&drop_in), Some(&m3_maps_dir), myth3_dir)
}

pub fn discover_m3_assets_with_dirs(
    m3_assets_dir: Option<&Path>,
    m3_maps_dir: Option<&Path>,
    myth3_dir: Option<&Path>,
) -> M3AssetSources {
    let mut base = None;

    if let Some(m3_dir) = myth3_dir {
        let files = collect_m3_base_files(m3_dir);
        if !files.is_empty() {
            base = Some(M3BaseSource::FullDir {
                dir: m3_dir.to_path_buf(),
                files,
            });
        }
    }

    if base.is_none()
        && let Some(drop_in) = m3_assets_dir
    {
        let files = collect_m3_base_files(drop_in);
        if !files.is_empty() {
            base = Some(M3BaseSource::DropInAssets {
                dir: drop_in.to_path_buf(),
                files,
            });
        }
    }

    if base.is_none()
        && let Some(maps_dir) = m3_maps_dir
    {
        let compact = maps_dir.join(COMPACT_BASE_ARCHIVE_NAME);
        if is_valid_monolith(&compact) {
            base = Some(M3BaseSource::CompactImport { path: compact });
        }
    }

    let mut plugins = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut balances = Vec::new();

    if let Some(maps_dir) = m3_maps_dir {
        for plugin in scan_plugin_dir(maps_dir) {
            if seen_names.insert(plugin.file_name.to_ascii_lowercase()) {
                plugins.push(plugin);
            }
        }
        balances = scan_balance_dir(maps_dir);
    }

    if let Some(m3_dir) = myth3_dir {
        let m3_plugins_dir = m3_dir.join("plugins");
        for plugin in scan_plugin_dir(&m3_plugins_dir) {
            if seen_names.insert(plugin.file_name.to_ascii_lowercase()) {
                plugins.push(plugin);
            }
        }
    }

    plugins.sort_by(|a, b| {
        a.file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });

    M3AssetSources {
        base,
        plugins,
        balances,
    }
}

pub(crate) fn collect_m3_base_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = collect_base_in_root(&dir.join("tags"));
    if files.is_empty() {
        files = collect_base_in_root(dir);
    }
    if files.is_empty() {
        return files;
    }
    if let Some(patch) = find_case_insensitive_archive(&dir.join("plugins"), M3_PATCH_ARCHIVE)
        .or_else(|| find_case_insensitive_archive(dir, M3_PATCH_ARCHIVE))
    {
        files.push(patch);
    }
    files
}

fn collect_base_in_root(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in M3_BASE_ARCHIVES {
        if let Some(path) = find_case_insensitive_archive(root, name) {
            out.push(path);
        }
    }
    out
}

fn find_case_insensitive_archive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let exact = dir.join(target_name);
    if is_valid_monolith(&exact) {
        return Some(exact);
    }
    let vfs = mandrake_common::game_vfs();
    let mut matches: Vec<PathBuf> = vfs
        .list_dir(&dir.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
                && is_valid_monolith(p)
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

pub(crate) fn is_valid_monolith(path: &Path) -> bool {
    read_monolith_header(path).is_some()
}

fn read_monolith_header(path: &Path) -> Option<SBMonoHeader> {
    let vfs = mandrake_common::game_vfs();
    let s = path.to_string_lossy();
    if !vfs.is_file(&s) {
        return None;
    }
    let mut reader = vfs.open_reader(&s).ok()?;
    let header = SBMonoHeader::read(&mut reader).ok()?;
    (header.signature == SBMonoHeader::SIG_DNG2 || header.signature == SBMonoHeader::SIG_MTH2)
        .then_some(header)
}

fn is_excluded_plugin_filename(file_name: &str) -> bool {
    file_name.eq_ignore_ascii_case(M3_PATCH_ARCHIVE)
        || file_name.eq_ignore_ascii_case(M3_BALLISTIC_PLUGIN)
        || file_name.eq_ignore_ascii_case(COMPACT_BASE_ARCHIVE_NAME)
}

fn scan_plugin_dir(dir: &Path) -> Vec<M3PluginFile> {
    let vfs = mandrake_common::game_vfs();
    let mut out = Vec::new();
    for entry in vfs.list_dir(&dir.to_string_lossy()) {
        if !vfs.is_file(&entry) {
            continue;
        }
        let path = PathBuf::from(&entry);
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("tag") {
            continue;
        }
        let Some(file_name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        if is_excluded_plugin_filename(&file_name) {
            continue;
        }
        let Some(header) = read_monolith_header(&path) else {
            continue;
        };
        if header.r#type != TYPE_PLUGIN {
            continue;
        }
        let Ok(archive) = TagArchive::open_lazy(vfs, &entry) else {
            continue;
        };
        let (manifest, manifest_parse_failed) = match M3M2Manifest::from_archive(&archive) {
            Ok(m) => (m, false),
            Err(e) => {
                tracing::warn!("ignoring invalid m3m2 manifest in {}: {e}", path.display());
                (None, true)
            }
        };
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name)
            .to_owned();
        let display_name = manifest
            .as_ref()
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| {
                let hdr_name = header.name_as_str();
                if hdr_name.trim().is_empty() {
                    stem.clone()
                } else {
                    hdr_name.trim().to_owned()
                }
            });
        let requires_m3_base = manifest.as_ref().is_none_or(|m| m.requires_m3_base);
        let redistributable =
            !manifest_parse_failed && manifest.as_ref().is_none_or(|m| m.redistributable);
        out.push(M3PluginFile {
            path,
            file_name,
            stem,
            display_name,
            header_checksum: u32::from_be_bytes(header.checksum),
            manifest,
            requires_m3_base,
            redistributable,
        });
    }
    out.sort_by(|a, b| {
        a.file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

fn scan_balance_dir(dir: &Path) -> Vec<M3BalanceFile> {
    let vfs = mandrake_common::game_vfs();
    let mut out = Vec::new();
    for entry in vfs.list_dir(&dir.to_string_lossy()) {
        if !vfs.is_file(&entry) {
            continue;
        }
        let path = PathBuf::from(&entry);
        let Some(file_name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        if !is_balance_overlay_filename(&file_name) {
            continue;
        }
        let Ok(mut reader) = vfs.open_reader(&entry) else {
            continue;
        };
        let mut text = String::new();
        if reader.read_to_string(&mut text).is_err() {
            continue;
        }
        let overlay = match M3BalanceOverlay::from_toml(&text) {
            Ok(ov) => ov,
            Err(e) => {
                tracing::warn!(
                    "ignoring invalid Myth III balance overlay {}: {e}",
                    path.display()
                );
                continue;
            }
        };
        let stem_len = file_name.len().saturating_sub(M3_BALANCE_EXT.len());
        let stem = file_name[..stem_len].to_owned();
        out.push(M3BalanceFile {
            path,
            file_name,
            stem,
            overlay,
        });
    }
    out.sort_by(|a, b| {
        a.file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

pub fn is_non_redistributable_m3_archive(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && is_excluded_plugin_filename(name)
    {
        return true;
    }
    let vfs = mandrake_common::game_vfs();
    let s = path.to_string_lossy();
    let Ok(archive) = TagArchive::open_lazy(vfs, &s) else {
        return true;
    };
    match M3M2Manifest::from_archive(&archive) {
        Ok(Some(manifest)) => !manifest.redistributable,
        Ok(None) => false,
        Err(_) => true,
    }
}

fn sanitize_download_stem(
    plugin_name: &[u8],
    fallback_prefix: &str,
    checksum: u32,
) -> Option<String> {
    let end = plugin_name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(plugin_name.len());
    let raw = std::str::from_utf8(&plugin_name[..end]).ok()?;
    let stripped = raw
        .trim()
        .strip_prefix("M3:")
        .or_else(|| raw.trim().strip_prefix("Myth III:"))
        .unwrap_or(raw)
        .trim();
    let mut sanitized = String::with_capacity(stripped.len());
    for c in stripped.chars() {
        if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            sanitized.push('_');
        } else {
            sanitized.push(c);
        }
    }
    let stem = sanitized
        .trim_matches(|c: char| c == '.' || c == ' ' || c == '_')
        .trim();
    if stem.is_empty() {
        Some(format!("{fallback_prefix}_{checksum:08x}"))
    } else {
        Some(stem.to_owned())
    }
}

pub fn m3_download_filename(plugin_name: &[u8], checksum: u32) -> Option<String> {
    let stem = sanitize_download_stem(plugin_name, "m3_pack", checksum)?;
    let mut file_name = if stem.to_ascii_lowercase().ends_with(".tag") {
        stem
    } else {
        format!("{stem}.tag")
    };
    if is_excluded_plugin_filename(&file_name) {
        let base_stem = file_name
            .strip_suffix(".tag")
            .or_else(|| file_name.strip_suffix(".TAG"))
            .unwrap_or(&file_name);
        file_name = format!("{base_stem}_{checksum:08x}.tag");
    }
    Some(file_name)
}

pub fn m3_download_filename_for_url(
    plugin_name: &[u8],
    virtual_url: &str,
    checksum: u32,
) -> Option<String> {
    let parsed = crate::virtual_plugin::parse_m3_virtual_url(virtual_url)?;
    if parsed.kind == crate::virtual_plugin::VirtualPluginKind::Balance {
        let stem = sanitize_download_stem(plugin_name, "m3_bal", checksum)?;
        if is_balance_overlay_filename(&stem) {
            Some(stem)
        } else {
            Some(format!("{stem}{M3_BALANCE_EXT}"))
        }
    } else {
        m3_download_filename(plugin_name, checksum)
    }
}

pub fn verify_m3_balance_download(
    path: &Path,
    expected_url: &str,
    expected_checksum: u32,
    max_bytes: u64,
    catalog: Option<&crate::catalog::M3MapsetCatalog>,
    stock_mp_content_crc: Option<u32>,
) -> std::result::Result<(), String> {
    let parsed = crate::virtual_plugin::parse_m3_virtual_url(expected_url)
        .ok_or_else(|| format!("unrecognized Myth III virtual plugin URL {expected_url:?}"))?;
    if parsed.schema_v != crate::virtual_plugin::PATCH_SCHEMA_V {
        return Err(format!(
            "unsupported Myth III virtual plugin schema v{}",
            parsed.schema_v
        ));
    }
    if parsed.kind != crate::virtual_plugin::VirtualPluginKind::Balance {
        return Err("expected a Myth III balance overlay virtual URL".to_owned());
    }
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > max_bytes {
        return Err(format!("{len} bytes, more than the cap of {max_bytes}"));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("balance overlay is not valid UTF-8 text: {e}"))?;
    let overlay = M3BalanceOverlay::from_toml(&text).map_err(|e| e.to_string())?;
    let target_crc = if let Some(cat) = catalog {
        cat.resolve_balance_target(&overlay.target)
            .map(|m| m.plugin.content_crc)
            .ok_or_else(|| {
                format!(
                    "target mapset '{}' for balance overlay '{}' is not installed",
                    overlay.target, overlay.name
                )
            })?
    } else if overlay.targets_base() {
        stock_mp_content_crc.ok_or_else(|| {
            "Myth III base assets are required to verify this balance overlay".to_owned()
        })?
    } else {
        return Err(format!(
            "target mapset '{}' for balance overlay '{}' is not installed",
            overlay.target, overlay.name
        ));
    };
    let derived = crate::virtual_plugin::derive_virtual_checksum(
        parsed.schema_v,
        target_crc ^ overlay.canonical_crc32(),
    );
    if derived != expected_checksum {
        return Err(format!(
            "virtual checksum {derived:08x}, the game's is {expected_checksum:08x}"
        ));
    }
    Ok(())
}

pub fn verify_m3_download_for_catalog(
    path: &Path,
    expected_url: &str,
    expected_checksum: u32,
    max_bytes: u64,
    catalog: Option<&crate::catalog::M3MapsetCatalog>,
    base: Option<&M3BaseSource>,
    stock_mp_content_crc: Option<u32>,
) -> std::result::Result<(), String> {
    let parsed = crate::virtual_plugin::parse_m3_virtual_url(expected_url)
        .ok_or_else(|| format!("unrecognized Myth III virtual plugin URL {expected_url:?}"))?;
    if parsed.kind == crate::virtual_plugin::VirtualPluginKind::Balance {
        verify_m3_balance_download(
            path,
            expected_url,
            expected_checksum,
            max_bytes,
            catalog,
            stock_mp_content_crc.or_else(|| catalog.and_then(|c| c.stock_mp_content_crc)),
        )
    } else {
        verify_m3_download_archive(
            path,
            expected_url,
            expected_checksum,
            max_bytes,
            base.or_else(|| catalog.and_then(|c| c.sources.base.as_ref())),
            stock_mp_content_crc.or_else(|| catalog.and_then(|c| c.stock_mp_content_crc)),
        )
    }
}

pub fn verify_m3_download_archive(
    path: &Path,
    expected_url: &str,
    expected_checksum: u32,
    max_bytes: u64,
    base: Option<&M3BaseSource>,
    stock_mp_content_crc: Option<u32>,
) -> std::result::Result<(), String> {
    let parsed = crate::virtual_plugin::parse_m3_virtual_url(expected_url)
        .ok_or_else(|| format!("unrecognized Myth III virtual plugin URL {expected_url:?}"))?;
    if parsed.schema_v != crate::virtual_plugin::PATCH_SCHEMA_V {
        return Err(format!(
            "unsupported Myth III virtual plugin schema v{}",
            parsed.schema_v
        ));
    }
    if !matches!(
        parsed.kind,
        crate::virtual_plugin::VirtualPluginKind::Pack
            | crate::virtual_plugin::VirtualPluginKind::Plugin
    ) {
        return Err("stock Myth III base assets cannot be downloaded over the network".to_owned());
    }

    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > max_bytes {
        return Err(format!("{len} bytes, more than the cap of {max_bytes}"));
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let header = SBMonoHeader::read(&mut file).map_err(|e| format!("no tag-file header: {e}"))?;
    if header.r#type != TYPE_PLUGIN {
        return Err(format!("a file of type {}, not a plugin", header.r#type));
    }
    if header.signature != SBMonoHeader::SIG_DNG2 && header.signature != SBMonoHeader::SIG_MTH2 {
        return Err("no tag-file signature".to_owned());
    }
    if u64::from(header.size) != len {
        return Err(format!("{len} bytes, its header says {}", header.size));
    }

    let standalone =
        open_lazy_layered(std::slice::from_ref(&path.to_path_buf())).map_err(|e| e.to_string())?;
    let manifest = M3M2Manifest::from_archive(&standalone).map_err(|e| e.to_string())?;
    if manifest.as_ref().is_some_and(|m| !m.redistributable) {
        return Err("archive is marked non-redistributable".to_owned());
    }
    let own_maps = crate::catalog::enumerate_mp_maps(&standalone);
    if own_maps.is_empty() {
        return Err("archive contains no Myth III multiplayer maps".to_owned());
    }
    let mesh_ids: Vec<mandrake_common::FourCC> = own_maps.iter().map(|m| m.id).collect();
    let content_crc = match parsed.kind {
        crate::virtual_plugin::VirtualPluginKind::Pack => {
            if manifest.as_ref().is_none_or(|m| m.requires_m3_base) {
                return Err(
                    "self-contained pack archive must declare requires_m3_base = false".to_owned(),
                );
            }
            crate::virtual_plugin::compute_mp_content_crc(&standalone, &mesh_ids)
        }
        crate::virtual_plugin::VirtualPluginKind::Plugin => {
            let base = base.ok_or_else(|| {
                "Myth III base assets are required to verify this plugin".to_owned()
            })?;
            let stock_crc = stock_mp_content_crc.ok_or_else(|| {
                "Myth III base catalog checksum is required to verify this plugin".to_owned()
            })?;
            let mut paths = base.archive_paths();
            paths.push(path.to_path_buf());
            let merged = open_lazy_layered(&paths).map_err(|e| e.to_string())?;
            crate::virtual_plugin::compute_mp_content_crc(&merged, &mesh_ids) ^ stock_crc
        }
        _ => unreachable!(),
    };
    let derived = crate::virtual_plugin::derive_virtual_checksum(parsed.schema_v, content_crc);
    if derived != expected_checksum {
        return Err(format!(
            "virtual checksum {derived:08x}, the game's is {expected_checksum:08x}"
        ));
    }
    Ok(())
}

pub(crate) fn open_lazy_layered(paths: &[PathBuf]) -> Result<TagArchive> {
    let mut iter = paths.iter();
    let first = iter
        .next()
        .ok_or_else(|| M3InM2Error::AssetNotFound("no Myth III .tag archives to open".into()))?;
    let vfs = mandrake_common::game_vfs();
    let base = TagArchive::open_lazy(vfs, &first.to_string_lossy())?;
    let overrides: Vec<TagArchive> = iter
        .map(|p| TagArchive::open_lazy(vfs, &p.to_string_lossy()))
        .collect::<std::result::Result<_, _>>()?;
    if overrides.is_empty() {
        Ok(base)
    } else {
        Ok(base.with_overrides(overrides))
    }
}
