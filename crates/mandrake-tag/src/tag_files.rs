use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::header::SBMonoHeader;

static DOWNLOADS_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

pub fn set_downloads_dir(dir: Option<PathBuf>) {
    *DOWNLOADS_DIR.write().unwrap_or_else(|e| e.into_inner()) = dir;
}

pub fn downloads_dir() -> Option<PathBuf> {
    DOWNLOADS_DIR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn is_skipped_download_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("part") || e.eq_ignore_ascii_case("etag"))
}

fn downloaded_plugin_heads_in(dir: &Path) -> Vec<TagFileHead> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut out: Vec<TagFileHead> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && !is_skipped_download_ext(p))
            .filter_map(|path| {
                let name = plugin_name(&path)?;
                let mut file = std::fs::File::open(&path).ok()?;
                let h = SBMonoHeader::read(&mut file).ok()?;
                ((h.signature == SBMonoHeader::SIG_DNG2 || h.signature == SBMonoHeader::SIG_MTH2)
                    && h.r#type == TYPE_PLUGIN
                    && u32::from_be_bytes(h.checksum) != u32::MAX)
                    .then_some(TagFileHead {
                        path,
                        name,
                        header: h,
                    })
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        return out;
    }

    let mut out: Vec<TagFileHead> = list_dir(dir)
        .into_iter()
        .filter(|p| is_file(p) && !is_skipped_download_ext(p))
        .filter_map(|path| {
            let name = plugin_name(&path)?;
            let h = header(&path)?;
            (h.r#type == TYPE_PLUGIN && u32::from_be_bytes(h.checksum) != u32::MAX).then_some(
                TagFileHead {
                    path,
                    name,
                    header: h,
                },
            )
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn downloaded_plugin_heads() -> Vec<TagFileHead> {
    let Some(dir) = downloads_dir() else {
        return Vec::new();
    };
    downloaded_plugin_heads_in(&dir)
}

pub fn downloaded_plugins() -> Vec<PathBuf> {
    downloaded_plugin_heads()
        .into_iter()
        .map(|h| h.path)
        .collect()
}

pub const FOUNDATION_FILES: [&str; 3] = ["large install", "medium install", "small install"];

pub const REQUIRED_PATCHES: [&str; 5] = [
    "Patch 1.2",
    "Patch 1.3",
    "Patch 1.4",
    "Patch 1.5",
    "Patch 1.8 Interface",
];

pub const TFL_ONLY_PATCH: &str = "Patch 1.5 Unity";

pub const INTERNATIONAL_FILES: [&str; 2] =
    ["international small install", "international large install"];

pub const TYPE_PATCH: i16 = 2;
pub const TYPE_PLUGIN: i16 = 1;

pub const TYPE_INTERFACE: i16 = 5;
pub const TYPE_ADDON: i16 = crate::tagset::TYPE_6;
pub const INTERFACE_800X600: &str = "Myth II Interface (800x600)";

#[derive(Debug, Clone, Default)]
pub struct EngineTagFiles {
    pub paths: Vec<PathBuf>,
    pub missing_patches: Vec<String>,
    pub missing_plugins: Vec<String>,
}

impl EngineTagFiles {
    pub fn with_international(mut self, game_dir: &Path) -> Self {
        let intl: Vec<PathBuf> = international_files(game_dir)
            .into_iter()
            .filter(|p| !self.paths.contains(p))
            .collect();
        self.paths.splice(0..0, intl);
        self
    }

    pub fn complete(&self) -> bool {
        self.missing_patches.is_empty() && self.missing_plugins.is_empty()
    }

    pub fn missing_summary(&self) -> Option<String> {
        if self.complete() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.missing_patches.is_empty() {
            parts.push(format!("patches: {}", self.missing_patches.join(", ")));
        }
        if !self.missing_plugins.is_empty() {
            parts.push(format!("plugins: {}", self.missing_plugins.join(", ")));
        }
        Some(parts.join("; "))
    }
}

fn international_files(game_dir: &Path) -> Vec<PathBuf> {
    INTERNATIONAL_FILES
        .iter()
        .map(|n| game_dir.join("tags").join(n))
        .filter(|p| is_file(p))
        .collect()
}

fn is_file(path: &Path) -> bool {
    mandrake_common::game_vfs().is_file(&path.to_string_lossy())
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    mandrake_common::game_vfs()
        .list_dir(&dir.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

const PLUGIN_NAME_MAX: usize = 0x1f;

pub fn plugin_name(path: &Path) -> Option<String> {
    let raw = path.file_name()?.as_encoded_bytes();
    if let Ok(utf8) = std::str::from_utf8(raw) {
        return Some(utf8.chars().take(PLUGIN_NAME_MAX).collect());
    }
    let name = &raw[..raw.len().min(PLUGIN_NAME_MAX)];
    Some(mandrake_common::mac_roman::decode(name))
}

fn header(path: &Path) -> Option<SBMonoHeader> {
    let mut file = mandrake_common::game_vfs()
        .open_reader(&path.to_string_lossy())
        .ok()?;
    let h = SBMonoHeader::read(&mut file).ok()?;
    (h.signature == SBMonoHeader::SIG_DNG2 || h.signature == SBMonoHeader::SIG_MTH2).then_some(h)
}

fn resolve_metaserver<'a>(
    game_dir: &Path,
    metaserver: Option<&'a str>,
) -> std::borrow::Cow<'a, str> {
    match metaserver.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => std::borrow::Cow::Borrowed(name),
        None => std::borrow::Cow::Owned(crate::tagset::chosen_metaserver(game_dir)),
    }
}

pub fn engine_tag_files(game_dir: &Path, plugins: &[&str]) -> EngineTagFiles {
    engine_tag_files_with_metaserver(game_dir, plugins, None)
}

pub fn engine_tag_files_with_metaserver(
    game_dir: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
) -> EngineTagFiles {
    let tags = game_dir.join("tags");
    let chosen = resolve_metaserver(game_dir, metaserver);
    order_engine_tag_files(
        &|name| {
            let p = tags.join(name);
            is_file(&p).then_some(p)
        },
        &installed_files(game_dir),
        plugins,
        &chosen,
    )
}

pub fn order_engine_tag_files(
    tag_file: &dyn Fn(&str) -> Option<PathBuf>,
    installed: &[TagFileHead],
    plugins: &[&str],
    metaserver: &str,
) -> EngineTagFiles {
    order_tag_files_inner(tag_file, installed, plugins, metaserver, None)
}

fn order_tag_files_inner(
    tag_file: &dyn Fn(&str) -> Option<PathBuf>,
    installed: &[TagFileHead],
    plugins: &[&str],
    metaserver: &str,
    interface: Option<&str>,
) -> EngineTagFiles {
    let mut out = EngineTagFiles::default();
    out.paths.extend(
        INTERNATIONAL_FILES
            .iter()
            .chain(FOUNDATION_FILES.iter())
            .filter_map(|n| tag_file(n)),
    );
    let find = |name: &str, ty: i16| {
        installed
            .iter()
            .find(|f| f.header.r#type == ty && f.name == name)
    };
    for version in 2..=5 {
        out.paths.extend(
            installed
                .iter()
                .filter(|f| f.header.r#type == TYPE_PATCH && f.header.version == version)
                .map(|f| f.path.clone()),
        );
    }
    if let Some(f) = find(metaserver, crate::tagset::TYPE_COMPONENT).or_else(|| {
        installed.iter().find(|f| {
            f.header.r#type == crate::tagset::TYPE_COMPONENT
                && f.name.eq_ignore_ascii_case(metaserver)
        })
    }) {
        out.paths.push(f.path.clone());
    }
    if let Some(f) = find("Patch 1.8 Interface", TYPE_PATCH) {
        out.paths.push(f.path.clone());
    }
    if let Some(name) = interface {
        match installed
            .iter()
            .find(|f| f.header.r#type == TYPE_INTERFACE && f.name.eq_ignore_ascii_case(name))
        {
            Some(f) => out.paths.push(f.path.clone()),
            None => out.missing_plugins.push(name.to_string()),
        }
    }
    for name in plugins {
        match installed
            .iter()
            .find(|f| f.header.r#type == TYPE_PLUGIN && f.name.eq_ignore_ascii_case(name))
        {
            Some(f) => out.paths.push(f.path.clone()),
            None => out.missing_plugins.push(name.to_string()),
        }
    }
    out.missing_patches = REQUIRED_PATCHES
        .iter()
        .filter(|n| {
            installed
                .iter()
                .all(|f| f.header.r#type != TYPE_PATCH || f.name != **n)
        })
        .map(|n| n.to_string())
        .collect();
    out
}

#[derive(Debug, Clone)]
pub struct TagFileHead {
    pub path: PathBuf,
    pub name: String,
    pub header: SBMonoHeader,
}

impl TagFileHead {
    pub fn read(path: PathBuf, name: String, head: &[u8]) -> Option<Self> {
        let header = SBMonoHeader::read(&mut std::io::Cursor::new(head)).ok()?;
        (header.signature == SBMonoHeader::SIG_DNG2 || header.signature == SBMonoHeader::SIG_MTH2)
            .then_some(Self { path, name, header })
    }
}

fn installed_files(game_dir: &Path) -> Vec<TagFileHead> {
    let mut installed: Vec<TagFileHead> = list_dir(&game_dir.join("plugins"))
        .into_iter()
        .filter(|p| is_file(p))
        .filter_map(|path| {
            Some(TagFileHead {
                name: plugin_name(&path)?,
                header: header(&path)?,
                path,
            })
        })
        .collect();
    installed.sort_by(|a, b| a.path.cmp(&b.path));
    installed.extend(downloaded_plugin_heads());
    installed
}

pub fn interface_plugins(game_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = list_dir(&game_dir.join("plugins"))
        .into_iter()
        .filter(|p| is_file(p))
        .filter_map(|path| {
            let h = header(&path)?;
            (h.r#type == TYPE_INTERFACE).then(|| plugin_name(&path))?
        })
        .collect();
    names.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

pub fn metaserver_plugins(game_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = list_dir(&game_dir.join("plugins"))
        .into_iter()
        .filter(|p| is_file(p))
        .filter_map(|path| {
            let h = header(&path)?;
            (h.r#type == crate::tagset::TYPE_COMPONENT
                && u32::from_be_bytes(h.checksum) != u32::MAX)
                .then(|| plugin_name(&path))?
        })
        .collect();
    names.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

pub fn order_addon_tag_files(installed: &[TagFileHead]) -> Vec<PathBuf> {
    let mut addons: Vec<&TagFileHead> = installed
        .iter()
        .filter(|f| {
            f.header.r#type == TYPE_ADDON && u32::from_be_bytes(f.header.checksum) != u32::MAX
        })
        .collect();
    addons.sort_by(|a, b| {
        (a.header.version as i16)
            .cmp(&(b.header.version as i16))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });
    addons.into_iter().map(|f| f.path.clone()).collect()
}

pub fn addon_tag_files(game_dir: &Path) -> Vec<PathBuf> {
    let installed: Vec<TagFileHead> = list_dir(&game_dir.join("plugins"))
        .into_iter()
        .filter(|p| is_file(p))
        .filter_map(|path| {
            Some(TagFileHead {
                name: plugin_name(&path)?,
                header: header(&path)?,
                path,
            })
        })
        .collect();
    order_addon_tag_files(&installed)
}

pub fn find_addon_tag(
    game_dir: &Path,
    group: mandrake_common::FourCC,
    id: mandrake_common::FourCC,
) -> Option<(String, Vec<u8>)> {
    let vfs = mandrake_common::game_vfs();
    for path in addon_tag_files(game_dir).into_iter().rev() {
        let Ok(archive) = crate::archive::TagArchive::open(vfs, &path.to_string_lossy()) else {
            continue;
        };
        if let Some(entry) = archive.find_tag_by_id(group, id)
            && let Ok(data) = archive.get_tag_data(entry)
        {
            let name = plugin_name(&path).unwrap_or_default();
            return Some((name, data));
        }
    }
    None
}

fn is_local_ignored_file(path: &str) -> bool {
    if is_os_metadata_file(path) {
        return true;
    }
    let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.starts_with('.') || name == "Icon\r"
}

fn parse_m2_loose_tag(raw: &[u8]) -> Option<(crate::header::SBTagHeader, Vec<u8>)> {
    if raw.len() < crate::header::SBTagHeader::SIZE {
        return None;
    }
    let mut cursor = std::io::Cursor::new(&raw[..crate::header::SBTagHeader::SIZE]);
    let header = crate::header::SBTagHeader::read(&mut cursor).ok()?;
    if header.signature != crate::header::SBTagHeader::SIGNATURE
        || header.tag_data_offset != crate::header::SBTagHeader::SIZE as i32
        || header.owner_index != -1
        || header.tag_type_idx != 0
        || !(-1..=4).contains(&header.destination)
    {
        return None;
    }
    Some((header, raw[crate::header::SBTagHeader::SIZE..].to_vec()))
}

pub fn m2_local_loose_tag_count(game_dir: &Path) -> usize {
    m2_local_loose_tag_count_in_vfs(mandrake_common::game_vfs(), game_dir)
}

pub fn m2_local_loose_tag_count_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
) -> usize {
    resolve_child_dir(vfs, game_dir, "local")
        .map(|dir| {
            collect_loose_tag_files_in_vfs(vfs, &dir)
                .into_iter()
                .filter(|f| !is_local_ignored_file(f))
                .count()
        })
        .unwrap_or(0)
}

pub fn m2_local_archive(game_dir: &Path) -> Result<crate::TagArchive, mandrake_common::M2Error> {
    m2_local_archive_in_vfs(mandrake_common::game_vfs(), game_dir)
}

pub fn m2_local_archive_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
) -> Result<crate::TagArchive, mandrake_common::M2Error> {
    let files: Vec<String> = resolve_child_dir(vfs, game_dir, "local")
        .map(|dir| {
            collect_loose_tag_files_in_vfs(vfs, &dir)
                .into_iter()
                .filter(|f| !is_local_ignored_file(f))
                .collect()
        })
        .unwrap_or_default();
    let mut tags = Vec::with_capacity(files.len());
    for file in &files {
        let raw = match vfs.read_file(file) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("warning: skipping unreadable loose tag '{file}': {e}");
                continue;
            }
        };
        match parse_m2_loose_tag(&raw) {
            Some((header, data)) => tags.push(crate::archive_writer::MonolithTag { header, data }),
            None => {
                eprintln!("warning: skipping non-tag file in local directory '{file}'");
            }
        }
    }
    crate::TagArchive::from_monolith_tags("local", tags)
}

pub fn find_local_loose_tag(
    game_dir: &Path,
    group_folder: &str,
    group: mandrake_common::FourCC,
    id: mandrake_common::FourCC,
) -> Option<(String, Vec<u8>)> {
    find_local_loose_tag_in_vfs(
        mandrake_common::game_vfs(),
        game_dir,
        group_folder,
        group,
        id,
    )
}

pub fn find_local_loose_tag_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    group_folder: &str,
    group: mandrake_common::FourCC,
    id: mandrake_common::FourCC,
) -> Option<(String, Vec<u8>)> {
    let local_dir = resolve_child_dir(vfs, game_dir, "local")?;
    let group_dir = resolve_child_dir(vfs, &local_dir, group_folder)?;
    let mut files: Vec<String> = vfs
        .list_dir(&group_dir.to_string_lossy())
        .into_iter()
        .filter(|entry| vfs.is_file(entry) && !is_local_ignored_file(entry))
        .collect();
    files.sort();
    for entry in files.into_iter().rev() {
        let Ok(raw) = vfs.read_file(&entry) else {
            continue;
        };
        let Some((header, data)) = parse_m2_loose_tag(&raw) else {
            continue;
        };
        if header.tag_type != group || header.tag_id != id {
            continue;
        }
        let name = plugin_name(Path::new(&entry)).unwrap_or_default();
        return Some((name, data));
    }
    None
}

pub fn engine_interface_tag_files(game_dir: &Path, plugins: &[&str]) -> EngineTagFiles {
    engine_tag_files(game_dir, plugins).with_international(game_dir)
}

pub fn engine_interface_tag_files_with_plugin(
    game_dir: &Path,
    plugins: &[&str],
    interface: Option<&str>,
) -> EngineTagFiles {
    engine_interface_tag_files_with_options(game_dir, plugins, interface, None)
}

pub fn engine_interface_tag_files_with_options(
    game_dir: &Path,
    plugins: &[&str],
    interface: Option<&str>,
    metaserver: Option<&str>,
) -> EngineTagFiles {
    let tags = game_dir.join("tags");
    let chosen = resolve_metaserver(game_dir, metaserver);
    order_tag_files_inner(
        &|name| {
            let p = tags.join(name);
            is_file(&p).then_some(p)
        },
        &installed_files(game_dir),
        plugins,
        &chosen,
        interface,
    )
    .with_international(game_dir)
}

pub fn dialog_tag_files(game_dir: &Path, interface: Option<&str>) -> EngineTagFiles {
    dialog_tag_files_with_metaserver(game_dir, interface, None)
}

pub fn dialog_tag_files_with_metaserver(
    game_dir: &Path,
    interface: Option<&str>,
    metaserver: Option<&str>,
) -> EngineTagFiles {
    let tags = game_dir.join("tags");
    let chosen = resolve_metaserver(game_dir, metaserver);
    order_tag_files_inner(
        &|name| {
            let p = tags.join(name);
            is_file(&p).then_some(p)
        },
        &installed_files(game_dir),
        &[],
        &chosen,
        interface,
    )
}

pub struct TagLookup {
    archives: Vec<crate::archive::TagArchive>,
}

impl TagLookup {
    pub fn empty() -> Self {
        Self {
            archives: Vec::new(),
        }
    }

    pub fn open(files: &EngineTagFiles) -> Self {
        Self::open_paths(&files.paths)
    }

    pub fn open_paths(paths: &[PathBuf]) -> Self {
        let vfs = mandrake_common::game_vfs();
        Self {
            archives: paths
                .iter()
                .filter_map(|p| crate::archive::TagArchive::open(vfs, &p.to_string_lossy()).ok())
                .collect(),
        }
    }

    pub fn get(
        &self,
        group: mandrake_common::FourCC,
        id: mandrake_common::FourCC,
    ) -> Option<Vec<u8>> {
        self.archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(group, id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    }

    pub fn get_beside(
        &self,
        group: mandrake_common::FourCC,
        id: mandrake_common::FourCC,
        beside: (mandrake_common::FourCC, mandrake_common::FourCC),
    ) -> Option<Vec<u8>> {
        self.archives
            .iter()
            .rev()
            .find(|a| a.find_tag_by_id(beside.0, beside.1).is_some())
            .and_then(|a| {
                a.find_tag_by_id(group, id)
                    .and_then(|e| a.get_tag_data(e).ok())
            })
            .or_else(|| self.get(group, id))
    }

    pub fn len(&self) -> usize {
        self.archives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.archives.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflExternalPlugin {
    pub path: PathBuf,
    pub name: String,
    pub checksum: u32,
    pub tag_count: usize,
}

fn resolve_child_dir(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    parent: &Path,
    name: &str,
) -> Option<PathBuf> {
    // Scan list_dir before probing parent.join(name) so case-insensitive
    // filesystems preserve the existing on-disk directory casing.
    let mut matches = Vec::new();
    for entry in vfs.list_dir(&parent.to_string_lossy()) {
        let path = PathBuf::from(&entry);
        let Some(entry_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !entry_name.eq_ignore_ascii_case(name) || vfs.is_file(&entry) {
            continue;
        }
        if entry_name == name {
            return Some(path);
        }
        matches.push(path);
    }
    matches.sort();
    if let Some(found) = matches.into_iter().next() {
        return Some(found);
    }
    let direct = parent.join(name);
    let direct_s = direct.to_string_lossy();
    (vfs.exists(&direct_s) && !vfs.is_file(&direct_s)).then_some(direct)
}

fn resolve_child_file(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    parent: &Path,
    name: &str,
) -> Option<PathBuf> {
    // Scan list_dir before probing parent.join(name) so case-insensitive
    // filesystems preserve the existing on-disk file casing.
    let mut matches = Vec::new();
    for entry in vfs.list_dir(&parent.to_string_lossy()) {
        let path = PathBuf::from(&entry);
        let Some(entry_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !entry_name.eq_ignore_ascii_case(name) || !vfs.is_file(&entry) {
            continue;
        }
        if entry_name == name {
            return Some(path);
        }
        matches.push(path);
    }
    matches.sort();
    if let Some(found) = matches.into_iter().next() {
        return Some(found);
    }
    let direct = parent.join(name);
    vfs.is_file(&direct.to_string_lossy()).then_some(direct)
}

fn tfl_plugin_fallback_name(path: &Path) -> String {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gor"))
        && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        && !stem.is_empty()
    {
        return stem.to_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn read_tfl_external_plugin_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    path: &Path,
) -> Option<TflExternalPlugin> {
    let entry = path.to_string_lossy();
    if !vfs.is_file(&entry) || is_os_metadata_file(&entry) {
        return None;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("part"))
    {
        return None;
    }
    let mut reader = vfs.open_reader(&entry).ok()?;
    let (header, file_len) = crate::tfl::gor::read_gor_header(&mut reader).ok()??;
    if !header.is_valid_external_plugin(file_len) {
        return None;
    }
    let (header, tags) = crate::tfl::gor::read_gor_directory(&mut reader).ok()??;
    if !header.holds_its_data(&tags) {
        return None;
    }
    let header_name = header.name.trim();
    let name = if !header_name.is_empty() {
        header_name.to_owned()
    } else {
        tfl_plugin_fallback_name(path)
    };
    Some(TflExternalPlugin {
        path: path.to_path_buf(),
        name,
        checksum: header.checksum,
        tag_count: tags.len(),
    })
}

pub fn tfl_external_plugins(game_dir: &Path) -> Vec<TflExternalPlugin> {
    tfl_external_plugins_in_vfs(mandrake_common::game_vfs(), game_dir)
}

pub fn tfl_external_plugins_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
) -> Vec<TflExternalPlugin> {
    let Some(tags_dir) = resolve_child_dir(vfs, game_dir, "tags") else {
        return Vec::new();
    };
    let Some(plugins_dir) = resolve_child_dir(vfs, &tags_dir, "plugins") else {
        return Vec::new();
    };
    let mut plugins = Vec::new();
    for entry in vfs.list_dir(&plugins_dir.to_string_lossy()) {
        let path = PathBuf::from(&entry);
        if let Some(plugin) = read_tfl_external_plugin_in_vfs(vfs, &path) {
            plugins.push(plugin);
        }
    }
    plugins.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    plugins
}

pub fn find_tfl_external_plugin_by_checksum(
    game_dir: &Path,
    checksum: u32,
) -> Option<TflExternalPlugin> {
    find_tfl_external_plugin_by_checksum_in_vfs(mandrake_common::game_vfs(), game_dir, checksum)
}

pub fn find_tfl_external_plugin_by_checksum_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    checksum: u32,
) -> Option<TflExternalPlugin> {
    tfl_external_plugins_in_vfs(vfs, game_dir)
        .into_iter()
        .find(|plugin| plugin.checksum == checksum)
}

pub fn find_tfl_external_plugin_by_name(game_dir: &Path, name: &str) -> Option<TflExternalPlugin> {
    find_tfl_external_plugin_by_name_in_vfs(mandrake_common::game_vfs(), game_dir, name)
}

pub fn find_tfl_external_plugin_by_name_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    name: &str,
) -> Option<TflExternalPlugin> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let plugins = tfl_external_plugins_in_vfs(vfs, game_dir);
    if let Some(found) = plugins.iter().find(|p| {
        p.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
    }) {
        return Some(found.clone());
    }
    if let Some(found) = plugins.iter().find(|p| {
        p.path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(trimmed))
    }) {
        return Some(found.clone());
    }
    if let Some(found) = plugins
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(trimmed))
    {
        return Some(found.clone());
    }
    let candidate = Path::new(trimmed);
    if let Some(found) = plugins.iter().find(|p| p.path == candidate) {
        return Some(found.clone());
    }
    read_tfl_external_plugin_in_vfs(vfs, candidate)
}

fn read_tfl_gor_checksum(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    tags_dir: &Path,
    filename: &str,
) -> Result<u32, mandrake_common::M2Error> {
    let path = resolve_child_file(vfs, tags_dir, filename).ok_or_else(|| {
        mandrake_common::M2Error::TagParse(format!(
            "missing {} in {}",
            filename,
            tags_dir.display()
        ))
    })?;
    let mut reader = vfs.open_reader(&path.to_string_lossy())?;
    let (header, _) = crate::tfl::gor::read_gor_header(&mut reader)?.ok_or_else(|| {
        mandrake_common::M2Error::TagParse(format!("invalid .gor header in {}", path.display()))
    })?;
    Ok(header.checksum)
}

pub fn tfl_private_checksum(game_dir: &Path) -> Result<u32, mandrake_common::M2Error> {
    tfl_private_checksum_in_vfs(mandrake_common::game_vfs(), game_dir)
}

pub fn tfl_private_checksum_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
) -> Result<u32, mandrake_common::M2Error> {
    let tags_dir = resolve_child_dir(vfs, game_dir, "tags").ok_or_else(|| {
        mandrake_common::M2Error::TagParse(format!(
            "missing tags directory in {}",
            game_dir.display()
        ))
    })?;
    read_tfl_gor_checksum(vfs, &tags_dir, "PRIVATE.GOR")
}

pub fn tfl_data_checksums(
    game_dir: &Path,
    active_plugin_checksum: Option<u32>,
) -> Result<[u32; 2], mandrake_common::M2Error> {
    tfl_data_checksums_in_vfs(
        mandrake_common::game_vfs(),
        game_dir,
        active_plugin_checksum,
    )
}

pub fn tfl_data_checksums_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    active_plugin_checksum: Option<u32>,
) -> Result<[u32; 2], mandrake_common::M2Error> {
    let tags_dir = resolve_child_dir(vfs, game_dir, "tags").ok_or_else(|| {
        mandrake_common::M2Error::TagParse(format!(
            "missing tags directory in {}",
            game_dir.display()
        ))
    })?;
    let artsound = read_tfl_gor_checksum(vfs, &tags_dir, "ARTSOUND.GOR")?;
    let tags = read_tfl_gor_checksum(vfs, &tags_dir, "TAGS.GOR")?;
    let plugin = match active_plugin_checksum {
        Some(checksum) => checksum,
        None => read_tfl_gor_checksum(vfs, &tags_dir, "PRIVATE.GOR")?,
    };
    Ok([artsound ^ tags, plugin])
}

pub fn tfl_tag_files(game_dir: &Path) -> Vec<PathBuf> {
    tfl_tag_files_with_plugin(game_dir, None)
}

pub fn tfl_tag_files_with_plugin(game_dir: &Path, plugin_path: Option<&Path>) -> Vec<PathBuf> {
    tfl_tag_files_with_plugin_in_vfs(mandrake_common::game_vfs(), game_dir, plugin_path)
}

pub fn tfl_tag_files_with_plugin_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    plugin_path: Option<&Path>,
) -> Vec<PathBuf> {
    let dir = resolve_child_dir(vfs, game_dir, "tags").unwrap_or_else(|| game_dir.join("tags"));
    let mut gors: Vec<PathBuf> = vfs
        .list_dir(&dir.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| {
            let s = p.to_string_lossy();
            vfs.is_file(&s)
                && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gor"))
                && vfs
                    .open_reader(&s)
                    .ok()
                    .and_then(|mut f| crate::tfl::gor::read_gor_directory(&mut f).ok().flatten())
                    .is_some_and(|(h, tags)| h.holds_its_data(&tags))
        })
        .collect();
    gors.sort_by_key(|p| p.file_name().map(|n| n.to_ascii_lowercase()));
    if !gors.is_empty()
        && let Some(plugin) = plugin_path
    {
        gors.push(plugin.to_path_buf());
    }
    gors
}

fn is_os_metadata_file(path: &str) -> bool {
    let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == ".DS_Store"
        || name.starts_with("._")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
}

fn is_os_metadata_dir(path: &str) -> bool {
    let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    (name.starts_with('.') && name != ".256") || name == "__MACOSX"
}

pub(crate) fn collect_loose_tag_files(dir: &Path) -> Vec<String> {
    collect_loose_tag_files_in_vfs(mandrake_common::game_vfs(), dir)
}

pub(crate) fn collect_loose_tag_files_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    dir: &Path,
) -> Vec<String> {
    let is_dir = |p: &str| vfs.exists(p) && !vfs.is_file(p);
    let mut files = Vec::new();
    let dir_str = dir.to_string_lossy();
    if is_dir(&dir_str) {
        for group in vfs.list_dir(&dir_str) {
            if is_dir(&group) && !is_os_metadata_dir(&group) {
                files.extend(
                    vfs.list_dir(&group)
                        .into_iter()
                        .filter(|f| vfs.is_file(f) && !is_os_metadata_file(f)),
                );
            }
        }
    }
    files.sort();
    files
}

pub fn open_tfl_tags(game_dir: &Path) -> Result<crate::TagArchive, mandrake_common::M2Error> {
    open_tfl_tags_with_plugin(game_dir, None)
}

pub fn open_tfl_tags_with_plugin(
    game_dir: &Path,
    plugin_path: Option<&Path>,
) -> Result<crate::TagArchive, mandrake_common::M2Error> {
    open_tfl_tags_with_plugin_in_vfs(mandrake_common::game_vfs(), game_dir, plugin_path)
}

pub fn open_tfl_tags_with_plugin_in_vfs(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    game_dir: &Path,
    plugin_path: Option<&Path>,
) -> Result<crate::TagArchive, mandrake_common::M2Error> {
    let mut files = tfl_tag_files_with_plugin_in_vfs(vfs, game_dir, plugin_path).into_iter();
    let first = files.next().ok_or_else(|| {
        mandrake_common::M2Error::TagParse(format!("no .gor in {}", game_dir.display()))
    })?;
    let open = |p: &Path| crate::TagArchive::open(vfs, &p.to_string_lossy());
    let mut over = files.map(|p| open(&p)).collect::<Result<Vec<_>, _>>()?;
    let tags_dir =
        resolve_child_dir(vfs, game_dir, "tags").unwrap_or_else(|| game_dir.join("tags"));
    let local_dir =
        resolve_child_dir(vfs, &tags_dir, "Local").unwrap_or_else(|| tags_dir.join("Local"));
    over.push(crate::tfl::loose::loose_archive_in_vfs(vfs, &local_dir)?);
    Ok(open(&first)?.with_overrides(over))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_header(path: &Path, ty: i16, version: u16) {
        let mut b = vec![0u8; SBMonoHeader::SIZE];
        b[0..2].copy_from_slice(&ty.to_be_bytes());
        b[2..4].copy_from_slice(&version.to_be_bytes());
        b[124..128].copy_from_slice(b"mth2");
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn a_data_dir_without_the_tfl_only_patch_is_complete() {
        let dir = std::env::temp_dir().join(format!("mandrake-tag-demo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        for (name, version) in [
            ("Patch 1.2", 2),
            ("Patch 1.3", 3),
            ("Patch 1.4", 4),
            ("Patch 1.5", 5),
            ("Patch 1.8 Interface", 8),
        ] {
            write_header(&dir.join("plugins").join(name), TYPE_PATCH, version);
        }
        let f = engine_tag_files(&dir, &[]);
        assert!(f.complete(), "{f:?}");
        std::fs::remove_file(dir.join("plugins/Patch 1.3")).unwrap();
        let f = engine_tag_files(&dir, &[]);
        assert_eq!(f.missing_patches, ["Patch 1.3"]);
        write_header(&dir.join("plugins").join(TFL_ONLY_PATCH), TYPE_PLUGIN, 5);
        let f = engine_tag_files(&dir, &[]);
        assert!(f.paths.iter().all(|p| !p.ends_with(TFL_ONLY_PATCH)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn interface_plugins_discovery_and_ordering() {
        let dir =
            std::env::temp_dir().join(format!("mandrake-tag-iface-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::write(dir.join("tags/small install"), b"").unwrap();
        std::fs::write(dir.join("tags/international small install"), b"").unwrap();
        for (name, version) in [
            ("Patch 1.2", 2),
            ("Patch 1.3", 3),
            ("Patch 1.4", 4),
            ("Patch 1.5", 5),
            ("Patch 1.8 Interface", 8),
        ] {
            write_header(&dir.join("plugins").join(name), TYPE_PATCH, version);
        }
        write_header(&dir.join("plugins/Game Mod"), TYPE_PLUGIN, 1);
        write_header(&dir.join("plugins/zeta interface"), TYPE_INTERFACE, 0);
        write_header(&dir.join("plugins/Alpha Interface"), TYPE_INTERFACE, 0);
        let mut dng2_hdr = vec![0u8; SBMonoHeader::SIZE];
        dng2_hdr[0..2].copy_from_slice(&TYPE_INTERFACE.to_be_bytes());
        dng2_hdr[124..128].copy_from_slice(b"dng2");
        std::fs::write(dir.join("plugins/Expansive 1024"), dng2_hdr).unwrap();
        std::fs::write(dir.join("plugins/not-a-tagfile.txt"), b"hello").unwrap();

        assert_eq!(
            interface_plugins(&dir),
            vec!["Alpha Interface", "Expansive 1024", "zeta interface"]
        );

        let names = |f: &EngineTagFiles| -> Vec<String> {
            f.paths
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };

        let sim = engine_tag_files(&dir, &["Game Mod"]);
        assert!(sim.complete());
        assert!(!names(&sim).contains(&"Expansive 1024".to_string()));
        assert!(!names(&sim).contains(&"Alpha Interface".to_string()));
        assert_eq!(names(&sim).last().unwrap(), "Game Mod");

        let dlg = dialog_tag_files(&dir, Some("expansive 1024"));
        assert!(dlg.complete());
        assert_eq!(names(&dlg).last().unwrap(), "Expansive 1024");

        let hud =
            engine_interface_tag_files_with_plugin(&dir, &["Game Mod"], Some("expansive 1024"));
        assert!(hud.complete());
        let hud_names = names(&hud);
        let patch18 = hud_names
            .iter()
            .position(|n| n == "Patch 1.8 Interface")
            .unwrap();
        let iface = hud_names
            .iter()
            .position(|n| n == "Expansive 1024")
            .unwrap();
        let game_mod = hud_names.iter().position(|n| n == "Game Mod").unwrap();
        assert_eq!(iface, patch18 + 1);
        assert_eq!(game_mod, iface + 1);

        let missing =
            engine_interface_tag_files_with_plugin(&dir, &["Game Mod"], Some("No Such Interface"));
        assert_eq!(missing.missing_plugins, ["No Such Interface"]);
        assert_eq!(names(&missing).last().unwrap(), "Game Mod");

        let none = engine_interface_tag_files_with_plugin(&dir, &["Game Mod"], None);
        assert_eq!(
            names(&none),
            names(&engine_interface_tag_files(&dir, &["Game Mod"]))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn metaserver_plugins_and_override_ordering() {
        let dir =
            std::env::temp_dir().join(format!("mandrake-tag-metaserver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::write(dir.join("tags/small install"), b"").unwrap();
        for (name, version) in [
            ("Patch 1.2", 2),
            ("Patch 1.3", 3),
            ("Patch 1.4", 4),
            ("Patch 1.5", 5),
            ("Patch 1.8 Interface", 8),
        ] {
            write_header(&dir.join("plugins").join(name), TYPE_PATCH, version);
        }
        write_header(
            &dir.join("plugins/bagrada metaserver"),
            crate::tagset::TYPE_COMPONENT,
            0,
        );
        write_header(
            &dir.join("plugins/GateofStormsNet"),
            crate::tagset::TYPE_COMPONENT,
            0,
        );
        write_header(
            &dir.join("plugins/Alpha Meta"),
            crate::tagset::TYPE_COMPONENT,
            0,
        );
        let mut corrupt_meta = vec![0u8; SBMonoHeader::SIZE];
        corrupt_meta[0..2].copy_from_slice(&crate::tagset::TYPE_COMPONENT.to_be_bytes());
        corrupt_meta[104..108].copy_from_slice(&[0xff; 4]);
        corrupt_meta[124..128].copy_from_slice(b"mth2");
        std::fs::write(dir.join("plugins/Corrupt Meta"), corrupt_meta).unwrap();
        write_header(&dir.join("plugins/Game Mod"), TYPE_PLUGIN, 1);
        write_header(&dir.join("plugins/Custom UI"), TYPE_INTERFACE, 0);

        assert_eq!(
            metaserver_plugins(&dir),
            vec!["Alpha Meta", "bagrada metaserver", "GateofStormsNet"]
        );

        let names = |f: &EngineTagFiles| -> Vec<String> {
            f.paths
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };

        let default_eng = engine_tag_files_with_metaserver(&dir, &["Game Mod"], None);
        assert_eq!(
            names(&default_eng),
            names(&engine_tag_files(&dir, &["Game Mod"]))
        );
        assert!(names(&default_eng).contains(&"bagrada metaserver".to_owned()));
        assert!(!names(&default_eng).contains(&"GateofStormsNet".to_owned()));

        let override_eng =
            engine_tag_files_with_metaserver(&dir, &["Game Mod"], Some("gateofstormsnet"));
        let eng_names = names(&override_eng);
        let p15 = eng_names.iter().position(|n| n == "Patch 1.5").unwrap();
        let meta = eng_names
            .iter()
            .position(|n| n == "GateofStormsNet")
            .unwrap();
        let p18 = eng_names
            .iter()
            .position(|n| n == "Patch 1.8 Interface")
            .unwrap();
        let game_mod = eng_names.iter().position(|n| n == "Game Mod").unwrap();
        assert_eq!(meta, p15 + 1);
        assert_eq!(p18, meta + 1);
        assert_eq!(game_mod, p18 + 1);
        assert!(!eng_names.contains(&"bagrada metaserver".to_owned()));

        let override_dlg =
            dialog_tag_files_with_metaserver(&dir, Some("Custom UI"), Some("Alpha Meta"));
        let dlg_names = names(&override_dlg);
        let dlg_p15 = dlg_names.iter().position(|n| n == "Patch 1.5").unwrap();
        let dlg_meta = dlg_names.iter().position(|n| n == "Alpha Meta").unwrap();
        let dlg_p18 = dlg_names
            .iter()
            .position(|n| n == "Patch 1.8 Interface")
            .unwrap();
        let dlg_ui = dlg_names.iter().position(|n| n == "Custom UI").unwrap();
        assert_eq!(dlg_meta, dlg_p15 + 1);
        assert_eq!(dlg_p18, dlg_meta + 1);
        assert_eq!(dlg_ui, dlg_p18 + 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct CaseInsensitiveVfs {
        dirs: Vec<String>,
        files: Vec<String>,
        list_enabled: bool,
    }

    impl CaseInsensitiveVfs {
        fn norm(path: &str) -> String {
            path.replace('\\', "/").trim_end_matches('/').to_owned()
        }

        fn has_dir(&self, path: &str) -> bool {
            let key = Self::norm(path);
            self.dirs
                .iter()
                .any(|d| Self::norm(d).eq_ignore_ascii_case(&key))
        }

        fn has_file(&self, path: &str) -> bool {
            let key = Self::norm(path);
            self.files
                .iter()
                .any(|f| Self::norm(f).eq_ignore_ascii_case(&key))
        }
    }

    impl mandrake_common::VirtualFileSystem for CaseInsensitiveVfs {
        fn read_file(&self, path: &str) -> Result<Vec<u8>, mandrake_common::M2Error> {
            Err(mandrake_common::M2Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                path,
            )))
        }

        fn open_reader(
            &self,
            path: &str,
        ) -> Result<Box<dyn mandrake_common::SeekableRead + Send>, mandrake_common::M2Error>
        {
            Err(mandrake_common::M2Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                path,
            )))
        }

        fn exists(&self, path: &str) -> bool {
            self.has_dir(path) || self.has_file(path)
        }

        fn is_file(&self, path: &str) -> bool {
            self.has_file(path)
        }

        fn list_dir(&self, dir: &str) -> Vec<String> {
            if !self.list_enabled {
                return Vec::new();
            }
            let prefix = format!("{}/", Self::norm(dir));
            self.dirs
                .iter()
                .chain(self.files.iter())
                .filter_map(|entry| {
                    let entry_norm = Self::norm(entry);
                    if entry_norm.len() <= prefix.len()
                        || !entry_norm[..prefix.len()].eq_ignore_ascii_case(&prefix)
                    {
                        return None;
                    }
                    let rest = &entry_norm[prefix.len()..];
                    if rest.contains('/') {
                        return None;
                    }
                    Some(Path::new(dir).join(rest).to_string_lossy().into_owned())
                })
                .collect()
        }
    }

    #[test]
    fn resolve_child_dir_and_file_preserve_on_disk_casing_on_case_insensitive_vfs() {
        let vfs = CaseInsensitiveVfs {
            dirs: vec![
                "tfl/Tags".into(),
                "tfl/Tags/Plugins".into(),
                "both/Tags".into(),
                "both/tags".into(),
                "multi/Tags".into(),
                "multi/TAGS".into(),
                "onlydir/PRIVATE.GOR".into(),
            ],
            files: vec![
                "tfl/Tags/Private.gor".into(),
                "both/TAGS.GOR".into(),
                "both/tags.gor".into(),
                "multi/Tags.gor".into(),
                "multi/TAGS.GOR".into(),
                "onlyfile/tags".into(),
            ],
            list_enabled: true,
        };

        assert!(mandrake_common::VirtualFileSystem::exists(&vfs, "tfl/tags"));
        let tags_dir = resolve_child_dir(&vfs, Path::new("tfl"), "tags").unwrap();
        assert_eq!(tags_dir, Path::new("tfl").join("Tags"));
        let plugins_dir = resolve_child_dir(&vfs, &tags_dir, "plugins").unwrap();
        assert_eq!(plugins_dir, Path::new("tfl").join("Tags").join("Plugins"));

        assert_eq!(
            resolve_child_dir(&vfs, Path::new("both"), "tags"),
            Some(Path::new("both").join("tags"))
        );
        assert_eq!(
            resolve_child_dir(&vfs, Path::new("multi"), "tags"),
            Some(Path::new("multi").join("TAGS"))
        );
        assert_eq!(resolve_child_dir(&vfs, Path::new("onlyfile"), "tags"), None);
        assert_eq!(resolve_child_dir(&vfs, Path::new("missing"), "tags"), None);

        assert!(mandrake_common::VirtualFileSystem::is_file(
            &vfs,
            "tfl/Tags/PRIVATE.GOR"
        ));
        assert_eq!(
            resolve_child_file(&vfs, &tags_dir, "PRIVATE.GOR"),
            Some(Path::new("tfl").join("Tags").join("Private.gor"))
        );
        assert_eq!(
            resolve_child_file(&vfs, Path::new("both"), "tags.gor"),
            Some(Path::new("both").join("tags.gor"))
        );
        assert_eq!(
            resolve_child_file(&vfs, Path::new("multi"), "tags.gor"),
            Some(Path::new("multi").join("TAGS.GOR"))
        );
        assert_eq!(
            resolve_child_file(&vfs, Path::new("onlydir"), "PRIVATE.GOR"),
            None
        );
        assert_eq!(
            resolve_child_file(&vfs, Path::new("missing"), "PRIVATE.GOR"),
            None
        );

        let no_list_vfs = CaseInsensitiveVfs {
            dirs: vec!["tfl/tags".into()],
            files: vec!["tfl/tags/PRIVATE.GOR".into()],
            list_enabled: false,
        };
        let no_list_tags = Path::new("tfl").join("tags");
        assert_eq!(
            resolve_child_dir(&no_list_vfs, Path::new("tfl"), "tags"),
            Some(no_list_tags.clone())
        );
        assert_eq!(
            resolve_child_file(&no_list_vfs, &no_list_tags, "PRIVATE.GOR"),
            Some(no_list_tags.join("PRIVATE.GOR"))
        );
    }
}

#[cfg(test)]
mod order_tests {
    use super::*;

    fn head(name: &str, ty: i16, version: u16) -> TagFileHead {
        let header = SBMonoHeader {
            r#type: ty,
            version,
            name: [0; 32],
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let mut bytes = Vec::new();
        header.write(&mut bytes).unwrap();
        TagFileHead::read(format!("plugins/{name}").into(), name.into(), &bytes).unwrap()
    }

    #[test]
    fn order_over_names_and_headers() {
        let installed = [
            head("Patch 1.2", TYPE_PATCH, 2),
            head("Patch 1.3", TYPE_PATCH, 3),
            head("Patch 1.4", TYPE_PATCH, 4),
            head("Patch 1.5", TYPE_PATCH, 5),
            head("Patch 1.8 Interface", TYPE_PATCH, 8),
            head("bagrada metaserver", crate::tagset::TYPE_COMPONENT, 1),
            head("Chimera", TYPE_PLUGIN, 1),
            head("Unnamed", TYPE_PLUGIN, 1),
        ];
        let mut installed = installed.to_vec();
        installed.reverse();
        installed.sort_by(|a, b| a.path.cmp(&b.path));
        let tags = ["small install", "international small install"];
        let tag_file = |n: &str| {
            tags.contains(&n)
                .then(|| PathBuf::from(format!("tags/{n}")))
        };
        let files =
            order_engine_tag_files(&tag_file, &installed, &["chimera"], "bagrada metaserver");
        let got: Vec<String> = files
            .paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            got,
            [
                "tags/international small install",
                "tags/small install",
                "plugins/Patch 1.2",
                "plugins/Patch 1.3",
                "plugins/Patch 1.4",
                "plugins/Patch 1.5",
                "plugins/bagrada metaserver",
                "plugins/Patch 1.8 Interface",
                "plugins/Chimera",
            ]
        );
        assert!(files.complete());
        assert_eq!(files.missing_summary(), None);

        installed.retain(|f| f.name != "Patch 1.2");
        let files = order_engine_tag_files(&tag_file, &installed, &["Gone"], "x");
        assert_eq!(files.missing_plugins, ["Gone"]);
        assert_eq!(files.missing_patches, ["Patch 1.2"]);
        assert_eq!(
            files.missing_summary().as_deref(),
            Some("patches: Patch 1.2; plugins: Gone")
        );

        let patches_only = order_engine_tag_files(&tag_file, &installed, &[], "x");
        assert_eq!(
            patches_only.missing_summary().as_deref(),
            Some("patches: Patch 1.2")
        );
    }

    #[test]
    fn addon_tag_files_order_by_signed_version_then_name_and_skip_invalid_checksum() {
        let mut invalid = head("Corrupt Addon", TYPE_ADDON, 200);
        invalid.header.checksum = [0xff; 4];

        let installed = vec![
            head("Magma - HD Megapack 1of2", TYPE_ADDON, 101),
            head("Jon God's Casual Formations", TYPE_ADDON, 100),
            head("Asmo's Competitive Formations", TYPE_ADDON, 100),
            head("Patch Templates", TYPE_ADDON, 8),
            head("Might & Magic - Detail Textures", TYPE_ADDON, 0),
            head("Legacy Negative", TYPE_ADDON, (-1i16) as u16),
            head("Regular Mod", TYPE_PLUGIN, 100),
            head("Patch 1.5", TYPE_PATCH, 5),
            invalid,
        ];

        let got: Vec<String> = order_addon_tag_files(&installed)
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            got,
            [
                "plugins/Legacy Negative",
                "plugins/Might & Magic - Detail Textures",
                "plugins/Patch Templates",
                "plugins/Asmo's Competitive Formations",
                "plugins/Jon God's Casual Formations",
                "plugins/Magma - HD Megapack 1of2",
            ]
        );
    }

    fn write_type6_plugin(
        path: &Path,
        name: &str,
        version: u16,
        group: [u8; 4],
        id: [u8; 4],
        payload: &[u8],
    ) {
        let tag_offset = (SBMonoHeader::SIZE + crate::header::SBTagHeader::SIZE) as u32;
        let total_size = tag_offset + payload.len() as u32;
        let mono = SBMonoHeader {
            r#type: TYPE_ADDON,
            version,
            name: crate::header::encode_c_string::<32>(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: [0x12, 0x34, 0x56, 0x78],
            flags: 0,
            size: total_size,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tag = crate::header::SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: crate::header::encode_c_string::<32>("internal formations"),
            tag_type: mandrake_common::FourCC::new(group),
            tag_id: mandrake_common::FourCC::new(id),
            tag_data_offset: tag_offset as i32,
            tag_data_size: payload.len() as i32,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: crate::header::SBTagHeader::SIGNATURE,
        };
        let mut bytes = Vec::with_capacity(total_size as usize);
        mono.write(&mut bytes).unwrap();
        tag.write(&mut bytes).unwrap();
        bytes.extend_from_slice(payload);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn find_addon_tag_reads_highest_version_formation_and_obpc_tags() {
        let dir = std::env::temp_dir().join(format!("mandrake-tag-addons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();

        let low_form = [0x11u8; 40];
        let asmo_form: [u8; 40] = [
            0x00, 0x1e, 0x01, 0x33, 0x00, 0x08, 0x02, 0x66, 0x00, 0x08, 0x04, 0x00, 0x00, 0x1e,
            0x06, 0x00, 0x01, 0x00, 0x04, 0x00, 0x01, 0x80, 0x06, 0x00, 0x01, 0x9a, 0x40, 0x00,
            0x80, 0x00, 0x03, 0x00, 0x01, 0xcd, 0x01, 0xcd, 0x01, 0x9a, 0x00, 0x00,
        ];
        let obpc_data = [0x42u8; 256];

        write_type6_plugin(
            &dir.join("plugins/Patch Templates"),
            "Patch Templates",
            8,
            *b"form",
            *b"info",
            &low_form,
        );
        write_type6_plugin(
            &dir.join("plugins/Asmo's Competitive Formations"),
            "Asmo's Competitive Formations",
            100,
            *b"form",
            *b"info",
            &asmo_form,
        );
        write_type6_plugin(
            &dir.join("plugins/Modern Camera Addon"),
            "Modern Camera Addon",
            100,
            *b"obpc",
            *b"obpc",
            &obpc_data,
        );

        let fc = |s: &[u8; 4]| mandrake_common::FourCC::new(*s);
        assert_eq!(
            find_addon_tag(&dir, fc(b"form"), fc(b"info")),
            Some((
                "Asmo's Competitive Formations".to_owned(),
                asmo_form.to_vec()
            ))
        );
        assert_eq!(
            find_addon_tag(&dir, fc(b"obpc"), fc(b"obpc")),
            Some(("Modern Camera Addon".to_owned(), obpc_data.to_vec()))
        );
        assert_eq!(find_addon_tag(&dir, fc(b"mesh"), fc(b"00tm")), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugin_name_preserves_utf8_and_downloaded_plugin_heads_skips_part_and_etag() {
        let utf8_path = Path::new("plugins/Mazzarin\u{2019}s Demise");
        assert_eq!(
            plugin_name(utf8_path).as_deref(),
            Some("Mazzarin\u{2019}s Demise")
        );

        let dir =
            std::env::temp_dir().join(format!("mandrake-tag-dl-heads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mono = SBMonoHeader {
            r#type: TYPE_PLUGIN,
            version: 1,
            name: crate::header::encode_c_string::<32>("Downloaded Mod"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: 0x1357_9BDFu32.to_be_bytes(),
            flags: 0,
            size: SBMonoHeader::SIZE as u32,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let mut bytes = Vec::new();
        mono.write(&mut bytes).unwrap();
        std::fs::write(dir.join("Mazzarin\u{2019}s Demise"), &bytes).unwrap();
        std::fs::write(dir.join("Mazzarin\u{2019}s Demise.part"), &bytes).unwrap();
        std::fs::write(dir.join("Mazzarin\u{2019}s Demise.part.etag"), b"\"etag\"").unwrap();

        let heads = super::downloaded_plugin_heads_in(&dir);
        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].name, "Mazzarin\u{2019}s Demise");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_loose_tag(
        path: &Path,
        name: &str,
        group: [u8; 4],
        id: [u8; 4],
        owner_index: i8,
        payload: &[u8],
    ) {
        let tag = crate::header::SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: crate::header::encode_c_string::<32>(name),
            tag_type: mandrake_common::FourCC::new(group),
            tag_id: mandrake_common::FourCC::new(id),
            tag_data_offset: crate::header::SBTagHeader::SIZE as i32,
            tag_data_size: 0,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index,
            signature: crate::header::SBTagHeader::SIGNATURE,
        };
        let mut bytes = Vec::with_capacity(crate::header::SBTagHeader::SIZE + payload.len());
        tag.write(&mut bytes).unwrap();
        bytes.extend_from_slice(payload);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn find_local_loose_tag_reads_case_insensitive_folder_and_skips_stray_files() {
        let dir = std::env::temp_dir().join(format!("mandrake-local-form-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let form_dir = dir.join("Local/Formations");
        std::fs::create_dir_all(&form_dir).unwrap();

        let fc = |s: &[u8; 4]| mandrake_common::FourCC::new(*s);
        assert_eq!(
            find_local_loose_tag(&dir, "formations", fc(b"form"), fc(b"info")),
            None
        );

        std::fs::write(form_dir.join("readme.txt"), b"not a tag").unwrap();
        std::fs::write(form_dir.join("short"), [0u8; 16]).unwrap();
        std::fs::write(form_dir.join(".DS_Store"), b"junk").unwrap();
        std::fs::write(form_dir.join("Thumbs.db"), b"junk").unwrap();
        write_loose_tag(
            &form_dir.join("wrong_owner"),
            "wrong_owner",
            *b"form",
            *b"info",
            0,
            &[0x99u8; 40],
        );
        write_loose_tag(
            &form_dir.join("other_id"),
            "other_id",
            *b"form",
            *b"othr",
            -1,
            &[0x88u8; 40],
        );
        assert_eq!(
            find_local_loose_tag(&dir, "formations", fc(b"form"), fc(b"info")),
            None
        );

        let payload = [0x3cu8; 40];
        write_loose_tag(
            &form_dir.join("custom formations"),
            "internal formations",
            *b"form",
            *b"info",
            -1,
            &payload,
        );
        assert_eq!(
            find_local_loose_tag(&dir, "formations", fc(b"form"), fc(b"info")),
            Some(("custom formations".to_owned(), payload.to_vec()))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn m2_local_archive_in_vfs_reads_loose_tags_and_skips_stray_files() {
        let vfs = mandrake_common::MemoryVfs::new();
        let game_dir = Path::new("/myth2");

        let empty = m2_local_archive_in_vfs(&vfs, game_dir).expect("missing local/ is empty");
        assert_eq!(empty.tag_count(), 0);
        assert_eq!(m2_local_loose_tag_count_in_vfs(&vfs, game_dir), 0);

        let make_tag = |name: &str, group: [u8; 4], id: [u8; 4], owner: i8, payload: &[u8]| {
            let tag = crate::header::SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: crate::header::encode_c_string::<32>(name),
                tag_type: mandrake_common::FourCC::new(group),
                tag_id: mandrake_common::FourCC::new(id),
                tag_data_offset: crate::header::SBTagHeader::SIZE as i32,
                tag_data_size: payload.len() as i32,
                user_data: u32::MAX,
                version: 1,
                destination: 0,
                owner_index: owner,
                signature: crate::header::SBTagHeader::SIGNATURE,
            };
            let mut bytes = Vec::with_capacity(crate::header::SBTagHeader::SIZE + payload.len());
            tag.write(&mut bytes).unwrap();
            bytes.extend_from_slice(payload);
            bytes
        };

        vfs.insert(
            "/myth2/Local/meshes/my mesh",
            make_tag("my mesh", *b"mesh", *b"m001", -1, b"mesh-payload"),
        );
        vfs.insert(
            "/myth2/Local/monsters/my dwarf",
            make_tag("my dwarf", *b"mons", *b"dwrf", -1, b"dwarf-payload"),
        );
        vfs.insert("/myth2/Local/meshes/readme.txt", b"not a tag".to_vec());
        vfs.insert("/myth2/Local/meshes/.DS_Store", b"junk".to_vec());
        vfs.insert("/myth2/Local/meshes/Thumbs.db", b"junk".to_vec());
        vfs.insert(
            "/myth2/Local/meshes/bad_owner",
            make_tag("bad_owner", *b"mesh", *b"bad1", 0, b"nope"),
        );
        vfs.insert(
            "/myth2/Local/__MACOSX/ignored",
            make_tag("ignored", *b"text", *b"ign1", -1, b"nope"),
        );

        let archive = m2_local_archive_in_vfs(&vfs, game_dir).expect("open local archive");
        assert_eq!(archive.tag_count(), 2);

        let fc = |s: &[u8; 4]| mandrake_common::FourCC::new(*s);
        let mesh = archive
            .find_tag_by_id(fc(b"mesh"), fc(b"m001"))
            .expect("loose mesh present");
        assert_eq!(archive.get_tag_data(mesh).unwrap(), b"mesh-payload");

        let mons = archive
            .find_tag_by_id(fc(b"mons"), fc(b"dwrf"))
            .expect("loose monster present");
        assert_eq!(archive.get_tag_data(mons).unwrap(), b"dwarf-payload");
        assert!(archive.find_tag_by_id(fc(b"mesh"), fc(b"bad1")).is_none());
        assert!(archive.find_tag_by_id(fc(b"text"), fc(b"ign1")).is_none());
    }
}
