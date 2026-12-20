use std::path::Path;

use mandrake_conf::{
    ExperimentalConfig, read_experimental_config_file, write_experimental_config_file,
};
use mandrake_m3_in_m2::{
    COMPACT_BASE_ARCHIVE_NAME, ImportReport, M3_MAPS_SUBDIR, M3BaseSource, M3MapsetCatalog,
    VirtualPluginKind, discover_m3_assets_strict, import_m3_mp_assets,
};

use crate::user_dirs::DEFAULT_CONF_NAME;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum M3InM2BaseKind {
    FullDir,
    DropInAssets,
    CompactImport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum M3InM2StatusSeverity {
    Ready,
    Partial,
    Missing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct M3InM2AssetStatus {
    pub base_kind: Option<M3InM2BaseKind>,
    pub stock_map_count: usize,
    pub plugin_pack_count: usize,
    pub self_contained_pack_count: usize,
}

impl M3InM2AssetStatus {
    pub fn inspect(mandrake_dir: &Path, myth3_dir: Option<&Path>) -> Self {
        let sources = discover_m3_assets_strict(mandrake_dir, myth3_dir);
        let base_kind = sources.base.as_ref().map(|b| match b {
            M3BaseSource::FullDir { .. } => M3InM2BaseKind::FullDir,
            M3BaseSource::DropInAssets { .. } => M3InM2BaseKind::DropInAssets,
            M3BaseSource::CompactImport { .. } => M3InM2BaseKind::CompactImport,
        });
        let Ok(catalog) = M3MapsetCatalog::build(sources) else {
            return Self {
                base_kind,
                ..Self::default()
            };
        };
        let mut stock_map_count = 0;
        let mut plugin_pack_count = 0;
        let mut self_contained_pack_count = 0;
        for mapset in &catalog.mapsets {
            match mapset.plugin.kind {
                VirtualPluginKind::Base => stock_map_count += mapset.maps.len(),
                VirtualPluginKind::Plugin => plugin_pack_count += 1,
                VirtualPluginKind::Pack => self_contained_pack_count += 1,
                VirtualPluginKind::Balance => {}
            }
        }
        Self {
            base_kind,
            stock_map_count,
            plugin_pack_count,
            self_contained_pack_count,
        }
    }

    pub fn has_base(&self) -> bool {
        self.base_kind.is_some()
    }

    pub fn total_packs(&self) -> usize {
        self.plugin_pack_count + self.self_contained_pack_count
    }

    pub fn summary_line(&self) -> (M3InM2StatusSeverity, String) {
        let packs = self.total_packs();
        let pack_suffix = match packs {
            0 => String::new(),
            1 => " + 1 pack".to_owned(),
            n => format!(" + {n} packs"),
        };
        match self.base_kind {
            Some(M3InM2BaseKind::FullDir) => (
                M3InM2StatusSeverity::Ready,
                format!(
                    "Myth III data found (full install: {} stock maps{pack_suffix})",
                    self.stock_map_count
                ),
            ),
            Some(M3InM2BaseKind::DropInAssets) => (
                M3InM2StatusSeverity::Ready,
                format!(
                    "Myth III data found (m3_assets: {} stock maps{pack_suffix})",
                    self.stock_map_count
                ),
            ),
            Some(M3InM2BaseKind::CompactImport) => (
                M3InM2StatusSeverity::Ready,
                format!(
                    "Myth III data found ({COMPACT_BASE_ARCHIVE_NAME}: {} stock maps{pack_suffix})",
                    self.stock_map_count
                ),
            ),
            None if self.self_contained_pack_count > 0 => (
                M3InM2StatusSeverity::Partial,
                format!(
                    "Requires Myth III game data folder for stock maps ({} self-contained pack(s) ready in {M3_MAPS_SUBDIR}/)",
                    self.self_contained_pack_count
                ),
            ),
            None => (
                M3InM2StatusSeverity::Missing,
                "Requires Myth III game data folder (set myth3_data or import MP assets)"
                    .to_owned(),
            ),
        }
    }
}

pub fn read_experimental_m3_maps(config_dir: &Path) -> bool {
    read_experimental_config_file(&config_dir.join(DEFAULT_CONF_NAME)).m3_maps_in_myth2
}

pub fn write_experimental_m3_maps(config_dir: &Path, enabled: bool) -> Result<(), String> {
    write_experimental_config_file(
        &config_dir.join(DEFAULT_CONF_NAME),
        &ExperimentalConfig {
            m3_maps_in_myth2: enabled,
        },
    )
}

pub fn import_m3_mp_assets_to_dir(
    source_dir: &Path,
    mandrake_dir: &Path,
) -> Result<ImportReport, String> {
    let out_path = mandrake_dir
        .join(M3_MAPS_SUBDIR)
        .join(COMPACT_BASE_ARCHIVE_NAME);
    import_m3_mp_assets(source_dir, &out_path).map_err(|e| {
        format!(
            "Failed to import Myth III MP assets from {}: {e}",
            source_dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;

    use mandrake_tag::{MonolithTag, SBMonoHeader, SBTagHeader, encode_c_string, write_monolith};
    use std::path::PathBuf;

    fn unique_tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-m3m2-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_tag(group: FourCC, id: FourCC, name: &str, data: Vec<u8>) -> MonolithTag {
        MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string(name),
                tag_type: group,
                tag_id: id,
                tag_data_offset: 0,
                tag_data_size: data.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data,
        }
    }

    #[test]
    fn import_m3_mp_assets_to_dir_writes_only_into_mandrake_dir() {
        let root = unique_tmp("import_synthetic");
        let mandrake_dir = root.join("mandrake_portable");
        let myth2_dir = root.join("myth2");
        let myth3_dir = root.join("myth3");
        std::fs::create_dir_all(&mandrake_dir).unwrap();
        std::fs::create_dir_all(&myth2_dir).unwrap();
        std::fs::create_dir_all(myth3_dir.join("tags")).unwrap();

        let mut mesh = vec![0u8; 0x400];
        mesh[0x4c..0x50].copy_from_slice(&(0x0010_0001u32).to_be_bytes());
        let header = SBMonoHeader {
            r#type: 3,
            version: 0,
            name: encode_c_string("small"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [1, 2, 3, 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tags = [make_tag(
            FourCC(*b"mesh"),
            FourCC(*b"10ph"),
            "100 Pepper Heights",
            mesh,
        )];
        std::fs::write(
            myth3_dir.join("tags").join("small.tag"),
            write_monolith(&header, &[], &tags).unwrap(),
        )
        .unwrap();

        let report =
            import_m3_mp_assets_to_dir(&myth3_dir, &mandrake_dir).expect("import synthetic");
        assert_eq!(report.mesh_count, 1);
        assert_eq!(
            report.out_path,
            mandrake_dir
                .join(M3_MAPS_SUBDIR)
                .join(COMPACT_BASE_ARCHIVE_NAME)
        );
        assert!(report.out_path.is_file());
        assert_eq!(std::fs::read_dir(&myth2_dir).unwrap().count(), 0);
        let status = M3InM2AssetStatus::inspect(&mandrake_dir, None);
        assert_eq!(status.base_kind, Some(M3InM2BaseKind::CompactImport));
        assert_eq!(status.stock_map_count, 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn experimental_toggle_persists_to_mandrake_toml() {
        let cfg_dir = unique_tmp("toggle");
        assert!(!read_experimental_m3_maps(&cfg_dir));
        write_experimental_m3_maps(&cfg_dir, true).expect("enable");
        assert!(read_experimental_m3_maps(&cfg_dir));
        let text = std::fs::read_to_string(cfg_dir.join(DEFAULT_CONF_NAME)).unwrap();
        assert!(text.contains("[experimental]"));
        assert!(text.contains("m3_maps_in_myth2 = true"));
        write_experimental_m3_maps(&cfg_dir, false).expect("disable");
        assert!(!read_experimental_m3_maps(&cfg_dir));
        let _ = std::fs::remove_dir_all(&cfg_dir);
    }
}
