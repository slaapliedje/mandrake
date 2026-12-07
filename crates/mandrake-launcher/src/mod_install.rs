use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mandrake_tag::archive::{ArchiveFormat, TagArchive};
use mandrake_tag::header::SBMonoHeader;
use mandrake_tag::m3::plugins::M3_PATCH_ARCHIVE;
use mandrake_tag::plugin_catalog::{Myth2PluginKind, TFL_STOCK_GOR_FILES, classify_myth2_archive};
use mandrake_tag::tag_files::{REQUIRED_PATCHES, TYPE_PATCH, TYPE_PLUGIN};
use mandrake_tag::tfl::Game;
use mandrake_tag::tfl::gor::read_gor_directory;

use crate::folders::game_short_label;
use crate::zip_extract::{
    ZipArchiveReader, is_windows_reserved_name, is_zip_magic, normalize_windows_name,
};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);
static INSTALL_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub struct GameInstallDirs<'a> {
    pub myth2: Option<&'a Path>,
    pub tfl: Option<&'a Path>,
    pub myth3: Option<&'a Path>,
}

impl<'a> GameInstallDirs<'a> {
    pub fn dir_for(self, game: Game) -> Option<&'a Path> {
        match game {
            Game::Myth2 => self.myth2,
            Game::Tfl => self.tfl,
            Game::Myth3 => self.myth3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModInstallKind {
    Myth2(Myth2PluginKind),
    TflEnhancement(Myth2PluginKind),
    TflGorArchive,
    Myth3Plugin,
    ProtectedPatch,
}

impl ModInstallKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth2(kind) | Self::TflEnhancement(kind) => kind.label(),
            Self::TflGorArchive => "TFL .gor Archive",
            Self::Myth3Plugin => "Myth III Plugin (.tag)",
            Self::ProtectedPatch => "Protected Patch",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallItemStatus {
    Ready,
    OverwriteExisting,
    Blocked(String),
}

impl InstallItemStatus {
    pub fn is_installable(&self) -> bool {
        matches!(self, Self::Ready | Self::OverwriteExisting)
    }
}

#[derive(Clone, Debug)]
pub struct StagedInstallItem {
    pub file_name: String,
    pub display_name: String,
    pub source_label: String,
    pub staged_path: PathBuf,
    pub file_size: u64,
    pub target_game: Game,
    pub kind: ModInstallKind,
    pub target_path: Option<PathBuf>,
    pub status: InstallItemStatus,
    pub selected: bool,
}

#[derive(Debug)]
struct StagingGuard {
    dir: PathBuf,
}

impl StagingGuard {
    fn create() -> io::Result<Self> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = staging_nonce(pid, seq);
            let dir = base.join(format!("mandrake-mod-stage-{pid}-{seq}-{nonce:016x}"));
            let mut builder = DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted attempts to create unique staging directory",
        ))
    }

    fn alloc_file_path(&self, index: usize, file_name: &str) -> PathBuf {
        let safe_name: String = file_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{index:04}_{safe_name}"))
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug)]
pub struct InstallPreviewModal {
    pub items: Vec<StagedInstallItem>,
    pub skipped_files: Vec<String>,
    pub errors: Vec<String>,
    _staging: Option<StagingGuard>,
}

#[derive(Clone, Debug, Default)]
pub struct InstallOutcome {
    pub installed: Vec<(Game, PathBuf)>,
    pub errors: Vec<String>,
}

impl InstallPreviewModal {
    pub fn inspect_sources(
        paths: &[PathBuf],
        active_game: Game,
        dirs: GameInstallDirs<'_>,
    ) -> Self {
        let mut items = Vec::new();
        let mut skipped_files = Vec::new();
        let mut errors = Vec::new();
        let mut staging: Option<StagingGuard> = None;
        let mut seen_targets: HashSet<(Game, String)> = HashSet::new();

        for path in paths {
            if !path.is_file() {
                errors.push(format!("Not a file: {}", path.display()));
                continue;
            }
            if is_zip_candidate(path) {
                inspect_zip_source(
                    path,
                    active_game,
                    dirs,
                    &mut staging,
                    &mut items,
                    &mut skipped_files,
                    &mut errors,
                    &mut seen_targets,
                );
            } else {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let source_label = file_name.clone();
                match inspect_single_file(
                    path,
                    &file_name,
                    source_label,
                    active_game,
                    dirs,
                    &mut seen_targets,
                ) {
                    Ok(Some(item)) => items.push(item),
                    Ok(None) => {
                        errors.push(format!(
                            "`{file_name}` is not a recognized Myth II monolith, TFL .gor, Myth III .tag, or .zip archive."
                        ));
                    }
                    Err(err) => errors.push(err),
                }
            }
        }

        Self {
            items,
            skipped_files,
            errors,
            _staging: staging,
        }
    }

    pub fn selected_installable_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.selected && item.status.is_installable())
            .count()
    }

    pub fn has_overwrites_selected(&self) -> bool {
        self.items.iter().any(|item| {
            item.selected && matches!(item.status, InstallItemStatus::OverwriteExisting)
        })
    }

    pub fn execute_install(&self) -> InstallOutcome {
        let mut outcome = InstallOutcome::default();
        for item in &self.items {
            if !item.selected || !item.status.is_installable() {
                continue;
            }
            let Some(target) = &item.target_path else {
                continue;
            };
            let target_file_name = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if is_protected_target_name(&item.file_name, item.target_game)
                || is_protected_target_name(&target_file_name, item.target_game)
            {
                outcome.errors.push(format!(
                    "Refused to overwrite protected file `{}`.",
                    item.file_name
                ));
                continue;
            }
            match atomic_copy_file(&item.staged_path, target) {
                Ok(()) => outcome.installed.push((item.target_game, target.clone())),
                Err(err) => outcome.errors.push(format!(
                    "Failed to install `{}` to {}: {err}",
                    item.file_name,
                    target.display()
                )),
            }
        }
        outcome
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_zip_source(
    zip_path: &Path,
    active_game: Game,
    dirs: GameInstallDirs<'_>,
    staging: &mut Option<StagingGuard>,
    items: &mut Vec<StagedInstallItem>,
    skipped_files: &mut Vec<String>,
    errors: &mut Vec<String>,
    seen_targets: &mut HashSet<(Game, String)>,
) {
    let zip_name = zip_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| zip_path.display().to_string());

    let mut archive = match ZipArchiveReader::open(zip_path) {
        Ok(reader) => reader,
        Err(err) => {
            errors.push(format!("{zip_name}: {err}"));
            return;
        }
    };

    let entry_count = archive.entries().len();
    let mut found_any_in_zip = false;

    for idx in 0..entry_count {
        let entry = archive.entries()[idx].clone();
        if should_skip_zip_entry_before_extract(&entry.file_name, entry.uncompressed_size) {
            skipped_files.push(format!("{zip_name} :: {}", entry.normalized_path));
            continue;
        }
        if staging.is_none() {
            match StagingGuard::create() {
                Ok(guard) => *staging = Some(guard),
                Err(err) => {
                    errors.push(format!("Cannot create temporary staging folder: {err}"));
                    return;
                }
            }
        }
        let guard = staging.as_ref().expect("staging initialized");
        let staged_file =
            guard.alloc_file_path(items.len() + skipped_files.len() + idx, &entry.file_name);
        let extract_result = (|| -> Result<(), String> {
            let mut out = File::create(&staged_file)
                .map_err(|e| format!("Failed creating staged file: {e}"))?;
            archive
                .extract_to_writer(idx, &mut out)
                .map_err(|e| e.to_string())?;
            Ok(())
        })();

        if let Err(err) = extract_result {
            let _ = fs::remove_file(&staged_file);
            errors.push(format!("{zip_name} :: {}: {err}", entry.normalized_path));
            continue;
        }

        let source_label = format!("{zip_name} :: {}", entry.normalized_path);
        match inspect_single_file(
            &staged_file,
            &entry.file_name,
            source_label,
            active_game,
            dirs,
            seen_targets,
        ) {
            Ok(Some(item)) => {
                found_any_in_zip = true;
                items.push(item);
            }
            Ok(None) => {
                let _ = fs::remove_file(&staged_file);
                skipped_files.push(format!("{zip_name} :: {}", entry.normalized_path));
            }
            Err(err) => {
                let _ = fs::remove_file(&staged_file);
                errors.push(format!("{zip_name} :: {}: {err}", entry.normalized_path));
            }
        }
    }

    if !found_any_in_zip && errors.is_empty() {
        errors.push(format!(
            "No installable Myth plugins were found inside `{zip_name}`."
        ));
    }
}

fn inspect_single_file(
    file_path: &Path,
    file_name: &str,
    source_label: String,
    active_game: Game,
    dirs: GameInstallDirs<'_>,
    seen_targets: &mut HashSet<(Game, String)>,
) -> Result<Option<StagedInstallItem>, String> {
    let mut file = File::open(file_path).map_err(|e| format!("Cannot read `{file_name}`: {e}"))?;
    let file_size = file.seek(SeekFrom::End(0)).unwrap_or(0);
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("Cannot seek `{file_name}`: {e}"))?;

    let is_gor_ext = Path::new(file_name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gor"));
    if is_gor_ext
        && let Ok(Some((gor_header, tags))) = read_gor_directory(&mut file)
        && gor_header.holds_its_data(&tags)
    {
        if is_tfl_stock_gor(file_name) {
            return Ok(Some(StagedInstallItem {
                file_name: file_name.to_owned(),
                display_name: if gor_header.name.is_empty() {
                    file_name.to_owned()
                } else {
                    gor_header.name
                },
                source_label,
                staged_path: file_path.to_path_buf(),
                file_size,
                target_game: Game::Tfl,
                kind: ModInstallKind::ProtectedPatch,
                target_path: dirs.tfl.map(|d| d.join("tags").join(file_name)),
                status: InstallItemStatus::Blocked(format!(
                    "Refused: `{file_name}` is a protected stock TFL archive."
                )),
                selected: false,
            }));
        }

        let target_dir = dirs.tfl.map(|d| d.join("tags"));
        let (target_path, status) =
            resolve_target_status(Game::Tfl, target_dir.as_deref(), file_name, seen_targets);
        let selected = status.is_installable();
        return Ok(Some(StagedInstallItem {
            file_name: file_name.to_owned(),
            display_name: if gor_header.name.is_empty() {
                file_name.to_owned()
            } else {
                gor_header.name
            },
            source_label,
            staged_path: file_path.to_path_buf(),
            file_size,
            target_game: Game::Tfl,
            kind: ModInstallKind::TflGorArchive,
            target_path,
            status,
            selected,
        }));
    }

    let _ = file.seek(SeekFrom::Start(0));
    let Ok(archive) = TagArchive::from_reader(Box::new(file)) else {
        return Ok(None);
    };
    if archive.format() != ArchiveFormat::Myth2Monolith {
        return Ok(None);
    }

    let header = archive.header();
    let header_name = header.name_as_str().trim().to_owned();
    let display_name = if header_name.is_empty() {
        file_name.to_owned()
    } else {
        header_name
    };

    let normalized_file_name = normalize_windows_name(file_name);
    if normalized_file_name.eq_ignore_ascii_case(M3_PATCH_ARCHIVE) {
        return Ok(Some(StagedInstallItem {
            file_name: file_name.to_owned(),
            display_name,
            source_label,
            staged_path: file_path.to_path_buf(),
            file_size,
            target_game: Game::Myth3,
            kind: ModInstallKind::ProtectedPatch,
            target_path: dirs.myth3.map(|d| d.join("plugins").join(file_name)),
            status: InstallItemStatus::Blocked(format!(
                "Refused: `{file_name}` is a protected Myth III patch."
            )),
            selected: false,
        }));
    }

    if header.r#type == TYPE_PATCH
        || is_myth2_required_patch_name(file_name)
        || is_myth2_required_patch_name(&display_name)
    {
        return Ok(Some(StagedInstallItem {
            file_name: file_name.to_owned(),
            display_name,
            source_label,
            staged_path: file_path.to_path_buf(),
            file_size,
            target_game: if file_name.to_ascii_lowercase().ends_with(".tag") {
                Game::Myth3
            } else {
                Game::Myth2
            },
            kind: ModInstallKind::ProtectedPatch,
            target_path: dirs.myth2.map(|d| d.join("plugins").join(file_name)),
            status: InstallItemStatus::Blocked(format!(
                "Refused: `{file_name}` is a protected required patch and cannot be overwritten."
            )),
            selected: false,
        }));
    }

    let is_tag_ext = Path::new(file_name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tag"));

    if is_tag_ext && header.r#type == TYPE_PLUGIN {
        let target_dir = dirs.myth3.map(|d| d.join("plugins"));
        let (target_path, status) =
            resolve_target_status(Game::Myth3, target_dir.as_deref(), file_name, seen_targets);
        let selected = status.is_installable();
        return Ok(Some(StagedInstallItem {
            file_name: file_name.to_owned(),
            display_name,
            source_label,
            staged_path: file_path.to_path_buf(),
            file_size,
            target_game: Game::Myth3,
            kind: ModInstallKind::Myth3Plugin,
            target_path,
            status,
            selected,
        }));
    }

    let Some(m2_kind) = classify_myth2_archive(&archive, &display_name) else {
        return Ok(None);
    };

    let (target_game, kind) = if m2_kind.is_enhancement() && active_game == Game::Tfl {
        (Game::Tfl, ModInstallKind::TflEnhancement(m2_kind))
    } else {
        (Game::Myth2, ModInstallKind::Myth2(m2_kind))
    };

    let target_dir = dirs.dir_for(target_game).map(|d| d.join("plugins"));
    let (target_path, status) =
        resolve_target_status(target_game, target_dir.as_deref(), file_name, seen_targets);
    let selected = status.is_installable();

    Ok(Some(StagedInstallItem {
        file_name: file_name.to_owned(),
        display_name,
        source_label,
        staged_path: file_path.to_path_buf(),
        file_size,
        target_game,
        kind,
        target_path,
        status,
        selected,
    }))
}

fn resolve_target_status(
    game: Game,
    target_dir: Option<&Path>,
    file_name: &str,
    seen_targets: &mut HashSet<(Game, String)>,
) -> (Option<PathBuf>, InstallItemStatus) {
    if is_unsafe_target_file_name(file_name) {
        return (
            None,
            InstallItemStatus::Blocked(format!(
                "Refused: `{file_name}` is not a safe cross-platform filename."
            )),
        );
    }

    let Some(dir) = target_dir else {
        return (
            None,
            InstallItemStatus::Blocked(format!(
                "Configure your {} data folder in Games & Folders first.",
                game_short_label(game)
            )),
        );
    };

    let key = (game, normalize_windows_name(file_name).to_ascii_lowercase());
    let default_path = dir.join(file_name);
    if !seen_targets.insert(key) {
        return (
            Some(default_path),
            InstallItemStatus::Blocked(format!(
                "Duplicate filename `{file_name}` in this install batch."
            )),
        );
    }

    let (target_path, status) = if let Some(ci_match) = existing_ci_match(dir, file_name) {
        (ci_match, InstallItemStatus::OverwriteExisting)
    } else if default_path.exists() {
        (default_path, InstallItemStatus::OverwriteExisting)
    } else {
        (default_path, InstallItemStatus::Ready)
    };
    (Some(target_path), status)
}

fn staging_nonce(pid: u32, seq: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.write_u32(pid);
    hasher.write_u64(seq);
    hasher.write_u128(nanos);
    hasher.finish()
}

fn should_skip_zip_entry_before_extract(file_name: &str, uncompressed_size: u64) -> bool {
    if uncompressed_size < SBMonoHeader::SIZE as u64 {
        return true;
    }
    let Some(ext) = Path::new(file_name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "txt"
            | "md"
            | "rtf"
            | "pdf"
            | "doc"
            | "docx"
            | "htm"
            | "html"
            | "css"
            | "js"
            | "xml"
            | "json"
            | "csv"
            | "log"
            | "ini"
            | "cfg"
            | "url"
            | "lnk"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "tga"
            | "tif"
            | "tiff"
            | "webp"
            | "ico"
            | "svg"
            | "psd"
            | "mp3"
            | "wav"
            | "ogg"
            | "flac"
            | "m4a"
            | "aac"
            | "wma"
            | "mp4"
            | "avi"
            | "mov"
            | "mkv"
            | "wmv"
            | "webm"
            | "exe"
            | "dll"
            | "msi"
            | "bat"
            | "cmd"
            | "sh"
            | "so"
            | "dylib"
            | "dmg"
            | "pkg"
            | "zip"
            | "rar"
            | "7z"
            | "gz"
            | "tar"
            | "bz2"
            | "xz"
            | "sit"
            | "hqx"
    )
}

fn is_unsafe_target_file_name(file_name: &str) -> bool {
    file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains(':')
        || file_name.contains('\0')
        || is_windows_reserved_name(file_name)
}

fn existing_ci_match(dir: &Path, file_name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut first_ci_match = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == file_name {
            return Some(entry.path());
        }
        if first_ci_match.is_none() && name_str.eq_ignore_ascii_case(file_name) {
            first_ci_match = Some(entry.path());
        }
    }
    first_ci_match
}

pub fn is_myth2_required_patch_name(name: &str) -> bool {
    let normalized = normalize_windows_name(name);
    REQUIRED_PATCHES
        .iter()
        .any(|patch| patch.eq_ignore_ascii_case(normalized))
}

pub fn is_tfl_stock_gor(name: &str) -> bool {
    let normalized = normalize_windows_name(name);
    TFL_STOCK_GOR_FILES
        .iter()
        .any(|stock| stock.eq_ignore_ascii_case(normalized))
}

pub fn is_protected_target_name(file_name: &str, target_game: Game) -> bool {
    if is_unsafe_target_file_name(file_name) {
        return true;
    }
    let normalized = normalize_windows_name(file_name);
    match target_game {
        Game::Myth2 => is_myth2_required_patch_name(normalized),
        Game::Tfl => is_tfl_stock_gor(normalized) || is_myth2_required_patch_name(normalized),
        Game::Myth3 => normalized.eq_ignore_ascii_case(M3_PATCH_ARCHIVE),
    }
}

fn is_zip_candidate(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        return true;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && is_zip_magic(&magic)
}

fn atomic_copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    let file_name = dst.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("target path has no file name: {}", dst.display()),
        )
    })?;
    let parent = dst.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }

    let pid = std::process::id();
    let (temp_path, mut temp_file) = loop {
        let seq = INSTALL_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".{pid}.{seq}.tmp"));
        let candidate = match parent {
            Some(dir) => dir.join(temp_name),
            None => PathBuf::from(temp_name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let copy_res = (|| -> io::Result<()> {
        let mut src_file = File::open(src)?;
        io::copy(&mut src_file, &mut temp_file)?;
        temp_file.sync_all()?;
        Ok(())
    })();
    drop(temp_file);

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, dst) {
        #[cfg(windows)]
        if dst.exists() {
            let _ = fs::remove_file(dst);
            if fs::rename(&temp_path, dst).is_ok() {
                return Ok(());
            }
        }
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use mandrake_common::FourCC;
    use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
    use mandrake_tag::tag_files::{TYPE_ADDON, TYPE_PATCH, TYPE_PLUGIN};
    use mandrake_tag::tfl::gor::GorHeader;

    use super::*;
    use crate::zip_extract::test_zip_builder::{ZipSpecEntry, build_zip};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "mandrake-mod-install-{label}-{}-{n}",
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

    fn build_monolith_bytes(
        file_type: i16,
        name: &str,
        with_entry: bool,
        tags: &[(&[u8; 4], &[u8; 4])],
    ) -> Vec<u8> {
        let entry_count = usize::from(with_entry);
        let data_offset =
            SBMonoHeader::SIZE + entry_count * SBEntryTag::SIZE + tags.len() * SBTagHeader::SIZE;
        let payload = b"data";
        let total_size = data_offset + tags.len() * payload.len();
        let mut out = Vec::new();
        SBMonoHeader {
            r#type: file_type,
            version: 1,
            name: encode_c_string(name),
            description: [0; 64],
            entry_tag_count: entry_count as u16,
            tag_list_count: tags.len() as u16,
            checksum: 0x1234_5678u32.to_be_bytes(),
            flags: 0,
            size: total_size as u32,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        }
        .write(&mut out)
        .unwrap();

        if with_entry {
            SBEntryTag {
                tag_id: FourCC(*b"01mp"),
                reserved1: [0; 12],
                internal_name: encode_c_string("01mp"),
                display_name: encode_c_string("Test Map"),
                description: [0; 32],
            }
            .write(&mut out)
            .unwrap();
        }

        let mut offset = data_offset;
        for (group, id) in tags {
            SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("tag"),
                tag_type: FourCC(**group),
                tag_id: FourCC(**id),
                tag_data_offset: offset as i32,
                tag_data_size: payload.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: -1,
                signature: SBTagHeader::SIGNATURE,
            }
            .write(&mut out)
            .unwrap();
            offset += payload.len();
        }
        for _ in tags {
            out.extend_from_slice(payload);
        }
        out
    }

    fn build_gor_bytes(archive_name: &str) -> Vec<u8> {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let payload = b"gor-data";
        let data_off = out.len() as u32;
        out.extend_from_slice(payload);
        let dir_off = out.len() as u32;

        let mut entry = [0u8; 64];
        entry[..4].copy_from_slice(b"00tm");
        entry[0x20..0x24].copy_from_slice(b"mesh");
        entry[0x24..0x28].copy_from_slice(b"00tm");
        entry[0x2a..0x2c].copy_from_slice(&7u16.to_be_bytes());
        entry[0x30..0x34].copy_from_slice(&data_off.to_be_bytes());
        entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        entry[0x3c..0x40].copy_from_slice(b"myth");

        out[0..2].copy_from_slice(&1u16.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let bytes = archive_name.as_bytes();
        let copy_len = bytes.len().min(31);
        out[4..4 + copy_len].copy_from_slice(&bytes[..copy_len]);
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&1u16.to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&entry);
        out
    }

    #[test]
    fn refuses_protected_myth2_patches_and_m3_ffpatch() {
        let tmp = TempDir::new("protected");
        let m2_dir = tmp.0.join("m2");
        let m3_dir = tmp.0.join("m3");
        let src = tmp.0.join("src");
        fs::create_dir_all(&src).unwrap();

        let p15 = src.join("Patch 1.5");
        fs::write(
            &p15,
            build_monolith_bytes(TYPE_PATCH, "Patch 1.5", false, &[]),
        )
        .unwrap();

        let disguised = src.join("Patch 1.8 Interface");
        fs::write(
            &disguised,
            build_monolith_bytes(TYPE_PLUGIN, "Patch 1.8 Interface", true, &[]),
        )
        .unwrap();

        let ff = src.join("ffPatch.tag");
        fs::write(
            &ff,
            build_monolith_bytes(TYPE_PLUGIN, "ffPatch", false, &[]),
        )
        .unwrap();

        let dirs = GameInstallDirs {
            myth2: Some(&m2_dir),
            tfl: None,
            myth3: Some(&m3_dir),
        };
        let modal = InstallPreviewModal::inspect_sources(&[p15, disguised, ff], Game::Myth2, dirs);
        assert_eq!(modal.items.len(), 3);
        for item in &modal.items {
            assert!(
                matches!(item.status, InstallItemStatus::Blocked(_)),
                "expected blocked for {}, got {:?}",
                item.file_name,
                item.status
            );
            assert!(!item.selected);
        }
        assert_eq!(modal.selected_installable_count(), 0);
        let outcome = modal.execute_install();
        assert!(outcome.installed.is_empty());
    }

    #[test]
    fn nested_zip_staging_classifies_targets_and_installs_atomically() {
        let tmp = TempDir::new("nested-zip");
        let m2_dir = tmp.0.join("myth2");
        let tfl_dir = tmp.0.join("tfl");
        let m3_dir = tmp.0.join("myth3");
        fs::create_dir_all(m2_dir.join("plugins")).unwrap();
        fs::create_dir_all(tfl_dir.join("tags")).unwrap();
        fs::create_dir_all(m3_dir.join("plugins")).unwrap();

        let existing = m2_dir.join("plugins").join("ExistingMod");
        fs::write(&existing, b"old-version").unwrap();

        let m2_campaign = build_monolith_bytes(TYPE_PLUGIN, "ExistingMod", true, &[]);
        let m2_detail = build_monolith_bytes(
            TYPE_ADDON,
            "DetailPack",
            false,
            &[(b"dmap", b"01dm"), (b"dtex", b"01dt")],
        );
        let m3_plugin = build_monolith_bytes(TYPE_PLUGIN, "WolfMod", true, &[]);
        let tfl_gor = build_gor_bytes("custom.gor");

        let zip_bytes = build_zip(&[
            ZipSpecEntry::stored("Bundle/README.txt", b"hello"),
            ZipSpecEntry::deflated("Bundle/Myth2/ExistingMod", &m2_campaign),
            ZipSpecEntry::deflated("Bundle/Myth2/DetailPack", &m2_detail),
            ZipSpecEntry::deflated("Bundle/Myth3/wolf_mod.tag", &m3_plugin),
            ZipSpecEntry::deflated("Bundle/TFL/CUSTOM.GOR", &tfl_gor),
        ]);
        let zip_path = tmp.0.join("mega_bundle.zip");
        fs::write(&zip_path, zip_bytes).unwrap();

        let dirs = GameInstallDirs {
            myth2: Some(&m2_dir),
            tfl: Some(&tfl_dir),
            myth3: Some(&m3_dir),
        };
        let modal = InstallPreviewModal::inspect_sources(&[zip_path], Game::Myth2, dirs);
        assert!(modal.errors.is_empty(), "errors: {:?}", modal.errors);
        assert_eq!(modal.skipped_files.len(), 1);
        assert_eq!(modal.items.len(), 4);
        assert_eq!(modal.selected_installable_count(), 4);
        assert!(modal.has_overwrites_selected());

        let by_name = |name: &str| {
            modal
                .items
                .iter()
                .find(|i| i.file_name == name)
                .unwrap_or_else(|| panic!("missing item {name}"))
        };
        assert_eq!(by_name("ExistingMod").target_game, Game::Myth2);
        assert_eq!(
            by_name("ExistingMod").status,
            InstallItemStatus::OverwriteExisting
        );
        assert_eq!(
            by_name("DetailPack").kind,
            ModInstallKind::Myth2(Myth2PluginKind::EnhancementDetail)
        );
        assert_eq!(by_name("wolf_mod.tag").target_game, Game::Myth3);
        assert_eq!(by_name("wolf_mod.tag").kind, ModInstallKind::Myth3Plugin);
        assert_eq!(by_name("CUSTOM.GOR").target_game, Game::Tfl);
        assert_eq!(by_name("CUSTOM.GOR").kind, ModInstallKind::TflGorArchive);
        assert_eq!(
            by_name("CUSTOM.GOR").target_path,
            Some(tfl_dir.join("tags").join("CUSTOM.GOR"))
        );

        let outcome = modal.execute_install();
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert_eq!(outcome.installed.len(), 4);
        assert_eq!(
            fs::read(m2_dir.join("plugins/ExistingMod")).unwrap(),
            m2_campaign
        );
        assert_eq!(
            fs::read(m2_dir.join("plugins/DetailPack")).unwrap(),
            m2_detail
        );
        assert_eq!(
            fs::read(m3_dir.join("plugins/wolf_mod.tag")).unwrap(),
            m3_plugin
        );
        assert_eq!(fs::read(tfl_dir.join("tags/CUSTOM.GOR")).unwrap(), tfl_gor);
    }

    #[test]
    fn tfl_context_routes_enhancement_pack_to_tfl_plugins_dir() {
        let tmp = TempDir::new("tfl-enhance");
        let m2_dir = tmp.0.join("myth2");
        let tfl_dir = tmp.0.join("tfl");
        fs::create_dir_all(&m2_dir).unwrap();
        fs::create_dir_all(&tfl_dir).unwrap();

        let pack_path = tmp.0.join("TFL Detail Pack");
        fs::write(
            &pack_path,
            build_monolith_bytes(TYPE_ADDON, "TFL Detail Pack", false, &[(b"dtex", b"01dt")]),
        )
        .unwrap();

        let dirs = GameInstallDirs {
            myth2: Some(&m2_dir),
            tfl: Some(&tfl_dir),
            myth3: None,
        };
        let modal = InstallPreviewModal::inspect_sources(&[pack_path], Game::Tfl, dirs);
        assert_eq!(modal.items.len(), 1);
        assert_eq!(modal.items[0].target_game, Game::Tfl);
        assert_eq!(
            modal.items[0].target_path,
            Some(tfl_dir.join("plugins").join("TFL Detail Pack"))
        );
    }

    #[test]
    fn case_insensitive_overwrite_replaces_existing_file_without_duplicate() {
        let tmp = TempDir::new("ci-overwrite");
        let m2_dir = tmp.0.join("myth2");
        let plugins_dir = m2_dir.join("plugins");
        fs::create_dir_all(&plugins_dir).unwrap();

        let existing = plugins_dir.join("ExistingMod");
        fs::write(&existing, b"old-payload").unwrap();

        let src_dir = tmp.0.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let incoming_bytes = build_monolith_bytes(TYPE_PLUGIN, "ExistingMod", true, &[]);
        let incoming = src_dir.join("existingmod");
        fs::write(&incoming, &incoming_bytes).unwrap();

        let dirs = GameInstallDirs {
            myth2: Some(&m2_dir),
            tfl: None,
            myth3: None,
        };
        let modal = InstallPreviewModal::inspect_sources(&[incoming], Game::Myth2, dirs);
        assert_eq!(modal.items.len(), 1);
        assert_eq!(modal.items[0].status, InstallItemStatus::OverwriteExisting);
        assert_eq!(modal.items[0].target_path, Some(existing.clone()));

        let outcome = modal.execute_install();
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert_eq!(outcome.installed.len(), 1);

        let dir_entries: Vec<String> = fs::read_dir(&plugins_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(dir_entries, vec!["ExistingMod"]);
        assert_eq!(fs::read(&existing).unwrap(), incoming_bytes);
    }

    #[test]
    fn staging_guard_creates_unique_private_directory() {
        let g1 = StagingGuard::create().expect("create first staging dir");
        let g2 = StagingGuard::create().expect("create second staging dir");
        assert_ne!(g1.dir, g2.dir);
        assert!(g1.dir.is_dir());
        assert!(g2.dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&g1.dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        let d1 = g1.dir.clone();
        drop(g1);
        assert!(!d1.exists());
    }

    #[test]
    fn protected_names_strip_trailing_dots_spaces_and_reject_reserved_devices() {
        assert!(is_protected_target_name("Patch 1.5.", Game::Myth2));
        assert!(is_protected_target_name("Patch 1.5  ", Game::Myth2));
        assert!(is_protected_target_name("Patch 1.5 . ", Game::Myth2));
        assert!(is_protected_target_name("ffPatch.tag.", Game::Myth3));
        assert!(is_protected_target_name("ffPatch.tag ", Game::Myth3));
        assert!(is_protected_target_name("TAGS.GOR.", Game::Tfl));
        assert!(is_protected_target_name("TAGS.GOR .", Game::Tfl));

        for reserved in ["CON", "NUL.tag", "AUX", "PRN.gor", "COM1", "LPT9.tag"] {
            assert!(
                is_protected_target_name(reserved, Game::Myth2),
                "expected {reserved} to be protected"
            );
            assert!(
                is_protected_target_name(reserved, Game::Myth3),
                "expected {reserved} to be protected"
            );
        }
        assert!(!is_protected_target_name("WolfMod.tag", Game::Myth3));
    }

    #[test]
    fn zip_skips_obvious_non_mod_entries_without_staging() {
        let tmp = TempDir::new("skip-non-mod");
        let m2_dir = tmp.0.join("myth2");
        fs::create_dir_all(m2_dir.join("plugins")).unwrap();

        let huge_image = vec![0xABu8; 4096];
        let m2_mod = build_monolith_bytes(TYPE_PLUGIN, "RealMod", true, &[]);
        let zip_bytes = build_zip(&[
            ZipSpecEntry::stored("Pack/screenshot.png", &huge_image),
            ZipSpecEntry::stored("Pack/readme.txt", b"tiny"),
            ZipSpecEntry::deflated("Pack/RealMod", &m2_mod),
        ]);
        let zip_path = tmp.0.join("pack.zip");
        fs::write(&zip_path, zip_bytes).unwrap();

        let dirs = GameInstallDirs {
            myth2: Some(&m2_dir),
            tfl: None,
            myth3: None,
        };
        let modal = InstallPreviewModal::inspect_sources(&[zip_path], Game::Myth2, dirs);
        assert!(modal.errors.is_empty(), "errors: {:?}", modal.errors);
        assert_eq!(modal.items.len(), 1);
        assert_eq!(modal.items[0].file_name, "RealMod");
        assert_eq!(modal.skipped_files.len(), 2);
    }
}
