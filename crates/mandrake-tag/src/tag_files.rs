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

fn downloaded_plugin_heads() -> Vec<TagFileHead> {
    let Some(dir) = downloads_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<TagFileHead> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_none_or(|e| e != "part"))
        .filter_map(|path| {
            let name = plugin_name(&path)?;
            let mut f = std::fs::File::open(&path).ok()?;
            let header = SBMonoHeader::read(&mut f).ok()?;
            (header.r#type == TYPE_PLUGIN
                && (header.signature == SBMonoHeader::SIG_DNG2
                    || header.signature == SBMonoHeader::SIG_MTH2))
                .then_some(TagFileHead { path, name, header })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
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
    let name = path.file_name()?.as_encoded_bytes();
    let name = &name[..name.len().min(PLUGIN_NAME_MAX)];
    Some(match std::str::from_utf8(name) {
        Ok(ascii) if ascii.is_ascii() => ascii.to_owned(),
        _ => mandrake_common::mac_roman::decode(name),
    })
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
    let direct = parent.join(name);
    let direct_s = direct.to_string_lossy();
    if vfs.exists(&direct_s) && !vfs.is_file(&direct_s) {
        return Some(direct);
    }
    let mut matches: Vec<PathBuf> = vfs
        .list_dir(&parent.to_string_lossy())
        .into_iter()
        .filter(|entry| !vfs.is_file(entry))
        .map(PathBuf::from)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn resolve_child_file(
    vfs: &dyn mandrake_common::VirtualFileSystem,
    parent: &Path,
    name: &str,
) -> Option<PathBuf> {
    let direct = parent.join(name);
    if vfs.is_file(&direct.to_string_lossy()) {
        return Some(direct);
    }
    let mut matches: Vec<PathBuf> = vfs
        .list_dir(&parent.to_string_lossy())
        .into_iter()
        .filter(|entry| vfs.is_file(entry))
        .map(PathBuf::from)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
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
        if !vfs.is_file(&entry) || is_os_metadata_file(&entry) {
            continue;
        }
        let path = PathBuf::from(&entry);
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("part"))
        {
            continue;
        }
        let Ok(mut reader) = vfs.open_reader(&entry) else {
            continue;
        };
        let Ok(Some((header, file_len))) = crate::tfl::gor::read_gor_header(&mut reader) else {
            continue;
        };
        if !header.is_valid_external_plugin(file_len) {
            continue;
        }
        let Ok(Some((header, tags))) = crate::tfl::gor::read_gor_directory(&mut reader) else {
            continue;
        };
        if !header.holds_its_data(&tags) {
            continue;
        }
        let header_name = header.name.trim();
        let name = if !header_name.is_empty() {
            header_name.to_owned()
        } else {
            tfl_plugin_fallback_name(&path)
        };
        plugins.push(TflExternalPlugin {
            path,
            name,
            checksum: header.checksum,
            tag_count: tags.len(),
        });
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

        installed.retain(|f| f.name != "Patch 1.2");
        let files = order_engine_tag_files(&tag_file, &installed, &["Gone"], "x");
        assert_eq!(files.missing_plugins, ["Gone"]);
        assert_eq!(files.missing_patches, ["Patch 1.2"]);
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
}
