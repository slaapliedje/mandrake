//! TFL's loose tags: `tags/Local/<group>/<file>`, each a 64-byte `myth` header
//! ([`GorTagHeader`]) and then its payload at the header's offset (0x40).
//!
//! The 1.5 update puts its overrides here (meshes `63fx`/`64fx`/`65fx`, network and metaserver
//! interface tags), and the game writes its preferences, the installed-maps list and
//! `LAST RECORDING` here. `LOCAL.GOR` is the engine's index of this folder (`gor` module).

use std::path::Path;

use mandrake_common::{M2Error, VirtualFileSystem};

use crate::archive::TagArchive;
use crate::tag_files::collect_loose_tag_files_in_vfs;
use crate::tfl::gor::GorTagHeader;

/// One loose tag file: its header and payload. An error unless it is a `myth` tag whose
/// payload lies inside the file.
pub fn read_loose_tag(bytes: &[u8]) -> Result<(GorTagHeader, Vec<u8>), M2Error> {
    let header = GorTagHeader::parse(bytes)?;
    let start = header.offset as usize;
    let end = start.checked_add(header.size as usize).ok_or_else(|| {
        M2Error::TagParse(format!(
            "loose tag '{}': offset {} + size {} overflow",
            header.name, header.offset, header.size
        ))
    })?;
    let payload = bytes.get(start..end).ok_or_else(|| {
        M2Error::TagParse(format!(
            "loose tag '{}': data {start}..{end} outside a {}-byte file",
            header.name,
            bytes.len()
        ))
    })?;
    Ok((header, payload.to_vec()))
}

/// Every loose tag under `dir` (`tags/Local`), in one in-memory archive, in sorted path order.
/// Unreadable or non-`myth` stray files are skipped with a warning; a missing folder gives an empty archive.
pub fn loose_archive(dir: &Path) -> Result<TagArchive, M2Error> {
    loose_archive_in_vfs(mandrake_common::game_vfs(), dir)
}

pub fn loose_archive_in_vfs(
    vfs: &dyn VirtualFileSystem,
    dir: &Path,
) -> Result<TagArchive, M2Error> {
    let files = collect_loose_tag_files_in_vfs(vfs, dir);
    let mut tags = Vec::with_capacity(files.len());
    for file in &files {
        let raw = match vfs.read_file(file) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("warning: skipping unreadable loose tag '{file}': {e}");
                continue;
            }
        };
        match read_loose_tag(&raw) {
            Ok(tag) => tags.push(tag),
            Err(e) => {
                eprintln!("warning: skipping non-tag file in tags/Local '{file}': {e}");
            }
        }
    }
    Ok(TagArchive::from_tfl_tags("tags/Local", tags))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mandrake_common::FourCC;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "mandrake_tfl_loose_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_loose_tag(name: &str, group: FourCC, id: FourCC, payload: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; GorTagHeader::SIZE + payload.len()];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(31);
        buf[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
        buf[0x20..0x24].copy_from_slice(&group.0);
        buf[0x24..0x28].copy_from_slice(&id.0);
        buf[0x30..0x34].copy_from_slice(&(GorTagHeader::SIZE as u32).to_be_bytes());
        buf[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        buf[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
        buf[GorTagHeader::SIZE..].copy_from_slice(payload);
        buf
    }

    #[test]
    fn loose_archive_ignores_os_metadata_files_and_dirs() {
        let tmp = TempDir::new("ignore_metadata");
        let local_dir = tmp.0.join("tags/Local");
        let group_256 = local_dir.join(".256");
        fs::create_dir_all(&group_256).unwrap();

        let group = FourCC(*b".256");
        let id = FourCC(*b"tst1");
        let payload = b"collection payload";
        fs::write(
            group_256.join("valid_tag"),
            make_loose_tag("valid", group, id, payload),
        )
        .unwrap();

        for junk in [".DS_Store", "._bar", "Thumbs.db", "Desktop.ini"] {
            fs::write(group_256.join(junk), b"not a myth tag").unwrap();
        }

        for meta_dir in [".Spotlight-V100", ".Trashes", "__MACOSX"] {
            let dir = local_dir.join(meta_dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("junk"), b"not a myth tag").unwrap();
        }

        let archive = loose_archive(&local_dir).expect("loose_archive should ignore metadata");
        assert_eq!(archive.tag_count(), 1);
        let entry = archive
            .find_tag_by_id(group, id)
            .expect("valid tag in .256 should be loaded");
        assert_eq!(archive.get_tag_data(entry).unwrap(), payload);
    }

    #[test]
    fn loose_archive_skips_stray_non_tag_files() {
        let tmp = TempDir::new("stray_tag");
        let local_dir = tmp.0.join("tags/Local");
        let group_256 = local_dir.join(".256");
        fs::create_dir_all(&group_256).unwrap();
        fs::write(group_256.join("notes.txt"), b"not a myth tag").unwrap();
        fs::write(group_256.join("backup.bak"), b"stray backup").unwrap();

        let group = FourCC(*b".256");
        let id = FourCC(*b"ok01");
        let payload = b"good payload";
        fs::write(
            group_256.join("valid_tag"),
            make_loose_tag("valid", group, id, payload),
        )
        .unwrap();

        let archive = loose_archive(&local_dir).expect("stray files should be skipped cleanly");
        assert_eq!(archive.tag_count(), 1);
        let entry = archive
            .find_tag_by_id(group, id)
            .expect("valid tag should still load");
        assert_eq!(archive.get_tag_data(entry).unwrap(), payload);
    }
}
