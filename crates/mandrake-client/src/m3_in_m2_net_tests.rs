use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};

use clap::Parser;
use mandrake_common::FourCC;
use mandrake_m3_in_m2::{
    M3_MAPS_SUBDIR, M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID, M3M2Manifest, M3MapsetCatalog,
    M3PatchOptions, discover_m3_assets_strict, patch_m3_mesh_for_m2,
};
use mandrake_net::endpoint::{Endpoint, Event, HostOptions};
use mandrake_net::game_description::{GameDescription, Plugin};
use mandrake_net::lobby::code;
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_rec::{CommandPayload, Recording};
use mandrake_session::catalog::{Catalog, ENTRY_NET_MASK};
use mandrake_session::m3_in_m2::{
    M3PluginMatch, M3VirtualRefusal, check_m3_net_plugins, virtual_plugin_for_mapset,
};
use mandrake_session::net::{choose_map, host_description, missing_plugins, net_mapsets};
use mandrake_session::net_game::{PollClock, machine_ticks};
use mandrake_sim::Simulation;
use mandrake_sim::game_speed::{GameMode, GameSpeed, NORMAL_INDEX};
use mandrake_sim::passability::MeshCells;
use mandrake_sim::pathfinding::{NewPath, NoFire, PathRequest, new_path, search};
use mandrake_tag::m3::M3TextTag;
use mandrake_tag::mesh_links::CampaignTags;
use mandrake_tag::{
    MeshTag, MonolithTag, SBMonoHeader, SBTagHeader, TagArchive, encode_c_string, write_monolith,
};

use crate::args::Args;
use crate::net_game::NetPlay;
use crate::net_game::download::{Download, M3DownloadContext};

#[test]
fn m3_in_m2_download_routes_pack_to_m3_maps_and_rejects_non_redistributable() {
    let tmp = std::env::temp_dir().join(format!("m3_in_m2_dl_route_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src_dir = tmp.join("server_src");
    let m2_dir = tmp.join("client_m2");
    let mandrake_dir = tmp.join("client_mandrake");
    let dl_dir = tmp.join("client_m2_downloads");
    std::fs::create_dir_all(src_dir.join(M3_MAPS_SUBDIR)).unwrap();
    std::fs::create_dir_all(m2_dir.join("plugins")).unwrap();
    std::fs::create_dir_all(&mandrake_dir).unwrap();
    std::fs::create_dir_all(&dl_dir).unwrap();

    let build_pack =
        |path: &Path, name: &str, mesh_id: [u8; 4], redistributable: bool| -> Vec<u8> {
            let mut mesh = vec![0u8; 0x400];
            mesh[0x4c..0x50].copy_from_slice(&(0x0010_0001u32).to_be_bytes());
            let manifest = M3M2Manifest {
                native_m2_units: true,
                requires_m3_base: false,
                redistributable,
                name: Some(name.to_owned()),
                ..M3M2Manifest::default()
            };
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
                checksum: [0x22, 0x33, 0x44, 0x55],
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
            let bytes = write_monolith(&header, &[], &tags).unwrap();
            std::fs::write(path, &bytes).unwrap();
            bytes
        };

    let good_bytes = build_pack(
        &src_dir.join(M3_MAPS_SUBDIR).join("sky_arena.tag"),
        "Sky Arena",
        *b"99sa",
        true,
    );
    let bad_bytes = build_pack(
        &src_dir.join(M3_MAPS_SUBDIR).join("blocked.tag"),
        "Blocked Base",
        *b"99bb",
        false,
    );
    let src_catalog = M3MapsetCatalog::build(discover_m3_assets_strict(&src_dir, None)).unwrap();
    let good_entry = src_catalog
        .mapsets
        .iter()
        .find(|m| m.plugin.name.contains("Sky Arena"))
        .unwrap();
    let bad_entry = src_catalog
        .mapsets
        .iter()
        .find(|m| m.plugin.name.contains("Blocked Base"))
        .unwrap();

    let good_plugin: Plugin = virtual_plugin_for_mapset(good_entry);
    let bad_plugin: Plugin = virtual_plugin_for_mapset(bad_entry);

    let files = [
        (good_plugin.checksum, good_bytes.clone()),
        (bad_plugin.checksum, bad_bytes),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!(
        "http://{{host}}:{}/plugins/",
        listener.local_addr().unwrap().port()
    );
    let server = std::thread::spawn(move || {
        // 2 requests (HEAD + GET) for good_plugin, 2 requests (HEAD + GET) for bad_plugin.
        for stream in listener.incoming().take(4) {
            let mut s = stream.unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut words = first.split_whitespace();
            let head = words.next() == Some("HEAD");
            let path = words.next().unwrap_or("");
            let body = files
                .iter()
                .find(|(c, _)| path == format!("/plugins/{c:08x}"))
                .map(|(_, b)| b.as_slice());
            if let Some(body) = body {
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if !head {
                    let _ = s.write_all(body);
                }
            } else {
                let _ = s.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });

    let m3_maps_dir = mandrake_dir.join(M3_MAPS_SUBDIR);
    let m3_ctx = M3DownloadContext {
        m3_maps_dir: m3_maps_dir.clone(),
        base: None,
        stock_mp_content_crc: None,
        catalog: None,
    };

    let mut dl = Download::start_with_m3(
        &base_url,
        "127.0.0.1",
        vec![good_plugin],
        dl_dir.clone(),
        8 << 20,
        Some(m3_ctx.clone()),
    );
    let done = loop {
        if let Some(r) = dl.poll().done {
            break r;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(done.is_ok(), "good pack download failed: {done:?}");
    let expected_dest = m3_maps_dir.join("Sky Arena.tag");
    assert_eq!(std::fs::read(&expected_dest).unwrap(), good_bytes);
    assert!(!m2_dir.join(M3_MAPS_SUBDIR).exists());
    assert_eq!(
        std::fs::read_dir(m2_dir.join("plugins")).unwrap().count(),
        0
    );
    assert_eq!(std::fs::read_dir(&dl_dir).unwrap().count(), 0);

    // 2. Non-redistributable pack is rejected by client verifier even if a rogue server serves it.
    let mut dl_bad = Download::start_with_m3(
        &base_url,
        "127.0.0.1",
        vec![bad_plugin],
        dl_dir.clone(),
        8 << 20,
        Some(m3_ctx),
    );
    let err = loop {
        if let Some(r) = dl_bad.poll().done {
            break r.expect_err("non-redistributable pack must be rejected");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        err.contains("non-redistributable"),
        "unexpected error: {err}"
    );
    assert!(!m3_maps_dir.join("Blocked Base.tag").exists());

    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn m3_sloped_stairs_become_passable_for_m2_archer_after_mesh_patching() {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let cell_w = usize::from(submesh_w) * 32;
    let cell_h = usize::from(submesh_h) * 32;
    let cells_size = (cell_w * cell_h * MeshTag::CELL_SIZE) as u32;

    let mut header = vec![0u8; MeshTag::HEADER_SIZE];
    header[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    header[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    header[12..16].copy_from_slice(&0u32.to_be_bytes());
    header[16..20].copy_from_slice(&cells_size.to_be_bytes());
    header[36..40].copy_from_slice(&0u32.to_be_bytes());
    header[40..44].copy_from_slice(&cells_size.to_be_bytes());
    header[52..56].copy_from_slice(&0u32.to_be_bytes());
    header[56..60].copy_from_slice(&cells_size.to_be_bytes());

    let mut raw = header;
    for cy in 0..cell_h {
        for cx in 0..cell_w {
            let on_rampart_box = (4..=10).contains(&cx) && (4..=10).contains(&cy);
            let on_wall_ring = on_rampart_box && (cx == 4 || cx == 10 || cy == 4 || cy == 10);
            let on_stairs = (10..=13).contains(&cx) && (6..=8).contains(&cy);
            let flags: u16 = if on_stairs {
                0x0044
            } else if on_wall_ring {
                0x0055
            } else if on_rampart_box {
                0x0088
            } else {
                0x0066
            };
            let mut rec = [0u8; MeshTag::CELL_SIZE];
            rec[4..6].copy_from_slice(&flags.to_be_bytes());
            rec[6..8].copy_from_slice(&(-1i16).to_be_bytes());
            rec[8..10].copy_from_slice(&(-1024i16).to_be_bytes());
            rec[10..12].copy_from_slice(&(-1i16).to_be_bytes());
            raw.extend_from_slice(&rec);
        }
    }

    let archer_impassable: u16 = (1 << 4) | (1 << 5) | (0x1f << 11);
    let rampart_start = (7, 7);
    let stair_lip = (9, 7);
    let courtyard_goal = (20, 7);

    let unpatched_mesh = MeshTag::from_bytes(&raw).unwrap();
    let unpatched_cells = MeshCells::from_mesh(&unpatched_mesh);

    let mut req = PathRequest {
        flags: 0,
        impassable: archer_impassable,
        object: -1,
        start: (rampart_start.0 * 512 + 256, rampart_start.1 * 512 + 256),
        goal: (courtyard_goal.0 * 512 + 256, courtyard_goal.1 * 512 + 256),
    };
    let unpatched_search = search(
        &unpatched_cells,
        &NoFire,
        &mut req,
        rampart_start,
        courtyard_goal,
    )
    .unwrap();
    if let Some((nodes, end)) = unpatched_search {
        assert_ne!(
            req.flags & 1,
            0,
            "unpatched search must not reach courtyard"
        );
        assert!(
            i32::from(nodes[end].x) < 10,
            "archer must stay trapped on rampart before patching"
        );
    }

    let mut lip_req = PathRequest {
        flags: 0,
        impassable: archer_impassable,
        object: -1,
        start: (stair_lip.0 * 512 + 256, stair_lip.1 * 512 + 256),
        goal: (courtyard_goal.0 * 512 + 256, courtyard_goal.1 * 512 + 256),
    };
    assert_eq!(
        new_path(&unpatched_cells, &NoFire, &mut lip_req, Some(128)).unwrap(),
        NewPath::Retry
    );

    let empty_m2 = TagArchive::from_monolith_tags("m2", Vec::new()).unwrap();
    let empty_m3 = TagArchive::from_monolith_tags("m3", Vec::new()).unwrap();
    let (_, patched_mesh, summary) = patch_m3_mesh_for_m2(
        &raw,
        FourCC(*b"ramp"),
        &empty_m2,
        &empty_m3,
        M3PatchOptions::default(),
    )
    .unwrap();
    assert_eq!(summary.remapped_sloped_cells, 12);

    let patched_cells = MeshCells::from_mesh(&patched_mesh);

    let mut patched_req = PathRequest {
        flags: 0,
        impassable: archer_impassable,
        object: -1,
        start: (rampart_start.0 * 512 + 256, rampart_start.1 * 512 + 256),
        goal: (courtyard_goal.0 * 512 + 256, courtyard_goal.1 * 512 + 256),
    };
    let (nodes, end) = search(
        &patched_cells,
        &NoFire,
        &mut patched_req,
        rampart_start,
        courtyard_goal,
    )
    .unwrap()
    .expect("archer must find path down remapped stairs");
    assert_eq!(
        patched_req.flags & 1,
        0,
        "patched path must reach courtyard"
    );
    assert_eq!(
        (i32::from(nodes[end].x), i32::from(nodes[end].y)),
        courtyard_goal
    );

    let mut patched_lip_req = PathRequest {
        flags: 0,
        impassable: archer_impassable,
        object: -1,
        start: (stair_lip.0 * 512 + 256, stair_lip.1 * 512 + 256),
        goal: (courtyard_goal.0 * 512 + 256, courtyard_goal.1 * 512 + 256),
    };
    match new_path(&patched_cells, &NoFire, &mut patched_lip_req, Some(128)).unwrap() {
        NewPath::Path(path) => {
            assert_eq!(patched_lip_req.flags & 1, 0);
            assert!(
                path.point.0 > stair_lip.0 * 512 + 256,
                "path must advance down the stairs toward courtyard"
            );
        }
        NewPath::Retry => panic!("archer must not be blocked at stair lip after patching"),
    }
}
