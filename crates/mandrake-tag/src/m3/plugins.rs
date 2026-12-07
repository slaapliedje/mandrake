use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use mandrake_common::M2Error;

use crate::TagArchive;
use crate::archive_writer::MonolithTag;
use crate::header::{SBEntryTag, SBMonoHeader, SBTagHeader};
use crate::tag_files::{TYPE_PLUGIN, collect_loose_tag_files};

pub const M3_BASE_ARCHIVES: [&str; 4] = [
    "small_localized.tag",
    "large_localized.tag",
    "large.tag",
    "small.tag",
];

pub const M3_PATCH_ARCHIVE: &str = "ffPatch.tag";
pub const M3_BALLISTIC_PLUGIN: &str = "ballistic.tag";

#[derive(Debug, Clone)]
pub struct M3PluginInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub stem: String,
    pub header: SBMonoHeader,
    pub entry_tags: Vec<SBEntryTag>,
}

impl M3PluginInfo {
    pub fn matches_name(&self, name: &str) -> bool {
        self.file_name.eq_ignore_ascii_case(name) || self.stem.eq_ignore_ascii_case(name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct M3TagFiles {
    pub paths: Vec<PathBuf>,
    pub missing_plugins: Vec<String>,
}

impl M3TagFiles {
    pub fn complete(&self) -> bool {
        self.missing_plugins.is_empty()
    }
}

fn has_monolith_signature(header: &SBMonoHeader) -> bool {
    header.signature == SBMonoHeader::SIG_DNG2 || header.signature == SBMonoHeader::SIG_MTH2
}

pub(crate) fn is_dng2_archive(path: &Path) -> bool {
    let vfs = mandrake_common::game_vfs();
    let s = path.to_string_lossy();
    if !vfs.is_file(&s) {
        return false;
    }
    vfs.open_reader(&s)
        .ok()
        .and_then(|mut f| SBMonoHeader::read(&mut f).ok())
        .is_some_and(|h| has_monolith_signature(&h))
}

fn read_header_and_entry_tags(path: &Path) -> Result<(SBMonoHeader, Vec<SBEntryTag>), M2Error> {
    let vfs = mandrake_common::game_vfs();
    let mut reader = vfs.open_reader(&path.to_string_lossy())?;
    let header = SBMonoHeader::read(&mut reader)?;
    if !has_monolith_signature(&header) {
        return Err(M2Error::InvalidMagic {
            expected: "dng2 or mth2".to_string(),
            found: header.signature.to_string(),
        });
    }
    let mut entry_tags = Vec::with_capacity(header.entry_tag_count as usize);
    for _ in 0..header.entry_tag_count {
        entry_tags.push(SBEntryTag::read(&mut reader)?);
    }
    Ok((header, entry_tags))
}

pub fn m3_entry_tag_display_name(entry: &SBEntryTag) -> String {
    // Entry tags store long display names contiguously across display_name and description.
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&entry.display_name);
    buf.extend_from_slice(&entry.description);
    buf.truncate(63);
    mandrake_common::mac_roman::decode_c(&buf)
}

pub fn m3_read_entry_tags(path: &Path) -> Result<Vec<SBEntryTag>, M2Error> {
    let (_, entry_tags) = read_header_and_entry_tags(path)?;
    Ok(entry_tags)
}

pub fn m3_entry_tags(paths: &[PathBuf]) -> Vec<SBEntryTag> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths.iter().rev() {
        let Ok((_, entries)) = read_header_and_entry_tags(path) else {
            continue;
        };
        for entry in entries {
            if seen.insert(entry.tag_id) {
                out.push(entry);
            }
        }
    }
    out
}

pub(crate) fn find_patch_archive(game_dir: &Path) -> Option<PathBuf> {
    let exact = game_dir.join("plugins").join(M3_PATCH_ARCHIVE);
    if is_dng2_archive(&exact) {
        return Some(exact);
    }
    let vfs = mandrake_common::game_vfs();
    let plugins_dir = game_dir.join("plugins");
    let mut candidates: Vec<PathBuf> = vfs
        .list_dir(&plugins_dir.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(M3_PATCH_ARCHIVE))
                && is_dng2_archive(p)
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

fn discover_type1_plugins(game_dir: &Path, include_ballistic: bool) -> Vec<M3PluginInfo> {
    let vfs = mandrake_common::game_vfs();
    let plugins_dir = game_dir.join("plugins");
    let mut out = Vec::new();
    for entry in vfs.list_dir(&plugins_dir.to_string_lossy()) {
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
        if file_name.eq_ignore_ascii_case(M3_PATCH_ARCHIVE) {
            continue;
        }
        if !include_ballistic && file_name.eq_ignore_ascii_case(M3_BALLISTIC_PLUGIN) {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name)
            .to_owned();
        let Ok((header, entry_tags)) = read_header_and_entry_tags(&path) else {
            continue;
        };
        if header.r#type != TYPE_PLUGIN {
            continue;
        }
        out.push(M3PluginInfo {
            path,
            file_name,
            stem,
            header,
            entry_tags,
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

pub fn m3_installed_plugins(game_dir: &Path) -> Vec<M3PluginInfo> {
    discover_type1_plugins(game_dir, false)
}

pub fn m3_ballistic_plugin(game_dir: &Path) -> Option<M3PluginInfo> {
    discover_type1_plugins(game_dir, true)
        .into_iter()
        .find(|p| p.file_name.eq_ignore_ascii_case(M3_BALLISTIC_PLUGIN))
}

pub fn m3_tag_files(game_dir: &Path) -> Vec<PathBuf> {
    let tags = game_dir.join("tags");
    let mut paths: Vec<PathBuf> = M3_BASE_ARCHIVES
        .iter()
        .map(|name| tags.join(name))
        .filter(|p| is_dng2_archive(p))
        .collect();

    if let Some(patch) = find_patch_archive(game_dir) {
        paths.push(patch);
    }
    paths
}

pub fn m3_tag_files_with_plugins(game_dir: &Path, plugins: &[&str]) -> M3TagFiles {
    let mut out = M3TagFiles {
        paths: m3_tag_files(game_dir),
        missing_plugins: Vec::new(),
    };
    if plugins.is_empty() {
        return out;
    }
    let patch_stem = Path::new(M3_PATCH_ARCHIVE)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(M3_PATCH_ARCHIVE);
    let has_patch = find_patch_archive(game_dir).is_some();
    let available = discover_type1_plugins(game_dir, true);
    for &requested in plugins {
        if has_patch
            && (requested.eq_ignore_ascii_case(M3_PATCH_ARCHIVE)
                || requested.eq_ignore_ascii_case(patch_stem))
        {
            continue;
        }
        let found = available
            .iter()
            .find(|p| p.file_name.eq_ignore_ascii_case(requested))
            .or_else(|| {
                available
                    .iter()
                    .find(|p| p.stem.eq_ignore_ascii_case(requested))
            });
        match found {
            Some(plugin) => out.paths.push(plugin.path.clone()),
            None => out.missing_plugins.push(requested.to_owned()),
        }
    }
    out
}

pub fn read_loose_m3_tag(bytes: &[u8]) -> Result<(SBTagHeader, Vec<u8>), M2Error> {
    if bytes.len() < SBTagHeader::SIZE {
        return Err(M2Error::TagParse(format!(
            "loose tag too short: {} bytes",
            bytes.len()
        )));
    }
    let header = SBTagHeader::read(&mut Cursor::new(bytes))?;
    if header.signature != SBTagHeader::SIGNATURE {
        return Err(M2Error::TagParse(format!(
            "loose tag '{}': expected signature 'mth2', got '{}'",
            header.name_as_str(),
            header.signature
        )));
    }
    let size = usize::try_from(header.tag_data_size).map_err(|_| {
        M2Error::TagParse(format!(
            "loose tag '{}': negative data size {}",
            header.name_as_str(),
            header.tag_data_size
        ))
    })?;

    let start = if header.tag_data_offset >= SBTagHeader::SIZE as i32 {
        let declared = header.tag_data_offset as usize;
        if declared.checked_add(size).is_some_and(|e| e <= bytes.len()) {
            declared
        } else if SBTagHeader::SIZE
            .checked_add(size)
            .is_some_and(|e| e <= bytes.len())
        {
            // Extracted loose tags can retain their original monolith offset while storing payload right after the header.
            SBTagHeader::SIZE
        } else {
            return Err(M2Error::TagParse(format!(
                "loose tag '{}': data {}..+{} outside a {}-byte file",
                header.name_as_str(),
                declared,
                size,
                bytes.len()
            )));
        }
    } else if header.tag_data_offset == 0 {
        SBTagHeader::SIZE
    } else {
        return Err(M2Error::TagParse(format!(
            "loose tag '{}': invalid data offset {}",
            header.name_as_str(),
            header.tag_data_offset
        )));
    };

    let end = start.checked_add(size).ok_or_else(|| {
        M2Error::TagParse(format!(
            "loose tag '{}': offset {start} + size {size} overflow",
            header.name_as_str()
        ))
    })?;
    let payload = bytes.get(start..end).ok_or_else(|| {
        M2Error::TagParse(format!(
            "loose tag '{}': data {start}..{end} outside a {}-byte file",
            header.name_as_str(),
            bytes.len()
        ))
    })?;
    Ok((header, payload.to_vec()))
}

pub(crate) fn resolve_local_dir(game_dir: &Path) -> Option<PathBuf> {
    let vfs = mandrake_common::game_vfs();
    let is_dir = |p: &Path| {
        let s = p.to_string_lossy();
        vfs.exists(&s) && !vfs.is_file(&s)
    };
    let lower = game_dir.join("local");
    if is_dir(&lower) {
        return Some(lower);
    }
    let capitalized = game_dir.join("Local");
    if is_dir(&capitalized) {
        return Some(capitalized);
    }
    None
}

pub fn m3_local_archive(game_dir: &Path) -> Result<TagArchive, M2Error> {
    let files = resolve_local_dir(game_dir)
        .map(|dir| collect_loose_tag_files(&dir))
        .unwrap_or_default();
    let vfs = mandrake_common::game_vfs();
    let mut tags = Vec::with_capacity(files.len());
    for file in &files {
        let raw = match vfs.read_file(file) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("warning: skipping unreadable loose tag '{file}': {e}");
                continue;
            }
        };
        match read_loose_m3_tag(&raw) {
            Ok((header, data)) => tags.push(MonolithTag { header, data }),
            Err(e) => {
                eprintln!("warning: skipping non-tag file in local directory '{file}': {e}");
            }
        }
    }
    TagArchive::from_monolith_tags("local", tags)
}

pub fn open_m3_tag_files(
    game_dir: &Path,
    files: &M3TagFiles,
    include_local: bool,
) -> Result<TagArchive, M2Error> {
    let mut iter = files.paths.iter();
    let first = iter.next().ok_or_else(|| {
        M2Error::TagParse(format!(
            "no Myth III .tag archives found in {}",
            game_dir.display()
        ))
    })?;
    let vfs = mandrake_common::game_vfs();
    let open = |p: &Path| TagArchive::open(vfs, &p.to_string_lossy());
    let mut overrides = iter.map(|p| open(p)).collect::<Result<Vec<_>, _>>()?;
    if include_local {
        let local = m3_local_archive(game_dir)?;
        if local.tag_count() > 0 {
            overrides.push(local);
        }
    }
    Ok(open(first)?.with_overrides(overrides))
}

pub fn open_m3_tags_with_plugins(
    game_dir: &Path,
    plugins: &[&str],
    include_local: bool,
) -> Result<TagArchive, M2Error> {
    let files = m3_tag_files_with_plugins(game_dir, plugins);
    if !files.missing_plugins.is_empty() {
        return Err(M2Error::TagParse(format!(
            "Myth III plugin(s) not found: {}",
            files.missing_plugins.join(", ")
        )));
    }
    open_m3_tag_files(game_dir, &files, include_local)
}

pub fn open_m3_tags(game_dir: &Path) -> Result<TagArchive, M2Error> {
    open_m3_tags_with_plugins(game_dir, &[], false)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mandrake_common::FourCC;

    use super::*;
    use crate::archive_writer::write_monolith;
    use crate::header::encode_c_string;
    use crate::tag_files::TYPE_PATCH;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "mandrake_m3_plugins_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("tags")).expect("create tags dir");
            fs::create_dir_all(path.join("plugins")).expect("create plugins dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_tag(group: &[u8; 4], id: &[u8; 4], name: &str, data: &[u8]) -> MonolithTag {
        MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string(name),
                tag_type: FourCC::new(*group),
                tag_id: FourCC::new(*id),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: data.to_vec(),
        }
    }

    fn make_entry(id: &[u8; 4], internal: &str, display: &str) -> SBEntryTag {
        let mut display_name = [0u8; 32];
        let mut description = [0u8; 32];
        let bytes = display.as_bytes();
        let first = bytes.len().min(32);
        display_name[..first].copy_from_slice(&bytes[..first]);
        if bytes.len() > 32 {
            let rest = (bytes.len() - 32).min(31);
            description[..rest].copy_from_slice(&bytes[32..32 + rest]);
        }
        SBEntryTag {
            tag_id: FourCC::new(*id),
            reserved1: [0; 12],
            internal_name: encode_c_string(internal),
            display_name,
            description,
        }
    }

    fn write_archive(
        path: &Path,
        archive_type: i16,
        name: &str,
        entries: &[SBEntryTag],
        tags: &[MonolithTag],
    ) {
        let header = SBMonoHeader {
            r#type: archive_type,
            version: 0,
            name: encode_c_string(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let bytes = write_monolith(&header, entries, tags).expect("write monolith");
        fs::write(path, bytes).expect("write archive file");
    }

    fn make_loose_bytes(
        group: &[u8; 4],
        id: &[u8; 4],
        name: &str,
        data_offset: i32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC::new(*group),
            tag_id: FourCC::new(*id),
            tag_data_offset: data_offset,
            tag_data_size: payload.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        }
        .write(&mut out)
        .expect("write tag header");
        if data_offset > SBTagHeader::SIZE as i32 && (data_offset as usize) < 4096 {
            out.resize(data_offset as usize, 0);
        }
        out.extend_from_slice(payload);
        out
    }

    fn read_tag(archive: &TagArchive, group: &[u8; 4], id: &[u8; 4]) -> Vec<u8> {
        let entry = archive
            .find_tag_by_id(FourCC::new(*group), FourCC::new(*id))
            .expect("tag present");
        archive.get_tag_data(entry).expect("read tag")
    }

    #[test]
    fn plugin_precedence_case_insensitive_matching_and_missing_reporting() {
        let tmp = TempDir::new("precedence");
        write_archive(
            &tmp.0.join("tags/small_localized.tag"),
            3,
            "small_localized",
            &[],
            &[make_tag(b"text", b"t001", "shared", b"small_loc")],
        );
        write_archive(
            &tmp.0.join("tags/small.tag"),
            3,
            "small",
            &[],
            &[
                make_tag(b"text", b"t001", "shared", b"small"),
                make_tag(b"text", b"base", "only_base", b"base_only"),
            ],
        );
        write_archive(
            &tmp.0.join("plugins/ffPatch.tag"),
            TYPE_PATCH,
            "ffPatch",
            &[],
            &[make_tag(b"text", b"t001", "shared", b"patch")],
        );
        write_archive(
            &tmp.0.join("plugins/FirstMod.tag"),
            TYPE_PLUGIN,
            "FirstMod",
            &[make_entry(b"m001", "first", "First Map")],
            &[
                make_tag(b"text", b"t001", "shared", b"first"),
                make_tag(b"text", b"p001", "p1", b"from_first"),
            ],
        );
        write_archive(
            &tmp.0.join("plugins/SecondMod.tag"),
            TYPE_PLUGIN,
            "SecondMod",
            &[make_entry(
                b"m001",
                "second",
                "Second Map With A Long Name Exceeding Thirty Two Bytes",
            )],
            &[make_tag(b"text", b"t001", "shared", b"second")],
        );

        let files = m3_tag_files_with_plugins(&tmp.0, &["firstmod", "SECONDMOD.TAG", "NoSuchMod"]);
        assert!(!files.complete());
        assert_eq!(files.missing_plugins, vec!["NoSuchMod"]);
        let file_names: Vec<String> = files
            .paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            file_names,
            vec![
                "small_localized.tag",
                "small.tag",
                "ffPatch.tag",
                "FirstMod.tag",
                "SecondMod.tag",
            ]
        );

        let entries = m3_entry_tags(&files.paths);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            m3_entry_tag_display_name(&entries[0]),
            "Second Map With A Long Name Exceeding Thirty Two Bytes"
        );

        let err = open_m3_tags_with_plugins(&tmp.0, &["firstmod", "NoSuchMod"], false)
            .expect_err("missing plugin must error");
        assert!(err.to_string().contains("NoSuchMod"));

        let archive =
            open_m3_tags_with_plugins(&tmp.0, &["firstmod", "secondmod.tag"], false).unwrap();
        assert_eq!(read_tag(&archive, b"text", b"t001"), b"second");
        assert_eq!(read_tag(&archive, b"text", b"p001"), b"from_first");
        assert_eq!(read_tag(&archive, b"text", b"base"), b"base_only");

        let reverse = open_m3_tags_with_plugins(&tmp.0, &["secondmod", "firstmod"], false).unwrap();
        assert_eq!(read_tag(&reverse, b"text", b"t001"), b"first");
    }

    #[test]
    fn local_archive_skips_stray_non_tag_files() {
        let tmp = TempDir::new("stray_local");
        let text_dir = tmp.0.join("local/text");
        fs::create_dir_all(&text_dir).unwrap();
        fs::write(text_dir.join("notes.txt"), b"not an mth2 tag").unwrap();
        fs::write(text_dir.join("backup.bak"), b"stale backup").unwrap();
        fs::write(
            text_dir.join("valid_tag"),
            make_loose_bytes(b"text", b"ok01", "valid", 0x40, b"payload"),
        )
        .unwrap();

        let local = m3_local_archive(&tmp.0).expect("stray files should be skipped cleanly");
        assert_eq!(local.tag_count(), 1);
        assert_eq!(read_tag(&local, b"text", b"ok01"), b"payload");
    }
}
