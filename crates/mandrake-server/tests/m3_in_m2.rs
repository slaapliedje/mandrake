mod support;

use std::path::Path;

use mandrake_common::FourCC;
use mandrake_m3_in_m2::{
    COMPACT_BASE_ARCHIVE_NAME, M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID, M3M2Manifest,
    M3MapsetCatalog, discover_m3_assets_strict,
};
use mandrake_server::owner::{check_description, check_description_with_m3};
use mandrake_server::site::{Reply, SiteConfig, answer_range, offered_plugin};
use mandrake_session::m3_in_m2::virtual_plugin_for_mapset;
use mandrake_tag::m3::M3TextTag;
use mandrake_tag::{MonolithTag, SBMonoHeader, SBTagHeader, encode_c_string, write_monolith};
use support::fresh_films;

fn write_test_m3_pack(path: &Path, name: &str, mesh_id: [u8; 4], manifest: &M3M2Manifest) {
    let mut mesh = vec![0u8; 0x400];
    mesh[0x4c..0x50].copy_from_slice(&(0x0010_0001u32).to_be_bytes());
    let mut text_bytes = M3TextTag {
        text: manifest.to_toml(),
    }
    .to_bytes();
    if text_bytes.is_empty() {
        text_bytes.push(0);
    }
    let header = SBMonoHeader {
        r#type: 1,
        version: 0,
        name: encode_c_string(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: [0xaa, 0xbb, 0xcc, 0xdd],
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };
    let tags = [
        MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string(name),
                tag_type: FourCC(*b"mesh"),
                tag_id: FourCC(mesh_id),
                tag_data_offset: 0,
                tag_data_size: mesh.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: mesh,
        },
        MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("m3m2"),
                tag_type: M3M2_MANIFEST_TAG_GROUP,
                tag_id: M3M2_MANIFEST_TAG_ID,
                tag_data_offset: 0,
                tag_data_size: text_bytes.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: text_bytes,
        },
    ];
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, write_monolith(&header, &[], &tags).unwrap()).unwrap();
}

#[test]
fn m3_in_m2_downloads_safety_and_disabled_server_refusal() {
    let tmp = fresh_films("m3-in-m2-downloads-safety");
    let m3_maps_dir = tmp.join("m3_maps");
    let downloads_dir = tmp.join("downloads");
    std::fs::create_dir_all(&m3_maps_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();

    // 1. Redistributable self-contained community pack.
    let redist_path = m3_maps_dir.join("community_arena.tag");
    write_test_m3_pack(
        &redist_path,
        "Community Arena",
        *b"99ca",
        &M3M2Manifest {
            native_m2_units: true,
            requires_m3_base: false,
            redistributable: true,
            name: Some("Community Arena".to_owned()),
            ..M3M2Manifest::default()
        },
    );

    // 2. Non-redistributable archive (both as myth3_mp_base.tag and custom non-redistributable pack).
    let blocked_base_path = downloads_dir.join(COMPACT_BASE_ARCHIVE_NAME);
    write_test_m3_pack(
        &blocked_base_path,
        "Myth III Stock Base",
        *b"10ph",
        &M3M2Manifest {
            native_m2_units: false,
            requires_m3_base: false,
            redistributable: false,
            name: Some("Stock Base".to_owned()),
            ..M3M2Manifest::default()
        },
    );
    let blocked_pack_path = m3_maps_dir.join("private_pack.tag");
    write_test_m3_pack(
        &blocked_pack_path,
        "Private Pack",
        *b"99pp",
        &M3M2Manifest {
            native_m2_units: true,
            requires_m3_base: false,
            redistributable: false,
            name: Some("Private Pack".to_owned()),
            ..M3M2Manifest::default()
        },
    );

    let catalog =
        M3MapsetCatalog::build(discover_m3_assets_strict(&tmp, None)).expect("build catalog");
    let redist_entry = catalog
        .mapsets
        .iter()
        .find(|m| m.plugin.name.contains("Community Arena"))
        .expect("community pack indexed");
    let blocked_entry = catalog
        .mapsets
        .iter()
        .find(|m| m.plugin.name.contains("Private Pack"))
        .expect("private pack indexed locally");

    let site_default = SiteConfig {
        downloads_dir: Some(downloads_dir.clone()),
        m3_maps_dir: Some(m3_maps_dir.clone()),
        experimental_m3_maps: true,
        ..SiteConfig::default()
    };
    assert_eq!(
        offered_plugin(&site_default, redist_entry.plugin.checksum),
        None
    );

    // Server download site with experimental_m3_maps = true and explicit allow_downloads = Some(true).
    let site_on = SiteConfig {
        downloads_dir: Some(downloads_dir.clone()),
        m3_maps_dir: Some(m3_maps_dir.clone()),
        allow_downloads: Some(true),
        experimental_m3_maps: true,
        ..SiteConfig::default()
    };

    // Redistributable pack IS served by its virtual checksum.
    assert_eq!(
        offered_plugin(&site_on, redist_entry.plugin.checksum),
        Some(redist_path.clone())
    );
    let reply = answer_range(
        &site_on,
        &format!("/plugins/{:08x}", redist_entry.plugin.checksum),
        None,
        None,
        None,
    )
    .expect("HTTP reply");
    assert_eq!(reply.status(), "200");
    assert!(matches!(reply, Reply::Part { path, .. } if path == redist_path));

    // Non-redistributable pack is STRICTLY BLOCKED by BOTH virtual checksum and raw header checksum.
    assert_eq!(
        offered_plugin(&site_on, blocked_entry.plugin.checksum),
        None
    );
    assert_eq!(offered_plugin(&site_on, 0xaabb_ccdd), None);
    let blocked_reply = answer_range(
        &site_on,
        &format!("/plugins/{:08x}", blocked_entry.plugin.checksum),
        None,
        None,
        None,
    )
    .expect("404 reply");
    assert_eq!(blocked_reply.status(), "404");

    // Also copy non-redistributable pack directly into downloads_dir and verify it STILL cannot be served!
    let leaked_copy = downloads_dir.join("private_pack.tag");
    std::fs::copy(&blocked_pack_path, &leaked_copy).unwrap();
    assert_eq!(
        offered_plugin(&site_on, blocked_entry.plugin.checksum),
        None
    );
    assert_eq!(offered_plugin(&site_on, 0xaabb_ccdd), None);

    // With experimental_m3_maps = false, M3 packs are NOT served at all.
    let site_off = SiteConfig {
        downloads_dir: Some(downloads_dir),
        m3_maps_dir: Some(m3_maps_dir),
        allow_downloads: Some(true),
        experimental_m3_maps: false,
        ..SiteConfig::default()
    };
    assert_eq!(
        offered_plugin(&site_off, redist_entry.plugin.checksum),
        None
    );
    assert_eq!(offered_plugin(&site_off, 0xaabb_ccdd), None);

    // Server owner description validation refuses M3 virtual plugins when experimental_m3_maps == false.
    let mut desc = mandrake_session::net::host_description(
        &mandrake_session::Text(b"Test".to_vec()),
        &mandrake_session::Text::default(),
        0,
    );
    desc.parameters.mesh = *b"99ca";
    desc.plugins.0.push(virtual_plugin_for_mapset(redist_entry));

    let err_disabled =
        check_description(&tmp, &desc).expect_err("disabled server must refuse M3 virtual plugin");
    assert!(
        err_disabled.contains("m3_maps_in_myth2 = true"),
        "unexpected disabled server refusal: {err_disabled}"
    );
    assert!(
        check_description_with_m3(&tmp, &desc, Some(&catalog)).is_ok(),
        "enabled server with matching catalog must accept M3 virtual plugin"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
