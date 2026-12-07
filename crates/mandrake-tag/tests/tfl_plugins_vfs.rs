use std::path::Path;

use mandrake_common::{FourCC, MemoryVfs};
use mandrake_tag::tag_files::{
    find_tfl_external_plugin_by_checksum, open_tfl_tags, open_tfl_tags_with_plugin,
    tfl_data_checksums, tfl_external_plugins, tfl_private_checksum,
};
use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

fn build_gor(name: &str, checksum: u32, tags: &[(&[u8; 4], &[u8; 4], &[u8])]) -> Vec<u8> {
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
    out[0..2].copy_from_slice(&1i16.to_be_bytes());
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

#[test]
fn game_vfs_memory_backend_serves_tfl_plugins_and_checksums() {
    let vfs = MemoryVfs::new();
    vfs.insert(
        "tags/ARTSOUND.GOR",
        build_gor("public.gor", 0xa91a_76c1, &[(b"stli", b"s001", b"base")]),
    );
    vfs.insert(
        "tags/TAGS.GOR",
        build_gor("public.gor", 0xb15b_f90e, &[(b"stli", b"s001", b"tags")]),
    );
    vfs.insert(
        "tags/PRIVATE.GOR",
        build_gor("private.gor", 0x22cb_50e1, &[]),
    );
    vfs.insert(
        "tags/plugins/WebMod.gor",
        build_gor("Web Mod", 0x4242_1337, &[(b"stli", b"s001", b"webmod")]),
    );

    assert!(mandrake_common::set_game_vfs(Box::new(vfs)).is_ok());

    let root = Path::new("");
    assert_eq!(tfl_private_checksum(root).unwrap(), 0x22cb_50e1);
    assert_eq!(
        tfl_data_checksums(root, None).unwrap(),
        [0x1841_8fcf, 0x22cb_50e1]
    );
    assert_eq!(
        tfl_data_checksums(root, Some(0x4242_1337)).unwrap(),
        [0x1841_8fcf, 0x4242_1337]
    );

    let plugins = tfl_external_plugins(root);
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].name, "Web Mod");
    assert_eq!(plugins[0].checksum, 0x4242_1337);

    let found = find_tfl_external_plugin_by_checksum(root, 0x4242_1337).unwrap();
    assert_eq!(found.path, plugins[0].path);

    let stock = open_tfl_tags(root).unwrap();
    let e = stock
        .find_tag_by_id(FourCC(*b"stli"), FourCC(*b"s001"))
        .unwrap();
    assert_eq!(stock.get_tag_data(e).unwrap(), b"tags");

    let modded = open_tfl_tags_with_plugin(root, Some(&found.path)).unwrap();
    let e = modded
        .find_tag_by_id(FourCC(*b"stli"), FourCC(*b"s001"))
        .unwrap();
    assert_eq!(modded.get_tag_data(e).unwrap(), b"webmod");
}
