#[path = "../../mandrake-common/tests/support/require_data.rs"]
mod test_data;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use mandrake_common::{FourCC, MemoryVfs};
use mandrake_tag::tag_files::{
    TflExternalPlugin, find_tfl_external_plugin_by_checksum,
    find_tfl_external_plugin_by_checksum_in_vfs, find_tfl_external_plugin_by_name,
    find_tfl_external_plugin_by_name_in_vfs, open_tfl_tags, open_tfl_tags_with_plugin,
    open_tfl_tags_with_plugin_in_vfs, tfl_data_checksums, tfl_data_checksums_in_vfs,
    tfl_external_plugins, tfl_external_plugins_in_vfs, tfl_private_checksum,
    tfl_private_checksum_in_vfs, tfl_tag_files_with_plugin,
};
use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_tfl_plugins_{label}_{}_{n}",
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

fn build_gor(
    archive_type: i16,
    name: &str,
    checksum: u32,
    tags: &[(&[u8; 4], &[u8; 4], &[u8])],
) -> Vec<u8> {
    let mut out = vec![0u8; GorHeader::DATA_START as usize];
    let mut dir = Vec::new();
    for (group, id, data) in tags {
        let mut entry = [0u8; GorTagHeader::SIZE];
        entry[..4].copy_from_slice(&id[..]);
        entry[0x20..0x24].copy_from_slice(&group[..]);
        entry[0x24..0x28].copy_from_slice(&id[..]);
        entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
        entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
        entry[0x34..0x38].copy_from_slice(&(data.len() as u32).to_be_bytes());
        entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
        out.extend_from_slice(data);
        dir.extend_from_slice(&entry);
    }
    let dir_off = out.len() as u32;
    out[0..2].copy_from_slice(&archive_type.to_be_bytes());
    out[2..4].copy_from_slice(&1u16.to_be_bytes());
    let name_bytes = name.as_bytes();
    let copy_len = name_bytes.len().min(31);
    out[4..4 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
    out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
    out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
    out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
    out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
    out.extend_from_slice(&dir);
    out
}

fn build_loose_tag(name: &str, group: &[u8; 4], id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; GorTagHeader::SIZE + payload.len()];
    let name_bytes = name.as_bytes();
    let copy_len = name_bytes.len().min(31);
    buf[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
    buf[0x20..0x24].copy_from_slice(group);
    buf[0x24..0x28].copy_from_slice(id);
    buf[0x30..0x34].copy_from_slice(&(GorTagHeader::SIZE as u32).to_be_bytes());
    buf[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    buf[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
    buf[GorTagHeader::SIZE..].copy_from_slice(payload);
    buf
}

fn read_tag(archive: &mandrake_tag::TagArchive, group: &[u8; 4], id: &[u8; 4]) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC(*group), FourCC(*id))?;
    archive.get_tag_data(entry).ok()
}

#[test]
fn data_checksums_compute_xor_and_private_or_active_plugin() {
    let tmp = TempDir::new("checksums");
    let tags_dir = tmp.0.join("tags");
    fs::create_dir_all(&tags_dir).unwrap();

    let artsound_csum = 0xa91a_76c1;
    let tags_csum = 0xb15b_f90e;
    let private_csum = 0x22cb_50e1;

    fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(1, "public.gor", artsound_csum, &[(b"soun", b"s001", b"aa")]),
    )
    .unwrap();
    fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(1, "public.gor", tags_csum, &[(b"stli", b"t001", b"bb")]),
    )
    .unwrap();
    fs::write(
        tags_dir.join("PRIVATE.GOR"),
        build_gor(1, "private.gor", private_csum, &[]),
    )
    .unwrap();

    assert_eq!(tfl_private_checksum(&tmp.0).unwrap(), private_csum);
    assert_eq!(
        tfl_data_checksums(&tmp.0, None).unwrap(),
        [artsound_csum ^ tags_csum, private_csum]
    );
    assert_eq!(
        tfl_data_checksums(&tmp.0, Some(0xdead_beef)).unwrap(),
        [artsound_csum ^ tags_csum, 0xdead_beef]
    );

    fs::remove_file(tags_dir.join("PRIVATE.GOR")).unwrap();
    assert!(tfl_private_checksum(&tmp.0).is_err());
    assert!(tfl_data_checksums(&tmp.0, None).is_err());
    assert_eq!(
        tfl_data_checksums(&tmp.0, Some(0x1357_2468)).unwrap(),
        [artsound_csum ^ tags_csum, 0x1357_2468]
    );
}

#[test]
fn external_plugin_discovery_validates_filters_and_sorts() {
    let tmp = TempDir::new("discovery");
    let plugins_dir = tmp.0.join("Tags").join("Plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let zeta_path = plugins_dir.join("zeta.gor");
    fs::write(
        &zeta_path,
        build_gor(
            1,
            "Zeta Pack",
            0x1111_2222,
            &[(b"stli", b"z001", b"z1"), (b"stli", b"z002", b"z2")],
        ),
    )
    .unwrap();

    let alpha_path = plugins_dir.join("alpha.gor");
    fs::write(
        &alpha_path,
        build_gor(0, "alpha mod", 0x3333_4444, &[(b"stli", b"a001", b"a1")]),
    )
    .unwrap();

    let stem_fallback_path = plugins_dir.join("BetaMap.gor");
    fs::write(
        &stem_fallback_path,
        build_gor(1, "", 0x5555_6666, &[(b"stli", b"b001", b"b1")]),
    )
    .unwrap();

    fs::write(
        plugins_dir.join("empty_tags.gor"),
        build_gor(1, "Empty", 0x7777_0001, &[]),
    )
    .unwrap();

    fs::write(
        plugins_dir.join("bad_type.gor"),
        build_gor(2, "BadType", 0x7777_0002, &[(b"stli", b"x001", b"x")]),
    )
    .unwrap();

    let mut bad_entry_size = build_gor(1, "BadEntry", 0x7777_0003, &[(b"stli", b"x002", b"x")]);
    bad_entry_size[0x2e..0x30].copy_from_slice(&32u16.to_be_bytes());
    fs::write(plugins_dir.join("bad_entry_size.gor"), bad_entry_size).unwrap();

    let mut bad_dir_off = build_gor(1, "BadOffset", 0x7777_0004, &[(b"stli", b"x003", b"x")]);
    bad_dir_off[0x28..0x2c].copy_from_slice(&0x40u32.to_be_bytes());
    fs::write(plugins_dir.join("bad_offset.gor"), bad_dir_off).unwrap();

    let mut trailing_junk = build_gor(1, "Trailing", 0x7777_0005, &[(b"stli", b"x004", b"x")]);
    trailing_junk.push(0x99);
    fs::write(plugins_dir.join("trailing.gor"), trailing_junk).unwrap();

    let mut bad_magic = build_gor(1, "BadMagic", 0x7777_0006, &[(b"stli", b"x005", b"x")]);
    let magic_off = bad_magic.len() - 4;
    bad_magic[magic_off..].copy_from_slice(b"nope");
    fs::write(plugins_dir.join("bad_magic.gor"), bad_magic).unwrap();

    let mut index_only = build_gor(1, "LocalIndex", 0x7777_0007, &[(b"stli", b"x006", b"x")]);
    let entry_start = index_only.len() - GorTagHeader::SIZE;
    index_only[entry_start + 0x30..entry_start + 0x34].copy_from_slice(&0x40u32.to_be_bytes());
    fs::write(plugins_dir.join("local_index.gor"), index_only).unwrap();

    fs::write(plugins_dir.join("readme.txt"), b"not a gor file").unwrap();
    fs::write(
        plugins_dir.join("download.gor.part"),
        build_gor(1, "Partial", 0x7777_0008, &[(b"stli", b"p001", b"p")]),
    )
    .unwrap();
    fs::write(
        plugins_dir.join("._hidden.gor"),
        build_gor(1, "Hidden", 0x7777_0009, &[(b"stli", b"h001", b"h")]),
    )
    .unwrap();
    fs::create_dir_all(plugins_dir.join("subdir.gor")).unwrap();

    fn canonical(mut plugin: TflExternalPlugin) -> TflExternalPlugin {
        plugin.path = fs::canonicalize(&plugin.path).expect("canonical plugin path");
        plugin
    }

    let discovered: Vec<_> = tfl_external_plugins(&tmp.0)
        .into_iter()
        .map(canonical)
        .collect();
    assert_eq!(
        discovered,
        vec![
            TflExternalPlugin {
                path: alpha_path,
                name: "alpha mod".to_owned(),
                checksum: 0x3333_4444,
                tag_count: 1,
            },
            TflExternalPlugin {
                path: stem_fallback_path,
                name: "BetaMap".to_owned(),
                checksum: 0x5555_6666,
                tag_count: 1,
            },
            TflExternalPlugin {
                path: zeta_path.clone(),
                name: "Zeta Pack".to_owned(),
                checksum: 0x1111_2222,
                tag_count: 2,
            },
        ]
        .into_iter()
        .map(canonical)
        .collect::<Vec<_>>()
    );

    assert_eq!(
        find_tfl_external_plugin_by_checksum(&tmp.0, 0x1111_2222).map(canonical),
        Some(canonical(TflExternalPlugin {
            path: zeta_path,
            name: "Zeta Pack".to_owned(),
            checksum: 0x1111_2222,
            tag_count: 2,
        }))
    );
    assert_eq!(
        find_tfl_external_plugin_by_checksum(&tmp.0, 0x9999_9999),
        None
    );
}

#[test]
fn open_tfl_tags_with_plugin_respects_overlay_precedence() {
    let tmp = TempDir::new("overlay");
    let tags_dir = tmp.0.join("tags");
    let plugins_dir = tags_dir.join("plugins");
    let local_stli = tags_dir.join("Local").join("stli");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::create_dir_all(&local_stli).unwrap();

    fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(
            1,
            "public.gor",
            0x1000_0001,
            &[
                (b"stli", b"base", b"from artsound"),
                (b"stli", b"both", b"artsound both"),
                (b"stli", b"all3", b"artsound all3"),
            ],
        ),
    )
    .unwrap();
    fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(
            1,
            "public.gor",
            0x2000_0002,
            &[
                (b"stli", b"both", b"tags both"),
                (b"stli", b"over", b"tags over"),
                (b"stli", b"all3", b"tags all3"),
            ],
        ),
    )
    .unwrap();

    let plugin_path = plugins_dir.join("MyPlugin.gor");
    fs::write(
        &plugin_path,
        build_gor(
            1,
            "MyPlugin",
            0x3000_0003,
            &[
                (b"stli", b"over", b"plugin over"),
                (b"stli", b"only", b"plugin only"),
                (b"stli", b"all3", b"plugin all3"),
            ],
        ),
    )
    .unwrap();

    fs::write(
        local_stli.join("all3"),
        build_loose_tag("all3", b"stli", b"all3", b"local all3"),
    )
    .unwrap();

    let paths = tfl_tag_files_with_plugin(&tmp.0, Some(&plugin_path));
    assert_eq!(paths.len(), 3);
    assert_eq!(paths.last().unwrap(), &plugin_path);

    let without_plugin = open_tfl_tags(&tmp.0).unwrap();
    assert_eq!(
        read_tag(&without_plugin, b"stli", b"base").as_deref(),
        Some(&b"from artsound"[..])
    );
    assert_eq!(
        read_tag(&without_plugin, b"stli", b"both").as_deref(),
        Some(&b"tags both"[..])
    );
    assert_eq!(
        read_tag(&without_plugin, b"stli", b"over").as_deref(),
        Some(&b"tags over"[..])
    );
    assert_eq!(read_tag(&without_plugin, b"stli", b"only"), None);
    assert_eq!(
        read_tag(&without_plugin, b"stli", b"all3").as_deref(),
        Some(&b"local all3"[..])
    );

    let with_plugin = open_tfl_tags_with_plugin(&tmp.0, Some(&plugin_path)).unwrap();
    assert_eq!(
        read_tag(&with_plugin, b"stli", b"base").as_deref(),
        Some(&b"from artsound"[..])
    );
    assert_eq!(
        read_tag(&with_plugin, b"stli", b"both").as_deref(),
        Some(&b"tags both"[..])
    );
    assert_eq!(
        read_tag(&with_plugin, b"stli", b"over").as_deref(),
        Some(&b"plugin over"[..])
    );
    assert_eq!(
        read_tag(&with_plugin, b"stli", b"only").as_deref(),
        Some(&b"plugin only"[..])
    );
    assert_eq!(
        read_tag(&with_plugin, b"stli", b"all3").as_deref(),
        Some(&b"local all3"[..])
    );

    let missing = plugins_dir.join("missing.gor");
    assert!(open_tfl_tags_with_plugin(&tmp.0, Some(&missing)).is_err());
}

#[test]
fn memory_vfs_supports_discovery_checksums_and_overlay() {
    let vfs = MemoryVfs::new();
    let root = Path::new("/tfl");

    vfs.insert(
        "/tfl/TAGS/artsound.gor",
        build_gor(
            1,
            "public.gor",
            0x0f0f_0001,
            &[(b"stli", b"t001", b"artsound")],
        ),
    );
    vfs.insert(
        "/tfl/TAGS/tags.gor",
        build_gor(
            1,
            "public.gor",
            0xf0f0_0002,
            &[(b"stli", b"t001", b"tags"), (b"stli", b"t002", b"tags2")],
        ),
    );
    vfs.insert(
        "/tfl/TAGS/private.gor",
        build_gor(1, "private.gor", 0xabcd_0003, &[]),
    );
    vfs.insert(
        "/tfl/TAGS/PLUGINS/Custom.gor",
        build_gor(
            1,
            "Custom Pack",
            0x55aa_1234,
            &[
                (b"stli", b"t001", b"plugin"),
                (b"stli", b"t002", b"plugin2"),
            ],
        ),
    );
    vfs.insert(
        "/tfl/TAGS/local/stli/t002",
        build_loose_tag("t002", b"stli", b"t002", b"local2"),
    );

    assert_eq!(
        tfl_private_checksum_in_vfs(&vfs, root).unwrap(),
        0xabcd_0003
    );
    assert_eq!(
        tfl_data_checksums_in_vfs(&vfs, root, None).unwrap(),
        [0x0f0f_0001 ^ 0xf0f0_0002, 0xabcd_0003]
    );
    assert_eq!(
        tfl_data_checksums_in_vfs(&vfs, root, Some(0x55aa_1234)).unwrap(),
        [0x0f0f_0001 ^ 0xf0f0_0002, 0x55aa_1234]
    );

    let plugins = tfl_external_plugins_in_vfs(&vfs, root);
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].name, "Custom Pack");
    assert_eq!(plugins[0].checksum, 0x55aa_1234);
    assert_eq!(plugins[0].tag_count, 2);

    let found = find_tfl_external_plugin_by_checksum_in_vfs(&vfs, root, 0x55aa_1234).unwrap();
    assert_eq!(found, plugins[0]);
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "custom.gor"),
        Some(found.clone())
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "CUSTOM"),
        Some(found.clone())
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "  custom pack  "),
        Some(found.clone())
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "/tfl/TAGS/PLUGINS/Custom.gor"),
        Some(found.clone())
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, ""),
        None
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "   "),
        None
    );
    assert_eq!(
        find_tfl_external_plugin_by_name_in_vfs(&vfs, root, "missing"),
        None
    );

    let merged = open_tfl_tags_with_plugin_in_vfs(&vfs, root, Some(&found.path)).unwrap();
    assert_eq!(
        read_tag(&merged, b"stli", b"t001").as_deref(),
        Some(&b"plugin"[..])
    );
    assert_eq!(
        read_tag(&merged, b"stli", b"t002").as_deref(),
        Some(&b"local2"[..])
    );
}

#[test]
fn find_external_plugin_by_name_matches_filename_stem_header_and_path() {
    let tmp = TempDir::new("find_by_name");
    let plugins_dir = tmp.0.join("tags").join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let mod_path = plugins_dir.join("FallenCampaign.gor");
    fs::write(
        &mod_path,
        build_gor(
            1,
            "The Fallen Campaign",
            0x2468_1357,
            &[(b"stli", b"fc01", b"hello")],
        ),
    )
    .unwrap();

    let extless_path = plugins_dir.join("ExtensionlessMod");
    fs::write(
        &extless_path,
        build_gor(
            1,
            "Extensionless Header",
            0x8642_7531,
            &[(b"stli", b"ex01", b"world")],
        ),
    )
    .unwrap();

    let external_path = tmp.0.join("standalone.gor");
    fs::write(
        &external_path,
        build_gor(
            1,
            "Standalone Pack",
            0x1122_3344,
            &[(b"stli", b"st01", b"ok")],
        ),
    )
    .unwrap();

    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "FallenCampaign.gor")
            .unwrap()
            .checksum,
        0x2468_1357
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "FALLENCAMPAIGN.GOR")
            .unwrap()
            .checksum,
        0x2468_1357
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "fallencampaign")
            .unwrap()
            .checksum,
        0x2468_1357
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "  the fallen campaign ")
            .unwrap()
            .checksum,
        0x2468_1357
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "extensionlessmod")
            .unwrap()
            .checksum,
        0x8642_7531
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, &mod_path.to_string_lossy())
            .unwrap()
            .checksum,
        0x2468_1357
    );
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, &external_path.to_string_lossy())
            .unwrap()
            .checksum,
        0x1122_3344
    );
    assert_eq!(find_tfl_external_plugin_by_name(&tmp.0, "   "), None);
    assert_eq!(
        find_tfl_external_plugin_by_name(&tmp.0, "nonexistent"),
        None
    );
}
