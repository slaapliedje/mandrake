use std::path::{Path, PathBuf};

use crate::header::SBMonoHeader;
use crate::tfl::gor::read_gor_directory;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderValidation {
    Valid { label: &'static str },
    Unconfigured,
    Invalid { hint: String },
}

impl FolderValidation {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Game {
    Myth2,
    Tfl,
    Myth3,
}

impl Game {
    pub fn detect(game_dir: &Path) -> Option<Self> {
        if crate::m3::is_m3_data_dir(game_dir) {
            return Some(Self::Myth3);
        }
        let vfs = mandrake_common::game_vfs();
        let tags = game_dir.join("tags");
        let tags = tags.to_string_lossy();
        if !vfs.exists(&tags) || vfs.is_file(&tags) {
            return None;
        }
        let files: Vec<_> = vfs
            .list_dir(&tags)
            .into_iter()
            .filter(|p| vfs.is_file(p))
            .collect();
        let is_myth2 = |p: &str| {
            vfs.open_reader(p)
                .ok()
                .and_then(|mut f| SBMonoHeader::read(&mut f).ok())
                .is_some_and(|h| {
                    h.signature == SBMonoHeader::SIG_MTH2 || h.signature == SBMonoHeader::SIG_DNG2
                })
        };
        let is_gor = |p: &str| {
            Path::new(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("gor"))
                && vfs
                    .open_reader(p)
                    .ok()
                    .and_then(|mut f| read_gor_directory(&mut f).ok().flatten())
                    .is_some()
        };
        if files.iter().any(|p| is_myth2(p)) {
            Some(Self::Myth2)
        } else if files.iter().any(|p| is_gor(p)) {
            Some(Self::Tfl)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Myth2 => "myth2",
            Self::Tfl => "tfl",
            Self::Myth3 => "myth3",
        }
    }

    pub fn normalize_game_dir(self, picked: &Path) -> PathBuf {
        match self {
            Self::Myth2 => {
                if picked.join("tags").join("small install").is_file()
                    || Self::detect(picked) == Some(Self::Myth2)
                {
                    return picked.to_path_buf();
                }
                if let Some(parent) = picked.parent()
                    && (picked.join("small install").is_file()
                        || Self::detect(parent) == Some(Self::Myth2))
                {
                    return parent.to_path_buf();
                }
                picked.to_path_buf()
            }
            Self::Tfl => {
                if Self::detect(picked) == Some(Self::Tfl) {
                    return picked.to_path_buf();
                }
                if let Some(parent) = picked.parent()
                    && Self::detect(parent) == Some(Self::Tfl)
                {
                    return parent.to_path_buf();
                }
                picked.to_path_buf()
            }
            Self::Myth3 => {
                if Self::detect(picked) == Some(Self::Myth3)
                    || picked.join("tags").join("small.tag").is_file()
                {
                    return picked.to_path_buf();
                }
                if let Some(parent) = picked.parent()
                    && (Self::detect(parent) == Some(Self::Myth3)
                        || picked.join("small.tag").is_file())
                {
                    return parent.to_path_buf();
                }
                picked.to_path_buf()
            }
        }
    }

    pub fn validate_game_dir(self, dir: Option<&Path>) -> FolderValidation {
        let Some(dir) = dir.filter(|p| !p.as_os_str().is_empty()) else {
            return FolderValidation::Unconfigured;
        };
        if !dir.is_dir() {
            return FolderValidation::Invalid {
                hint: "Folder does not exist".to_owned(),
            };
        }
        let tags_dir = dir.join("tags");
        if !tags_dir.is_dir() {
            return FolderValidation::Invalid {
                hint: "Missing tags/ folder".to_owned(),
            };
        }
        match self {
            Self::Myth2 => {
                let small_install = tags_dir.join("small install");
                if !small_install.is_file() {
                    return FolderValidation::Invalid {
                        hint: "Missing tags/small install".to_owned(),
                    };
                }
                let files = crate::tag_files::dialog_tag_files(dir, None);
                if !files.missing_patches.is_empty() {
                    return FolderValidation::Invalid {
                        hint: format!(
                            "Myth II 1.8.5 patches required (missing: {})",
                            files.missing_patches.join(", ")
                        ),
                    };
                }
                FolderValidation::Valid {
                    label: "Valid Myth II data",
                }
            }
            Self::Tfl => {
                if Self::detect(dir) == Some(Self::Tfl) {
                    FolderValidation::Valid {
                        label: "Valid TFL data",
                    }
                } else {
                    FolderValidation::Invalid {
                        hint: "Missing TFL tag archives (tags/*.gor)".to_owned(),
                    }
                }
            }
            Self::Myth3 => {
                if Self::detect(dir) == Some(Self::Myth3) {
                    FolderValidation::Valid {
                        label: "Valid Myth III data",
                    }
                } else if tags_dir.join("small.tag").is_file() {
                    FolderValidation::Invalid {
                        hint: "tags/small.tag is not a valid Myth III tag archive".to_owned(),
                    }
                } else {
                    FolderValidation::Invalid {
                        hint: "Missing tags/small.tag".to_owned(),
                    }
                }
            }
        }
    }
}

impl std::str::FromStr for Game {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "myth2" | "myth ii" | "soulblighter" => Ok(Self::Myth2),
            "tfl" | "fallen lords" => Ok(Self::Tfl),
            "myth3" | "myth iii" | "wolf age" => Ok(Self::Myth3),
            _ => Err(format!(
                "unknown game '{s}' (expected myth2, tfl, or myth3)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for g in [Game::Myth2, Game::Tfl, Game::Myth3] {
            assert_eq!(g.as_str().parse::<Game>(), Ok(g));
        }
        assert!("myth4".parse::<Game>().is_err());
    }

    #[test]
    fn a_folder_with_neither_is_none() {
        let dir = std::env::temp_dir().join(format!("mandrake-tag-game-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::write(dir.join("tags").join("readme.txt"), b"hello").unwrap();
        assert_eq!(Game::detect(&dir), None);
        std::fs::write(
            dir.join("tags").join("TAGS.GOR"),
            crate::tfl::gor::tests::gor(&[(b"mesh", b"00tm", b"x")]),
        )
        .unwrap();
        assert_eq!(Game::detect(&dir), Some(Game::Tfl));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Game::detect(&dir), None);
    }

    fn write_patch_header(path: &Path, version: u16) {
        let header = SBMonoHeader {
            r#type: crate::tag_files::TYPE_PATCH,
            version,
            name: [0; 32],
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: SBMonoHeader::SIZE as u32,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let mut bytes = Vec::new();
        header.write(&mut bytes).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn myth2_validate_game_dir_requires_185_patches() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-tag-myth2-validate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::write(dir.join("tags").join("small install"), b"stub").unwrap();

        match Game::Myth2.validate_game_dir(Some(&dir)) {
            FolderValidation::Invalid { hint } => {
                assert!(hint.contains("1.8.5"), "unexpected hint: {hint}");
                for patch in crate::tag_files::REQUIRED_PATCHES {
                    assert!(hint.contains(patch), "missing {patch} in hint: {hint}");
                }
            }
            other => panic!("expected Invalid for unpatched Myth II dir, got {other:?}"),
        }

        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        write_patch_header(&plugins.join("Patch 1.2"), 2);
        write_patch_header(&plugins.join("Patch 1.3"), 3);

        match Game::Myth2.validate_game_dir(Some(&dir)) {
            FolderValidation::Invalid { hint } => {
                assert!(hint.contains("1.8.5"), "unexpected hint: {hint}");
                assert!(!hint.contains("Patch 1.2"), "unexpected Patch 1.2: {hint}");
                assert!(!hint.contains("Patch 1.3"), "unexpected Patch 1.3: {hint}");
                assert!(hint.contains("Patch 1.4"), "missing Patch 1.4: {hint}");
                assert!(hint.contains("Patch 1.5"), "missing Patch 1.5: {hint}");
                assert!(
                    hint.contains("Patch 1.8 Interface"),
                    "missing Patch 1.8 Interface: {hint}"
                );
            }
            other => panic!("expected Invalid for Myth II 1.3 dir, got {other:?}"),
        }

        write_patch_header(&plugins.join("Patch 1.4"), 4);
        write_patch_header(&plugins.join("Patch 1.5"), 5);
        write_patch_header(&plugins.join("Patch 1.8 Interface"), 8);

        assert_eq!(
            Game::Myth2.validate_game_dir(Some(&dir)),
            FolderValidation::Valid {
                label: "Valid Myth II data"
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
