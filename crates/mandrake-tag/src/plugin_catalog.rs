use std::collections::HashSet;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;

use crate::archive::{ArchiveFormat, TagArchive};
use crate::header::{SBEntryTag, SBMonoHeader};
use crate::m3::plugins::{
    M3_BALLISTIC_PLUGIN, M3_PATCH_ARCHIVE, m3_entry_tag_display_name, resolve_local_dir,
};
use crate::mesh_links::{PLUGIN_FLAG_NAMES_REQUIRED, REQUIRED_PLUGINS};
use crate::tag_files::{
    TYPE_ADDON, TYPE_INTERFACE, TYPE_PATCH, TYPE_PLUGIN, collect_loose_tag_files, plugin_name,
};
use crate::tagset::{TFL_PLUGINS, TYPE_COMPONENT};
use crate::tfl::gor::read_gor_directory;

const GROUP_DMAP: FourCC = FourCC(*b"dmap");
const GROUP_DTEX: FourCC = FourCC(*b"dtex");
const GROUP_D256: FourCC = FourCC(*b"d256");
const GROUP_FORM: FourCC = FourCC(*b"form");
const ID_INFO: FourCC = FourCC(*b"info");
const GROUP_OBPC: FourCC = FourCC(*b"obpc");

pub const TFL_STOCK_GOR_FILES: [&str; 4] =
    ["TAGS.GOR", "ARTSOUND.GOR", "CUTSCENE.GOR", "PRIVATE.GOR"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginSource {
    Installed,
    Downloaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Myth2PluginKind {
    MapsetOrCampaign,
    Tagset,
    RequiredPatch,
    TflUnityPatch,
    Interface,
    EnhancementDetail,
    EnhancementHdSprites,
    AddonFormations,
    AddonCamera,
    AddonOther,
    Metaserver,
}

impl Myth2PluginKind {
    pub const fn is_required_patch(self) -> bool {
        matches!(self, Self::RequiredPatch)
    }

    pub const fn is_enhancement(self) -> bool {
        matches!(self, Self::EnhancementDetail | Self::EnhancementHdSprites)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::MapsetOrCampaign => "Mapset / Campaign",
            Self::Tagset => "Tagset",
            Self::RequiredPatch => "Required Patch",
            Self::TflUnityPatch => "TFL Unity Patch",
            Self::Interface => "Interface",
            Self::EnhancementDetail => "Detail Textures",
            Self::EnhancementHdSprites => "HD Sprites",
            Self::AddonFormations => "Formations Add-on",
            Self::AddonCamera => "Camera Add-on",
            Self::AddonOther => "Other Add-on",
            Self::Metaserver => "Metaserver",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Myth2PluginInfo {
    pub file_name: String,
    pub plugin_name: String,
    pub path: PathBuf,
    pub source: PluginSource,
    pub kind: Myth2PluginKind,
    pub header_type: i16,
    pub version: u16,
    pub checksum: u32,
    pub file_size: u64,
    pub map_count: usize,
    pub entry_names: Vec<String>,
    pub required_plugins: Vec<String>,
    pub missing_dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflGorEntry {
    pub file_name: String,
    pub path: PathBuf,
    pub archive_name: String,
    pub tag_count: usize,
    pub file_size: u64,
    pub is_stock: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TflEnhancementSource {
    TflDir,
    Myth2Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflEnhancementEntry {
    pub file_name: String,
    pub plugin_name: String,
    pub path: PathBuf,
    pub source: TflEnhancementSource,
    pub kind: Myth2PluginKind,
    pub version: u16,
    pub checksum: u32,
    pub file_size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TflPluginCatalog {
    pub gor_files: Vec<TflGorEntry>,
    pub local_loose_file_count: usize,
    pub enhancement_packs: Vec<TflEnhancementEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3PluginCatalogEntry {
    pub file_name: String,
    pub stem: String,
    pub path: PathBuf,
    pub header_name: String,
    pub version: u16,
    pub checksum: u32,
    pub file_size: u64,
    pub map_count: usize,
    pub map_names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3PluginCatalog {
    pub has_ff_patch: bool,
    pub ff_patch_path: Option<PathBuf>,
    pub has_ballistic_plugin: bool,
    pub ballistic_plugin: Option<M3PluginCatalogEntry>,
    pub plugins: Vec<M3PluginCatalogEntry>,
    pub local_loose_tag_count: usize,
}

pub fn classify_myth2_archive(archive: &TagArchive, name: &str) -> Option<Myth2PluginKind> {
    if archive.format() != ArchiveFormat::Myth2Monolith {
        return None;
    }
    let header = archive.header();
    if u32::from_be_bytes(header.checksum) == u32::MAX {
        return None;
    }
    match header.r#type {
        TYPE_PATCH => Some(Myth2PluginKind::RequiredPatch),
        TYPE_INTERFACE => Some(Myth2PluginKind::Interface),
        TYPE_COMPONENT => Some(Myth2PluginKind::Metaserver),
        TYPE_PLUGIN => {
            if TFL_PLUGINS.iter().any(|t| t.eq_ignore_ascii_case(name)) {
                Some(Myth2PluginKind::TflUnityPatch)
            } else if !archive.entry_tags().is_empty() {
                Some(Myth2PluginKind::MapsetOrCampaign)
            } else {
                Some(Myth2PluginKind::Tagset)
            }
        }
        TYPE_ADDON => Some(classify_type6_tags(archive)),
        _ => None,
    }
}

fn classify_type6_tags(archive: &TagArchive) -> Myth2PluginKind {
    let mut has_detail = false;
    let mut has_hd_sprites = false;
    let mut has_formations = false;
    let mut has_camera = false;

    for tag in archive.list_tags() {
        if tag.tag_type == GROUP_D256 {
            has_hd_sprites = true;
        } else if tag.tag_type == GROUP_DMAP || tag.tag_type == GROUP_DTEX {
            has_detail = true;
        } else if tag.tag_type == GROUP_FORM && tag.tag_id == ID_INFO {
            has_formations = true;
        } else if tag.tag_type == GROUP_OBPC {
            has_camera = true;
        }
    }

    if has_hd_sprites {
        Myth2PluginKind::EnhancementHdSprites
    } else if has_detail {
        Myth2PluginKind::EnhancementDetail
    } else if has_formations {
        Myth2PluginKind::AddonFormations
    } else if has_camera {
        Myth2PluginKind::AddonCamera
    } else {
        Myth2PluginKind::AddonOther
    }
}

fn entry_display_name(entry: &SBEntryTag) -> String {
    let display = m3_entry_tag_display_name(entry);
    if !display.is_empty() {
        return display;
    }
    let internal = entry.internal_name_as_str();
    if !internal.is_empty() {
        return internal.into_owned();
    }
    entry.tag_id.as_str().to_owned()
}

fn push_unique_ci(list: &mut Vec<String>, item: String) {
    if !item.is_empty()
        && !list
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&item))
    {
        list.push(item);
    }
}

fn collect_required_plugins(
    archive: &TagArchive,
    p_name: &str,
    file_name: &str,
    kind: Myth2PluginKind,
) -> Vec<String> {
    if !matches!(
        kind,
        Myth2PluginKind::MapsetOrCampaign | Myth2PluginKind::Tagset
    ) {
        return Vec::new();
    }
    let mut required = Vec::new();
    for &(plugin, dep) in &REQUIRED_PLUGINS {
        if plugin.eq_ignore_ascii_case(p_name) || plugin.eq_ignore_ascii_case(file_name) {
            push_unique_ci(&mut required, dep.to_owned());
        }
    }
    let header = archive.header();
    if header.version != u16::MAX && (header.version & PLUGIN_FLAG_NAMES_REQUIRED) != 0 {
        let raw_description = crate::parse::until_nul(&header.description);
        if !crate::parse::is_plugin_url_description(raw_description) {
            let dep = header.description_as_str().trim().to_owned();
            push_unique_ci(&mut required, dep);
        }
    }
    required
}

fn has_monolith_signature(header: &SBMonoHeader) -> bool {
    header.signature == SBMonoHeader::SIG_DNG2 || header.signature == SBMonoHeader::SIG_MTH2
}

fn inspect_myth2_file(
    path: PathBuf,
    p_name: String,
    source: PluginSource,
    type1_only: bool,
) -> Option<Myth2PluginInfo> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let vfs = mandrake_common::game_vfs();
    let mut reader = vfs.open_reader(&path.to_string_lossy()).ok()?;
    let header = SBMonoHeader::read(&mut reader).ok()?;
    if !has_monolith_signature(&header) || u32::from_be_bytes(header.checksum) == u32::MAX {
        return None;
    }
    if type1_only && header.r#type != TYPE_PLUGIN {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let archive = TagArchive::from_reader(reader).ok()?;
    let header = archive.header();
    let kind = classify_myth2_archive(&archive, &p_name)?;
    let entry_names: Vec<String> = archive
        .entry_tags()
        .iter()
        .map(entry_display_name)
        .collect();
    let map_count = entry_names.len();
    let required_plugins = collect_required_plugins(&archive, &p_name, &file_name, kind);

    Some(Myth2PluginInfo {
        file_name,
        plugin_name: p_name,
        path,
        source,
        kind,
        header_type: header.r#type,
        version: header.version,
        checksum: u32::from_be_bytes(header.checksum),
        file_size: archive.source_len(),
        map_count,
        entry_names,
        required_plugins,
        missing_dependencies: Vec::new(),
    })
}

pub fn scan_myth2_plugins(game_dir: &Path, downloads_dir: Option<&Path>) -> Vec<Myth2PluginInfo> {
    let vfs = mandrake_common::game_vfs();
    let mut entries = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    let plugins_dir = game_dir.join("plugins");
    let mut installed_paths: Vec<PathBuf> = vfs
        .list_dir(&plugins_dir.to_string_lossy())
        .into_iter()
        .filter(|p| vfs.is_file(p))
        .map(PathBuf::from)
        .collect();
    installed_paths.sort();

    for path in installed_paths {
        let Some(p_name) = plugin_name(&path) else {
            continue;
        };
        if let Some(info) = inspect_myth2_file(path, p_name, PluginSource::Installed, false) {
            seen_names.insert(info.plugin_name.to_ascii_lowercase());
            seen_names.insert(info.file_name.to_ascii_lowercase());
            entries.push(info);
        }
    }

    if let Some(dl_dir) = downloads_dir {
        let mut dl_paths: Vec<PathBuf> = vfs
            .list_dir(&dl_dir.to_string_lossy())
            .into_iter()
            .filter(|p| vfs.is_file(p))
            .map(PathBuf::from)
            .filter(|p| p.extension().is_none_or(|e| e != "part"))
            .collect();
        dl_paths.sort();

        for path in dl_paths {
            let Some(p_name) = plugin_name(&path) else {
                continue;
            };
            let key = p_name.to_ascii_lowercase();
            if seen_names.contains(&key) {
                continue;
            }
            if let Some(info) = inspect_myth2_file(path, p_name, PluginSource::Downloaded, true) {
                seen_names.insert(key);
                seen_names.insert(info.file_name.to_ascii_lowercase());
                entries.push(info);
            }
        }
    }

    let available: HashSet<String> = entries
        .iter()
        .flat_map(|e| {
            [
                e.plugin_name.to_ascii_lowercase(),
                e.file_name.to_ascii_lowercase(),
            ]
        })
        .collect();

    for entry in &mut entries {
        entry.missing_dependencies = entry
            .required_plugins
            .iter()
            .filter(|dep| !available.contains(&dep.to_ascii_lowercase()))
            .cloned()
            .collect();
    }

    entries.sort_by(|a, b| {
        a.plugin_name
            .to_ascii_lowercase()
            .cmp(&b.plugin_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}

fn scan_tfl_enhancements_in_dir(
    plugins_dir: &Path,
    source: TflEnhancementSource,
    seen: &mut HashSet<String>,
    out: &mut Vec<TflEnhancementEntry>,
) {
    let vfs = mandrake_common::game_vfs();
    let mut paths: Vec<PathBuf> = vfs
        .list_dir(&plugins_dir.to_string_lossy())
        .into_iter()
        .filter(|p| vfs.is_file(p))
        .map(PathBuf::from)
        .collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(p_name) = plugin_name(&path) else {
            continue;
        };
        let key = p_name.to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        let Ok(mut reader) = vfs.open_reader(&path.to_string_lossy()) else {
            continue;
        };
        let Ok(header) = SBMonoHeader::read(&mut reader) else {
            continue;
        };
        if !has_monolith_signature(&header)
            || header.r#type != TYPE_ADDON
            || u32::from_be_bytes(header.checksum) == u32::MAX
        {
            continue;
        }
        if reader.seek(SeekFrom::Start(0)).is_err() {
            continue;
        }
        let Ok(archive) = TagArchive::from_reader(reader) else {
            continue;
        };
        let Some(kind) = classify_myth2_archive(&archive, &p_name) else {
            continue;
        };
        if !kind.is_enhancement() {
            continue;
        }
        let header = archive.header();
        seen.insert(key);
        out.push(TflEnhancementEntry {
            file_name,
            plugin_name: p_name,
            path,
            source,
            kind,
            version: header.version,
            checksum: u32::from_be_bytes(header.checksum),
            file_size: archive.source_len(),
        });
    }
}

pub fn scan_tfl_plugins(tfl_dir: &Path, myth2_dir: Option<&Path>) -> TflPluginCatalog {
    let vfs = mandrake_common::game_vfs();
    let tags_dir = tfl_dir.join("tags");
    let mut gor_files = Vec::new();

    for entry in vfs.list_dir(&tags_dir.to_string_lossy()) {
        if !vfs.is_file(&entry) {
            continue;
        }
        let path = PathBuf::from(&entry);
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gor"))
        {
            continue;
        }
        let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(mut reader) = vfs.open_reader(&entry) else {
            continue;
        };
        let file_size = reader.seek(SeekFrom::End(0)).unwrap_or(0);
        let Ok(Some((header, tags))) = read_gor_directory(&mut reader) else {
            continue;
        };
        if !header.holds_its_data(&tags) {
            continue;
        }
        let is_stock = TFL_STOCK_GOR_FILES
            .iter()
            .any(|stock| file_name.eq_ignore_ascii_case(stock));
        gor_files.push(TflGorEntry {
            file_name,
            path,
            archive_name: header.name,
            tag_count: tags.len(),
            file_size,
            is_stock,
        });
    }
    gor_files.sort_by(|a, b| {
        a.file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let local_loose_file_count = collect_loose_tag_files(&tfl_dir.join("tags").join("Local")).len();

    let mut enhancement_packs = Vec::new();
    let mut seen = HashSet::new();
    scan_tfl_enhancements_in_dir(
        &tfl_dir.join("plugins"),
        TflEnhancementSource::TflDir,
        &mut seen,
        &mut enhancement_packs,
    );
    if let Some(m2_dir) = myth2_dir
        && m2_dir != tfl_dir
    {
        scan_tfl_enhancements_in_dir(
            &m2_dir.join("plugins"),
            TflEnhancementSource::Myth2Fallback,
            &mut seen,
            &mut enhancement_packs,
        );
    }
    enhancement_packs.sort_by(|a, b| {
        a.plugin_name
            .to_ascii_lowercase()
            .cmp(&b.plugin_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });

    TflPluginCatalog {
        gor_files,
        local_loose_file_count,
        enhancement_packs,
    }
}

pub fn scan_m3_plugins(m3_dir: &Path) -> M3PluginCatalog {
    let vfs = mandrake_common::game_vfs();
    let plugins_dir = m3_dir.join("plugins");
    let mut paths: Vec<PathBuf> = vfs
        .list_dir(&plugins_dir.to_string_lossy())
        .into_iter()
        .filter(|p| vfs.is_file(p))
        .map(PathBuf::from)
        .collect();
    paths.sort();

    let mut ff_patch_path: Option<PathBuf> = None;
    let mut ballistic_plugin: Option<M3PluginCatalogEntry> = None;
    let mut plugins = Vec::new();

    for path in paths {
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
        {
            continue;
        }
        let Some(file_name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
        else {
            continue;
        };

        let Ok(mut reader) = vfs.open_reader(&path.to_string_lossy()) else {
            continue;
        };
        let file_size = reader.seek(SeekFrom::End(0)).unwrap_or(0);
        if reader.seek(SeekFrom::Start(0)).is_err() {
            continue;
        }
        let Ok(header) = SBMonoHeader::read(&mut reader) else {
            continue;
        };
        if !has_monolith_signature(&header) {
            continue;
        }

        if file_name.eq_ignore_ascii_case(M3_PATCH_ARCHIVE) {
            if file_name == M3_PATCH_ARCHIVE || ff_patch_path.is_none() {
                ff_patch_path = Some(path);
            }
            continue;
        }
        if header.r#type != TYPE_PLUGIN {
            continue;
        }

        let mut map_names = Vec::with_capacity(header.entry_tag_count as usize);
        let mut entries_ok = true;
        for _ in 0..header.entry_tag_count {
            match SBEntryTag::read(&mut reader) {
                Ok(entry) => map_names.push(entry_display_name(&entry)),
                Err(_) => {
                    entries_ok = false;
                    break;
                }
            }
        }
        if !entries_ok {
            continue;
        }

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name)
            .to_owned();
        let map_count = map_names.len();
        let entry = M3PluginCatalogEntry {
            file_name,
            stem,
            path,
            header_name: header.name_as_str().into_owned(),
            version: header.version,
            checksum: u32::from_be_bytes(header.checksum),
            file_size,
            map_count,
            map_names,
        };

        if entry.file_name.eq_ignore_ascii_case(M3_BALLISTIC_PLUGIN) {
            if ballistic_plugin.is_none() {
                ballistic_plugin = Some(entry);
            }
        } else {
            plugins.push(entry);
        }
    }

    plugins.sort_by(|a, b| {
        a.file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
            .then_with(|| a.path.cmp(&b.path))
    });

    let has_ff_patch = ff_patch_path.is_some();
    let has_ballistic_plugin = ballistic_plugin.is_some();
    let local_loose_tag_count = resolve_local_dir(m3_dir)
        .map(|dir| collect_loose_tag_files(&dir).len())
        .unwrap_or(0);

    M3PluginCatalog {
        has_ff_patch,
        ff_patch_path,
        has_ballistic_plugin,
        ballistic_plugin,
        plugins,
        local_loose_tag_count,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::header::{SBMonoHeader, SBTagHeader, encode_c_string};
    use crate::tfl::gor::GorHeader;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "mandrake-plugin-catalog-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct TestMonolith<'a> {
        file_type: i16,
        version: u16,
        header_name: &'a str,
        description: &'a str,
        checksum: u32,
        entries: &'a [(&'a [u8; 4], &'a str, &'a str)],
        tags: &'a [(&'a [u8; 4], &'a [u8; 4], &'a [u8])],
    }

    impl Default for TestMonolith<'_> {
        fn default() -> Self {
            Self {
                file_type: TYPE_PLUGIN,
                version: 0,
                header_name: "",
                description: "",
                checksum: 1,
                entries: &[],
                tags: &[],
            }
        }
    }

    fn write_monolith(path: &Path, spec: &TestMonolith<'_>) {
        let mut out = Vec::new();
        let data_offset = SBMonoHeader::SIZE
            + spec.entries.len() * SBEntryTag::SIZE
            + spec.tags.len() * SBTagHeader::SIZE;
        let total_size: usize =
            data_offset + spec.tags.iter().map(|(_, _, d)| d.len()).sum::<usize>();
        SBMonoHeader {
            r#type: spec.file_type,
            version: spec.version,
            name: encode_c_string(spec.header_name),
            description: encode_c_string(spec.description),
            entry_tag_count: spec.entries.len() as u16,
            tag_list_count: spec.tags.len() as u16,
            checksum: spec.checksum.to_be_bytes(),
            flags: 0,
            size: total_size as u32,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        }
        .write(&mut out)
        .unwrap();

        for (id, internal, display) in spec.entries {
            let shown = display.as_bytes();
            let mut display_name = [0u8; 32];
            let mut desc = [0u8; 32];
            for (i, &b) in shown.iter().enumerate() {
                if i < 32 {
                    display_name[i] = b;
                } else if i < 63 {
                    desc[i - 32] = b;
                }
            }
            SBEntryTag {
                tag_id: FourCC(**id),
                reserved1: [0; 12],
                internal_name: encode_c_string(internal),
                display_name,
                description: desc,
            }
            .write(&mut out)
            .unwrap();
        }

        let mut offset = data_offset;
        for (group, id, data) in spec.tags {
            SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("tag"),
                tag_type: FourCC(**group),
                tag_id: FourCC(**id),
                tag_data_offset: offset as i32,
                tag_data_size: data.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: -1,
                signature: SBTagHeader::SIGNATURE,
            }
            .write(&mut out)
            .unwrap();
            offset += data.len();
        }
        for (_, _, data) in spec.tags {
            out.extend_from_slice(data);
        }
        fs::write(path, out).unwrap();
    }

    fn write_gor(path: &Path, archive_name: &str, tags: &[(&[u8; 4], &[u8; 4], &[u8])]) {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for (group, id, data) in tags {
            let mut e = [0u8; 64];
            e[..4].copy_from_slice(&id[..]);
            e[0x20..0x24].copy_from_slice(&group[..]);
            e[0x24..0x28].copy_from_slice(&id[..]);
            e[0x2a..0x2c].copy_from_slice(&7u16.to_be_bytes());
            e[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            e[0x34..0x38].copy_from_slice(&(data.len() as u32).to_be_bytes());
            e[0x3c..0x40].copy_from_slice(b"myth");
            out.extend_from_slice(data);
            dir.extend_from_slice(&e);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&1u16.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let name_bytes = archive_name.as_bytes();
        let copy_len = name_bytes.len().min(31);
        out[4..4 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&dir);
        fs::write(path, out).unwrap();
    }

    #[test]
    fn myth2_catalog_classifies_all_kinds_and_dependencies() {
        let tmp = TempDir::new("myth2");
        let plugins_dir = tmp.0.join("plugins");
        let dl_dir = tmp.0.join("downloads");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&dl_dir).unwrap();

        write_monolith(
            &plugins_dir.join("Patch 1.5"),
            &TestMonolith {
                file_type: TYPE_PATCH,
                version: 5,
                header_name: "Patch 1.5",
                checksum: 0xa45c_5dba,
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Patch 1.5 Unity"),
            &TestMonolith {
                file_type: TYPE_PLUGIN,
                version: 1,
                header_name: "Patch 1.5 Unity",
                checksum: 0x1aad_b10d,
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Myth II Interface (800x600)"),
            &TestMonolith {
                file_type: TYPE_INTERFACE,
                header_name: "Interface",
                checksum: 0x1111,
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("bagrada metaserver"),
            &TestMonolith {
                file_type: TYPE_COMPONENT,
                header_name: "bagrada",
                checksum: 0,
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Magma - Detail Textures"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 10,
                header_name: "Detail",
                checksum: 0x2222,
                tags: &[(b"dmap", b"01dm", b"dm"), (b"dtex", b"01dt", b"dt")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Magma - HD Megapack"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 101,
                header_name: "HD",
                checksum: 0x3333,
                tags: &[(b"d256", b"wam2", b"hd")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Asmo's Competitive Formations"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 100,
                header_name: "Formations",
                checksum: 0x4444,
                tags: &[(b"form", b"info", b"fm")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Modern Camera Addon"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 100,
                header_name: "Camera",
                checksum: 0x5555,
                tags: &[(b"obpc", b"obpc", b"cm")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Misc Addon"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 50,
                header_name: "Misc",
                checksum: 0x6666,
                tags: &[(b"stli", b"misc", b"hi")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Base Tagset"),
            &TestMonolith {
                header_name: "Base Tagset",
                checksum: 0x7777,
                tags: &[(b"unit", b"wari", b"u")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Campaign Satisfied"),
            &TestMonolith {
                version: 4,
                header_name: "Campaign",
                description: "base tagset",
                checksum: 0x8888,
                entries: &[(b"m001", "01 map", "First Battle")],
                tags: &[(b"mesh", b"m001", b"m")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Campaign Missing Dep"),
            &TestMonolith {
                version: 4,
                header_name: "Broken Campaign",
                description: "Missing Tagset",
                checksum: 0x9999,
                entries: &[(b"m002", "02 map", "Second Battle")],
                tags: &[(b"mesh", b"m002", b"m")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Campaign With URL"),
            &TestMonolith {
                version: 4,
                header_name: "URL Campaign",
                description: "http://example.com/mod",
                checksum: 0xaaaa,
                entries: &[(b"m003", "03 map", "Third Battle")],
                tags: &[(b"mesh", b"m003", b"m")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("TSG Level-Pack v1.4"),
            &TestMonolith {
                version: 0xff05,
                header_name: "TSG",
                description: "http://www.flyingflip.com",
                checksum: 0xbbbb,
                entries: &[(b"sg00", "00 sg", "SG Map")],
                tags: &[(b"mesh", b"sg00", b"m")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins_dir.join("Corrupt Plugin"),
            &TestMonolith {
                header_name: "Corrupt",
                checksum: u32::MAX,
                ..Default::default()
            },
        );
        fs::write(plugins_dir.join("README.txt"), b"not a monolith").unwrap();

        write_monolith(
            &dl_dir.join("Downloaded Map"),
            &TestMonolith {
                version: 4,
                header_name: "DL Map",
                description: "Downloaded Tagset",
                checksum: 0xcccc,
                entries: &[(b"dl01", "01 dl", "Downloaded Arena")],
                tags: &[(b"mesh", b"dl01", b"m")],
                ..Default::default()
            },
        );
        write_monolith(
            &dl_dir.join("Downloaded Tagset"),
            &TestMonolith {
                header_name: "DL Tagset",
                checksum: 0xdddd,
                ..Default::default()
            },
        );
        write_monolith(
            &dl_dir.join("Base Tagset"),
            &TestMonolith {
                header_name: "Shadowed",
                checksum: 0xeeee,
                ..Default::default()
            },
        );
        write_monolith(
            &dl_dir.join("Partial.part"),
            &TestMonolith {
                header_name: "Partial",
                checksum: 0x1234,
                ..Default::default()
            },
        );
        write_monolith(
            &dl_dir.join("NonPluginAddon"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 10,
                header_name: "Ignored",
                checksum: 0x1235,
                tags: &[(b"dmap", b"01dm", b"dm")],
                ..Default::default()
            },
        );

        let catalog = scan_myth2_plugins(&tmp.0, Some(&dl_dir));
        let by_name = |name: &str| {
            catalog
                .iter()
                .find(|p| p.plugin_name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };

        assert_eq!(by_name("Patch 1.5").kind, Myth2PluginKind::RequiredPatch);
        assert!(by_name("Patch 1.5").kind.is_required_patch());
        assert_eq!(
            by_name("Patch 1.5 Unity").kind,
            Myth2PluginKind::TflUnityPatch
        );
        assert_eq!(
            by_name("Myth II Interface (800x600)").kind,
            Myth2PluginKind::Interface
        );
        assert_eq!(
            by_name("bagrada metaserver").kind,
            Myth2PluginKind::Metaserver
        );
        assert_eq!(
            by_name("Magma - Detail Textures").kind,
            Myth2PluginKind::EnhancementDetail
        );
        assert_eq!(
            by_name("Magma - HD Megapack").kind,
            Myth2PluginKind::EnhancementHdSprites
        );
        assert_eq!(
            by_name("Asmo's Competitive Formations").kind,
            Myth2PluginKind::AddonFormations
        );
        assert_eq!(
            by_name("Modern Camera Addon").kind,
            Myth2PluginKind::AddonCamera
        );
        assert_eq!(by_name("Misc Addon").kind, Myth2PluginKind::AddonOther);
        assert_eq!(by_name("Base Tagset").kind, Myth2PluginKind::Tagset);
        assert_eq!(by_name("Base Tagset").source, PluginSource::Installed);

        let sat = by_name("Campaign Satisfied");
        assert_eq!(sat.kind, Myth2PluginKind::MapsetOrCampaign);
        assert_eq!(sat.map_count, 1);
        assert_eq!(sat.entry_names, vec!["First Battle"]);
        assert_eq!(sat.required_plugins, vec!["base tagset"]);
        assert!(sat.missing_dependencies.is_empty());

        let missing = by_name("Campaign Missing Dep");
        assert_eq!(missing.required_plugins, vec!["Missing Tagset"]);
        assert_eq!(missing.missing_dependencies, vec!["Missing Tagset"]);

        let url = by_name("Campaign With URL");
        assert!(url.required_plugins.is_empty());
        assert!(url.missing_dependencies.is_empty());

        let tsg = by_name("TSG Level-Pack v1.4");
        assert_eq!(tsg.required_plugins, vec!["TSG Tagset v1.4"]);
        assert_eq!(tsg.missing_dependencies, vec!["TSG Tagset v1.4"]);

        let dl = by_name("Downloaded Map");
        assert_eq!(dl.source, PluginSource::Downloaded);
        assert_eq!(dl.kind, Myth2PluginKind::MapsetOrCampaign);
        assert_eq!(dl.required_plugins, vec!["Downloaded Tagset"]);
        assert!(dl.missing_dependencies.is_empty());

        assert!(catalog.iter().all(|p| p.plugin_name != "Corrupt Plugin"));
        assert!(catalog.iter().all(|p| p.plugin_name != "Partial.part"));
        assert!(catalog.iter().all(|p| p.plugin_name != "NonPluginAddon"));
        assert_eq!(
            catalog
                .iter()
                .filter(|p| p.plugin_name == "Base Tagset")
                .count(),
            1
        );
    }

    #[test]
    fn tfl_catalog_classifies_gors_local_and_enhancements() {
        let tmp = TempDir::new("tfl");
        let tfl_dir = tmp.0.join("tfl");
        let myth2_dir = tmp.0.join("myth2");
        fs::create_dir_all(tfl_dir.join("tags/Local/mesh")).unwrap();
        fs::create_dir_all(tfl_dir.join("plugins")).unwrap();
        fs::create_dir_all(myth2_dir.join("plugins")).unwrap();

        write_gor(
            &tfl_dir.join("tags/TAGS.GOR"),
            "public.gor",
            &[(b"mesh", b"01tl", b"data")],
        );
        write_gor(
            &tfl_dir.join("tags/custom_mod.gor"),
            "custom.gor",
            &[(b"mesh", b"c001", b"a"), (b"soun", b"s001", b"b")],
        );
        fs::write(tfl_dir.join("tags/Local/mesh/override1"), b"x").unwrap();
        fs::write(tfl_dir.join("tags/Local/mesh/.DS_Store"), b"ignore").unwrap();

        write_monolith(
            &tfl_dir.join("plugins/Shared Detail Pack"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 10,
                header_name: "TFL Detail",
                checksum: 0x1111,
                tags: &[(b"dmap", b"01tl", b"dm")],
                ..Default::default()
            },
        );
        write_monolith(
            &myth2_dir.join("plugins/Shared Detail Pack"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 10,
                header_name: "Myth2 Detail Shadowed",
                checksum: 0x2222,
                tags: &[(b"dmap", b"01tl", b"dm")],
                ..Default::default()
            },
        );
        write_monolith(
            &myth2_dir.join("plugins/Myth2 HD Pack"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 101,
                header_name: "HD",
                checksum: 0x3333,
                tags: &[(b"d256", b"wam2", b"hd")],
                ..Default::default()
            },
        );
        write_monolith(
            &myth2_dir.join("plugins/Myth2 Formations Only"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 100,
                header_name: "Formations",
                checksum: 0x4444,
                tags: &[(b"form", b"info", b"fm")],
                ..Default::default()
            },
        );

        let catalog = scan_tfl_plugins(&tfl_dir, Some(&myth2_dir));
        assert_eq!(catalog.gor_files.len(), 2);
        let custom = catalog
            .gor_files
            .iter()
            .find(|g| g.file_name == "custom_mod.gor")
            .unwrap();
        assert!(!custom.is_stock);
        assert_eq!(custom.tag_count, 2);
        assert!(custom.file_size > 0);
        let stock = catalog
            .gor_files
            .iter()
            .find(|g| g.file_name == "TAGS.GOR")
            .unwrap();
        assert!(stock.is_stock);
        assert_eq!(catalog.local_loose_file_count, 1);

        assert_eq!(catalog.enhancement_packs.len(), 2);
        let shared = catalog
            .enhancement_packs
            .iter()
            .find(|e| e.plugin_name == "Shared Detail Pack")
            .unwrap();
        assert_eq!(shared.source, TflEnhancementSource::TflDir);
        assert_eq!(shared.kind, Myth2PluginKind::EnhancementDetail);
        let fallback = catalog
            .enhancement_packs
            .iter()
            .find(|e| e.plugin_name == "Myth2 HD Pack")
            .unwrap();
        assert_eq!(fallback.source, TflEnhancementSource::Myth2Fallback);
        assert_eq!(fallback.kind, Myth2PluginKind::EnhancementHdSprites);
    }

    #[test]
    fn m3_catalog_reports_patch_ballistic_plugins_and_local() {
        let tmp = TempDir::new("m3");
        fs::create_dir_all(tmp.0.join("plugins")).unwrap();
        fs::create_dir_all(tmp.0.join("local/mesh")).unwrap();

        write_monolith(
            &tmp.0.join("plugins/ffPatch.tag"),
            &TestMonolith {
                file_type: TYPE_PATCH,
                version: 1,
                header_name: "ffPatch",
                checksum: 0x1111,
                ..Default::default()
            },
        );
        write_monolith(
            &tmp.0.join("plugins/ballistic.tag"),
            &TestMonolith {
                version: 1,
                header_name: "Ballistic",
                checksum: 0x2222,
                entries: &[(b"bal1", "01 bal", "Ballistic Arena")],
                ..Default::default()
            },
        );
        write_monolith(
            &tmp.0.join("plugins/WolfPack.tag"),
            &TestMonolith {
                version: 3,
                header_name: "Wolf Pack Header",
                checksum: 0x3333,
                entries: &[
                    (b"wp01", "01 wolf", "Wolf Valley"),
                    (b"wp02", "02 wolf", "Wolf Ridge"),
                ],
                ..Default::default()
            },
        );
        fs::write(tmp.0.join("local/mesh/m1"), b"loose").unwrap();
        fs::write(tmp.0.join("local/mesh/m2"), b"loose").unwrap();
        fs::write(tmp.0.join("local/mesh/Thumbs.db"), b"junk").unwrap();

        let catalog = scan_m3_plugins(&tmp.0);
        assert!(catalog.has_ff_patch);
        assert!(catalog.ff_patch_path.is_some());
        assert!(catalog.has_ballistic_plugin);
        let bal = catalog.ballistic_plugin.as_ref().unwrap();
        assert_eq!(bal.file_name, "ballistic.tag");
        assert_eq!(bal.map_names, vec!["Ballistic Arena"]);
        assert_eq!(catalog.plugins.len(), 1);
        let wp = &catalog.plugins[0];
        assert_eq!(wp.file_name, "WolfPack.tag");
        assert_eq!(wp.stem, "WolfPack");
        assert_eq!(wp.header_name, "Wolf Pack Header");
        assert_eq!(wp.version, 3);
        assert_eq!(wp.checksum, 0x3333);
        assert!(wp.file_size > 0);
        assert_eq!(wp.map_count, 2);
        assert_eq!(wp.map_names, vec!["Wolf Valley", "Wolf Ridge"]);
        assert_eq!(catalog.local_loose_tag_count, 2);
    }

    #[test]
    fn m3_catalog_reports_exact_file_sizes_and_case_insensitive_patch() {
        let tmp = TempDir::new("m3-single-open");
        let plugins = tmp.0.join("plugins");
        fs::create_dir_all(&plugins).unwrap();

        let patch_path = plugins.join("FFPATCH.TAG");
        write_monolith(
            &patch_path,
            &TestMonolith {
                file_type: TYPE_PATCH,
                version: 1,
                header_name: "ffPatch",
                checksum: 0x1111,
                ..Default::default()
            },
        );
        let mod_path = plugins.join("Arena.tag");
        write_monolith(
            &mod_path,
            &TestMonolith {
                version: 2,
                header_name: "Arena",
                checksum: 0x2222,
                entries: &[(b"ar01", "01 ar", "Arena Map")],
                tags: &[(b"mesh", b"ar01", b"payload-bytes")],
                ..Default::default()
            },
        );
        write_monolith(
            &plugins.join("NotAPlugin.tag"),
            &TestMonolith {
                file_type: TYPE_ADDON,
                version: 1,
                header_name: "Addon",
                checksum: 0x3333,
                ..Default::default()
            },
        );

        let expected_size = fs::metadata(&mod_path).unwrap().len();
        let catalog = scan_m3_plugins(&tmp.0);
        assert!(catalog.has_ff_patch);
        assert_eq!(catalog.ff_patch_path, Some(patch_path));
        assert_eq!(catalog.plugins.len(), 1);
        assert_eq!(catalog.plugins[0].file_size, expected_size);
        assert_eq!(catalog.plugins[0].map_names, vec!["Arena Map"]);
    }
}
