use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_common::plugin_registry::{ArchiveKind, RegistryError, validate_resolved_addrs};
use mandrake_common::report::{Sha256, hex_encode};
use mandrake_session::plugin_fetch::{MissingPluginSpec, PluginFetchConfirmItem};

use super::console::{apply_plugins_peer_uploads_args, apply_plugins_registry_args};
use super::http::{build_fetch_agent, http_get_with_redirects};
use super::install::download_and_install_item_with_policy;
use super::resolve::{
    ResolvePluginsOutcome, resolve_missing_plugins_with_peer_and_policy,
    resolve_missing_plugins_with_policy, resolve_peer_socket,
};
use super::{FetchSecurityPolicy, PeerQueryTarget, wasm};

const TEST_CAP: u64 = 4 * 1024 * 1024;

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mandrake-plugin-fetch-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_encode(&h.finalize())
}

fn synthetic_myth2_plugin(name: &str, checksum: u32) -> Vec<u8> {
    let header = mandrake_tag::SBMonoHeader {
        r#type: mandrake_tag::tag_files::TYPE_PLUGIN,
        version: 1,
        name: mandrake_tag::encode_c_string(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 1,
        checksum: checksum.to_be_bytes(),
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: mandrake_tag::SBMonoHeader::SIG_MTH2,
    };
    let tag = mandrake_tag::MonolithTag {
        header: mandrake_tag::SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: mandrake_tag::encode_c_string("test"),
            tag_type: FourCC(*b"stli"),
            tag_id: FourCC(*b"test"),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version: 1,
            destination: -1,
            owner_index: -1,
            signature: mandrake_tag::SBTagHeader::SIGNATURE,
        },
        data: b"synthetic-data".to_vec(),
    };
    mandrake_tag::write_monolith(&header, &[], &[tag]).expect("write monolith")
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for &(name, data) in entries {
        let local_off = out.len() as u32;
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let len = data.len() as u32;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&((0o100644u32) << 16).to_le_bytes());
        cd.extend_from_slice(&local_off.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }
    let cd_off = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[derive(Clone)]
struct MockRoute {
    path: String,
    status: u16,
    body: Vec<u8>,
    headers: Vec<(String, String)>,
    omit_content_length: bool,
}

fn spawn_mock_server(
    routes: Vec<MockRoute>,
    requests: usize,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = std::thread::spawn(move || {
        for _ in 0..requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            loop {
                let mut h = String::new();
                match reader.read_line(&mut h) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if h == "\r\n" || h == "\n" => break,
                    Ok(_) => {}
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            let route = routes
                .iter()
                .find(|r| r.path == path)
                .cloned()
                .unwrap_or(MockRoute {
                    path: "/404".to_owned(),
                    status: 404,
                    body: b"not found".to_vec(),
                    headers: Vec::new(),
                    omit_content_length: false,
                });
            let mut head = format!("HTTP/1.1 {} Test\r\n", route.status);
            if !route.omit_content_length {
                head.push_str(&format!("Content-Length: {}\r\n", route.body.len()));
            }
            for (k, v) in route.headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("Connection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&route.body);
            let _ = stream.flush();
        }
    });
    (base, handle)
}

fn dir_entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn e2e_raw_plugin_happy_path_verifies_and_leaves_no_staging_files() {
    let dir = temp_dir("raw-ok");
    let game_dir = dir.join("game");
    let cache_path = dir.join("cache/reg.json");
    fs::create_dir_all(game_dir.join("plugins")).unwrap();

    let plug_bytes = synthetic_myth2_plugin("Desert Storm", 0x1122_3344);
    let plug_sha = sha256_hex_bytes(&plug_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let manifest_json = format!(
        r#"{{
  "schema_version": 1,
  "entries": [{{
    "name": "Desert Storm",
    "checksum": "0x11223344",
    "sha256": "{plug_sha}",
    "size_bytes": {},
    "url": "{base}/files/Desert%20Storm.plug",
    "archive_kind": "raw"
  }}]
}}"#,
        plug_bytes.len()
    )
    .into_bytes();

    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            loop {
                let mut h = String::new();
                match reader.read_line(&mut h) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if h == "\r\n" || h == "\n" => break,
                    Ok(_) => {}
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/");
            let body = if path == "/registry.json" {
                &manifest_json
            } else {
                &plug_bytes
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }
    });

    let policy = FetchSecurityPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
    let specs = vec![MissingPluginSpec {
        name: b"Desert Storm".to_vec(),
        checksum: 0x1122_3344,
        url: Vec::new(),
    }];
    let ResolvePluginsOutcome {
        items,
        unavailable,
        error: err,
    } = resolve_missing_plugins_with_policy(
        &format!("{base}/registry.json"),
        Some(&cache_path),
        None,
        &specs,
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(unavailable.is_empty());
    assert!(err.is_none());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].target_filename, "Desert Storm.plug");
    assert!(cache_path.is_file());

    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let installed = download_and_install_item_with_policy(
        &game_dir,
        &items[0],
        TEST_CAP,
        &policy,
        &cancel,
        &mut |done, total| progress.push((done, total)),
    )
    .expect("raw plugin install");
    let _ = server.join();

    assert!(!progress.is_empty());
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].verified.plugin_name, "Desert Storm");
    assert_eq!(installed[0].verified.checksum, 0x1122_3344);
    assert_eq!(
        dir_entries(&game_dir.join("plugins")),
        vec!["Desert Storm.plug".to_owned()]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_zip_without_override_filename_preserves_member_name_and_skips_docs() {
    let dir = temp_dir("zip-ok");
    let game_dir = dir.join("game");
    let sidecar = dir.join("plugin-registry.json");
    fs::create_dir_all(game_dir.join("plugins")).unwrap();

    let plug_bytes = synthetic_myth2_plugin("Winter Siege", 0xABCD_EF01);
    let zip_bytes = build_stored_zip(&[
        ("readme.txt", b"Thanks for downloading"),
        ("nested/Winter Siege", &plug_bytes),
    ]);
    let zip_sha = sha256_hex_bytes(&zip_bytes);

    let (base, server) = spawn_mock_server(
        vec![MockRoute {
            path: "/pack.zip".to_owned(),
            status: 200,
            body: zip_bytes.clone(),
            headers: Vec::new(),
            omit_content_length: false,
        }],
        1,
    );

    fs::write(
        &sidecar,
        format!(
            r#"{{
  "schema_version": 1,
  "entries": [{{
    "name": "Winter Siege",
    "checksum": "0xabcdef01",
    "sha256": "{zip_sha}",
    "size_bytes": {},
    "url": "{base}/pack.zip",
    "archive_kind": "zip"
  }}]
}}"#,
            zip_bytes.len()
        ),
    )
    .unwrap();

    let policy = FetchSecurityPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
    let resolved = resolve_missing_plugins_with_policy(
        "",
        None,
        Some(&sidecar),
        &[MissingPluginSpec {
            name: b"Winter Siege".to_vec(),
            checksum: 0xABCD_EF01,
            url: Vec::new(),
        }],
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert_eq!(resolved.items.len(), 1);
    assert_eq!(resolved.items[0].target_filename, "");

    let cancel = AtomicBool::new(false);
    let installed = download_and_install_item_with_policy(
        &game_dir,
        &resolved.items[0],
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .expect("zip plugin install");
    let _ = server.join();

    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].verified.plugin_name, "Winter Siege");
    assert_eq!(
        dir_entries(&game_dir.join("plugins")),
        vec!["Winter Siege".to_owned()]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_autofetch_refuses_clobbering_case_colliding_plugin_with_different_checksum() {
    let dir = temp_dir("no-clobber-ci");
    let game_dir = dir.join("game");
    let plugins_dir = game_dir.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let existing_v1 = synthetic_myth2_plugin("Chimera", 0x1111_1111);
    fs::write(plugins_dir.join("chimera"), &existing_v1).unwrap();

    let incoming_v2 = synthetic_myth2_plugin("Chimera", 0x2222_2222);
    let incoming_sha = sha256_hex_bytes(&incoming_v2);
    let policy = FetchSecurityPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
    let cancel = AtomicBool::new(false);

    let err = download_and_install_item_with_policy(
        &game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Chimera".to_owned(),
            plugin_checksum: 0x2222_2222,
            source_url: "http://127.0.0.1:9/Chimera".to_owned(),
            sha256: incoming_sha,
            size_bytes: incoming_v2.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Chimera".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(err.contains("overwrite"), "{err}");
    assert!(err.contains("0x11111111"), "{err}");
    assert_eq!(fs::read(plugins_dir.join("chimera")).unwrap(), existing_v1);
    assert_eq!(dir_entries(&plugins_dir), vec!["chimera".to_owned()]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_rejects_sha256_mismatch_myth_checksum_mismatch_and_zip_slip() {
    let dir = temp_dir("rejects");
    let game_dir = dir.join("game");
    fs::create_dir_all(game_dir.join("plugins")).unwrap();

    let valid_plug = synthetic_myth2_plugin("Real Plugin", 0x2233_4455);
    let valid_sha = sha256_hex_bytes(&valid_plug);

    let mut bad_bytes = valid_plug.clone();
    let last = bad_bytes.len() - 1;
    bad_bytes[last] ^= 0xff;

    let wrong_csum_plug = synthetic_myth2_plugin("Real Plugin", 0x9999_9999);
    let wrong_csum_sha = sha256_hex_bytes(&wrong_csum_plug);

    let slip_zip = build_stored_zip(&[("../../evil.plug", &valid_plug)]);
    let slip_sha = sha256_hex_bytes(&slip_zip);

    let (base, server) = spawn_mock_server(
        vec![
            MockRoute {
                path: "/badsha.plug".to_owned(),
                status: 200,
                body: bad_bytes.clone(),
                headers: Vec::new(),
                omit_content_length: false,
            },
            MockRoute {
                path: "/wrongcsum.plug".to_owned(),
                status: 200,
                body: wrong_csum_plug.clone(),
                headers: Vec::new(),
                omit_content_length: false,
            },
            MockRoute {
                path: "/slip.zip".to_owned(),
                status: 200,
                body: slip_zip.clone(),
                headers: Vec::new(),
                omit_content_length: false,
            },
        ],
        3,
    );

    let policy = FetchSecurityPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
    let cancel = AtomicBool::new(false);

    let err_sha = download_and_install_item_with_policy(
        &game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Bad Sha".to_owned(),
            plugin_checksum: 0x2233_4455,
            source_url: format!("{base}/badsha.plug"),
            sha256: valid_sha,
            size_bytes: bad_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Bad Sha.plug".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(err_sha.contains("SHA-256"), "{err_sha}");

    let err_csum = download_and_install_item_with_policy(
        &game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Wrong Csum".to_owned(),
            plugin_checksum: 0x2233_4455,
            source_url: format!("{base}/wrongcsum.plug"),
            sha256: wrong_csum_sha,
            size_bytes: wrong_csum_plug.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Wrong Csum.plug".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(err_csum.contains("checksum"), "{err_csum}");

    let err_slip = download_and_install_item_with_policy(
        &game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Slip".to_owned(),
            plugin_checksum: 0x2233_4455,
            source_url: format!("{base}/slip.zip"),
            sha256: slip_sha,
            size_bytes: slip_zip.len() as u64,
            archive_kind: ArchiveKind::Zip,
            checksum_mismatch_warning: None,
            target_filename: "Slip.plug".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(!err_slip.is_empty());

    let _ = server.join();
    assert!(dir_entries(&game_dir.join("plugins")).is_empty());
    assert!(!dir.join("evil.plug").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_security_policy_rejects_non_https_host_redirects_ssrf_and_size_caps() {
    let prod =
        FetchSecurityPolicy::production(mandrake_common::plugin_registry::default_allowed_hosts());
    assert!(
        prod.validate_url("http://tain.totalcodex.net/a.plug")
            .unwrap_err()
            .contains("HTTPS")
    );
    assert!(
        prod.validate_url("https://untrusted.example.org/a.plug")
            .unwrap_err()
            .contains("allowed_hosts")
    );
    assert!(
        prod.validate_url("https://tain.totalcodex.net/a.plug")
            .is_ok()
    );

    for ip in [
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6("fd00::1".parse().unwrap()),
    ] {
        assert_eq!(
            validate_resolved_addrs(&[SocketAddr::new(ip, 443)], false),
            Err(RegistryError::SsrfBlocked(ip.to_string()))
        );
    }

    let dir = temp_dir("cap-redirect");
    let game_dir = dir.join("game");
    fs::create_dir_all(game_dir.join("plugins")).unwrap();

    let oversize = vec![b'x'; 8192];
    let oversize_sha = sha256_hex_bytes(&oversize);
    let (base, server) = spawn_mock_server(
        vec![
            MockRoute {
                path: "/redir".to_owned(),
                status: 302,
                body: Vec::new(),
                headers: vec![(
                    "Location".to_owned(),
                    "https://evil.example.org/evil.plug".to_owned(),
                )],
                omit_content_length: false,
            },
            MockRoute {
                path: "/stream_big.plug".to_owned(),
                status: 200,
                body: oversize.clone(),
                headers: Vec::new(),
                omit_content_length: true,
            },
        ],
        2,
    );

    let policy = FetchSecurityPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
    let agent = build_fetch_agent(&policy, 5);
    let err_redir = http_get_with_redirects(&agent, &format!("{base}/redir"), &policy).unwrap_err();
    assert!(err_redir.contains("allowed_hosts"), "{err_redir}");

    let cancel = AtomicBool::new(false);
    let err_cap = download_and_install_item_with_policy(
        &game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Oversize".to_owned(),
            plugin_checksum: 0x1,
            source_url: format!("{base}/stream_big.plug"),
            sha256: oversize_sha,
            size_bytes: 0,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Oversize.plug".to_owned(),
        },
        1024,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(err_cap.contains("cap"), "{err_cap}");

    let _ = server.join();
    assert!(dir_entries(&game_dir.join("plugins")).is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sidecar_manifest_lookup_mismatch_rejection_cap_filtering_and_console_commands() {
    let dir = temp_dir("sidecar-cmd");
    let conf_path = dir.join("mandrake.toml");
    fs::write(&conf_path, "[display]\nfog = \"on\"\n").unwrap();

    let sidecar_json = dir.join("plugin_registry.json");
    fs::write(&sidecar_json, b"{\"schema_version\":1,\"entries\":[]}").unwrap();
    assert_eq!(
        crate::settings::plugin_registry_sidecar_path(Some(&conf_path)),
        Some(sidecar_json)
    );

    let sidecar_toml = dir.join("plugin-registry.toml");
    let plug_bytes = synthetic_myth2_plugin("Sidecar Mod", 0x5566_7788);
    let plug_sha = sha256_hex_bytes(&plug_bytes);

    fs::write(
        &sidecar_toml,
        format!(
            r#"schema_version = 1

[[entries]]
name = "Sidecar Mod"
checksum = "0x55667788"
sha256 = "{plug_sha}"
size_bytes = {}
url = "https://github.com/example/sidecar.plug"
archive_kind = "raw"

[[entries]]
name = "Huge Mod"
checksum = "0x99887766"
sha256 = "{plug_sha}"
size_bytes = 104857600
url = "https://github.com/example/huge.plug"
archive_kind = "raw"
"#,
            plug_bytes.len()
        ),
    )
    .unwrap();
    assert_eq!(
        crate::settings::plugin_registry_sidecar_path(Some(&conf_path)),
        Some(sidecar_toml.clone())
    );

    let policy =
        FetchSecurityPolicy::production(mandrake_common::plugin_registry::default_allowed_hosts());
    let ResolvePluginsOutcome {
        items,
        unavailable,
        error: err,
    } = resolve_missing_plugins_with_policy(
        "",
        None,
        Some(&sidecar_toml),
        &[MissingPluginSpec {
            name: b"Different Displayed Name".to_vec(),
            checksum: 0x5566_7788,
            url: Vec::new(),
        }],
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(unavailable.is_empty());
    assert!(err.is_none());
    assert_eq!(items[0].plugin_name, "Sidecar Mod");

    let mismatch_outcome = resolve_missing_plugins_with_policy(
        "",
        None,
        Some(&sidecar_toml),
        &[MissingPluginSpec {
            name: b"sidecar mod".to_vec(),
            checksum: 0x0102_0304,
            url: Vec::new(),
        }],
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(
        mismatch_outcome.items.is_empty(),
        "checksum mismatch must never be offered as installable"
    );
    assert!(
        mismatch_outcome.unavailable[0].contains("0x01020304")
            && mismatch_outcome.unavailable[0].contains("0x55667788"),
        "{:?}",
        mismatch_outcome.unavailable
    );

    let oversize_outcome = resolve_missing_plugins_with_policy(
        "",
        None,
        Some(&sidecar_toml),
        &[MissingPluginSpec {
            name: b"Huge Mod".to_vec(),
            checksum: 0x9988_7766,
            url: Vec::new(),
        }],
        1024 * 1024,
        &policy,
    )
    .unwrap();
    assert!(oversize_outcome.items.is_empty());
    assert!(
        oversize_outcome.unavailable[0].contains("exceeds size limit"),
        "{:?}",
        oversize_outcome.unavailable
    );

    let mut cfg = mandrake_conf::plugin_settings::PluginsSettings::default();
    assert!(
        apply_plugins_registry_args(
            &mut cfg,
            Some(&conf_path),
            &[
                "url".to_owned(),
                "http://tain.totalcodex.net/r.json".to_owned()
            ],
            true
        )
        .is_err()
    );
    assert!(
        apply_plugins_registry_args(
            &mut cfg,
            Some(&conf_path),
            &[
                "url".to_owned(),
                "https://tain.totalcodex.net/r.json".to_owned()
            ],
            true
        )
        .is_ok()
    );
    assert!(
        apply_plugins_registry_args(
            &mut cfg,
            Some(&conf_path),
            &["auto".to_owned(), "off".to_owned()],
            true
        )
        .is_ok()
    );
    let saved_toml = fs::read_to_string(&conf_path).unwrap();
    assert!(saved_toml.contains("fog = \"on\""));
    let reread = mandrake_conf::plugin_settings::read_plugins_settings(&saved_toml);
    assert!(!reread.auto_fetch);
    assert_eq!(reread.registry_url, "https://tain.totalcodex.net/r.json");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wasm_base_urls_port_comparison_peer_socket_guard_and_zero_copy_shared_verify() {
    use crate::metaserver::WebOrigin;

    let local_8080 = WebOrigin::from_location("http:", "localhost:8080");
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(
            Some("ws://localhost:8080/metaserver"),
            Some(&local_8080)
        ),
        vec!["/plugins/", "/api/plugins/"]
    );
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(
            Some("ws://localhost:9090/metaserver"),
            Some(&local_8080)
        ),
        vec![
            "/plugins/",
            "/api/plugins/",
            "http://localhost:9090/plugins/"
        ]
    );

    let prod_https = WebOrigin::from_location("https:", "play.example.com");
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(Some("wss://play.example.com/ms"), Some(&prod_https)),
        vec!["/plugins/", "/api/plugins/"]
    );
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(
            Some("wss://play.example.com:8443/ms"),
            Some(&prod_https)
        ),
        vec![
            "/plugins/",
            "/api/plugins/",
            "https://play.example.com:8443/plugins/"
        ]
    );
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(
            Some("ws://meta.example.com:8080/ms"),
            Some(&prod_https)
        ),
        vec!["/plugins/", "/api/plugins/"]
    );

    let ipv6_origin = WebOrigin::from_location("http:", "[::1]:8080");
    assert_eq!(
        wasm::resolve_wasm_plugin_base_urls(Some("ws://[::1]:9090/ms"), Some(&ipv6_origin)),
        vec!["/plugins/", "/api/plugins/", "http://[::1]:9090/plugins/"]
    );

    assert!(
        resolve_peer_socket(&PeerQueryTarget::HostPort {
            host: "127.0.0.1".to_owned(),
            port: 3453,
            allow_private: false,
        })
        .is_none()
    );
    assert!(
        resolve_peer_socket(&PeerQueryTarget::HostPort {
            host: "192.168.1.25".to_owned(),
            port: 3453,
            allow_private: false,
        })
        .is_none()
    );
    assert_eq!(
        resolve_peer_socket(&PeerQueryTarget::HostPort {
            host: "127.0.0.1".to_owned(),
            port: 3453,
            allow_private: true,
        }),
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3453))
    );

    let raw = synthetic_myth2_plugin("Shared Verify", 0xABCD_1234);
    let ptr = raw.as_ptr();
    let shared = Arc::new(raw);
    let verified =
        wasm::verify_myth2_plugin_shared_type1(&shared, "Shared Verify", 0xABCD_1234, TEST_CAP)
            .unwrap();
    assert_eq!(verified.checksum, 0xABCD_1234);
    let recovered = Arc::try_unwrap(shared).expect("single owner after verification");
    assert_eq!(recovered.as_ptr(), ptr, "buffer must not be reallocated");
}

fn spawn_m2pt_host_with_plugin(
    name: &str,
    bytes: &[u8],
    checksum: u32,
    allow_peer_uploads: bool,
) -> (
    PathBuf,
    SocketAddr,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
    Arc<mandrake_net::plugin_transfer::PeerPluginHostState>,
) {
    let dir = temp_dir("m2pt-e2e");
    let plugins_dir = dir.join("host/plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    let plug_path = plugins_dir.join(name);
    fs::write(&plug_path, bytes).unwrap();

    let mut parameters = mandrake_net::game_description::GameParameters::read(
        &[0; mandrake_net::game_description::PARAMETERS_SIZE],
    );
    parameters.max_players = 4;
    parameters.mesh = *b"wabe";
    let desc = mandrake_net::game_description::GameDescription {
        parameters,
        plugins: mandrake_net::game_description::PluginList::default(),
        foundation_checksum: 0,
        field_230: 0,
        flags: 0,
        player_count: 0,
        game_name: b"M2PT Client Test".to_vec(),
        map_name: Vec::new(),
    };
    let host_opts = mandrake_net::endpoint::HostOptions {
        player: mandrake_net::player_data::JoinRequest {
            name: b"Host".to_vec(),
            password: Vec::new(),
            player: mandrake_net::player_data::PlayerData::new(b"Host", b"Team", [0; 8]),
        },
        password: Vec::new(),
        description: desc,
    };
    let mut endpoint = mandrake_net::endpoint::Endpoint::host_at(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        host_opts,
        0,
    )
    .unwrap();
    endpoint.set_peer_plugin_config(mandrake_net::plugin_transfer::PeerPluginServerConfig {
        allow_peer_uploads,
        ..Default::default()
    });
    let cache = mandrake_net::plugin_transfer::HostPluginHashCache::default();
    if let Ok(shared) = cache.load_shared_plugin(name.to_owned(), checksum, plug_path, TEST_CAP) {
        endpoint.set_peer_shared_plugins(vec![shared]);
    }
    let state = endpoint.peer_plugins_state().unwrap();
    let addr = endpoint.listen_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let started = std::time::Instant::now();
    let handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Acquire) {
            let _ = endpoint.poll(started.elapsed().as_millis() as u64);
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    (dir, addr, stop, handle, state)
}

#[test]
fn e2e_peer_m2pt_resolves_installs_verifies_and_refuses_overwrite() {
    let plug_bytes = synthetic_myth2_plugin("Custom Arena", 0x55AA_66BB);
    let (dir, addr, stop, handle, state) =
        spawn_m2pt_host_with_plugin("Custom Arena", &plug_bytes, 0x55AA_66BB, true);
    let client_game_dir = dir.join("client");
    fs::create_dir_all(client_game_dir.join("plugins")).unwrap();

    let policy = FetchSecurityPolicy::production(Vec::new());
    let specs = vec![MissingPluginSpec {
        name: b"Custom Arena".to_vec(),
        checksum: 0x55AA_66BB,
        url: Vec::new(),
    }];
    let resolved = resolve_missing_plugins_with_peer_and_policy(
        Some(&PeerQueryTarget::Socket(addr)),
        "",
        None,
        None,
        &specs,
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(resolved.unavailable.is_empty());
    assert_eq!(resolved.items.len(), 1);
    assert!(resolved.items[0].source_url.starts_with("m2pt://"));

    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let installed = download_and_install_item_with_policy(
        &client_game_dir,
        &resolved.items[0],
        TEST_CAP,
        &policy,
        &cancel,
        &mut |done, tot| progress.push((done, tot)),
    )
    .expect("M2PT peer plugin download & install");
    assert!(!progress.is_empty());
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].verified.checksum, 0x55AA_66BB);
    assert_eq!(
        dir_entries(&client_game_dir.join("plugins")),
        vec!["Custom Arena".to_owned()]
    );

    let overwrite_err = download_and_install_item_with_policy(
        &client_game_dir,
        &resolved.items[0],
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(overwrite_err.contains("overwrite"), "{overwrite_err}");

    state.set_config(mandrake_net::plugin_transfer::PeerPluginServerConfig {
        allow_peer_uploads: false,
        ..Default::default()
    });
    let disabled = resolve_missing_plugins_with_peer_and_policy(
        Some(&PeerQueryTarget::Socket(addr)),
        "",
        None,
        None,
        &specs,
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(disabled.items.is_empty());
    assert!(
        disabled
            .error
            .as_deref()
            .is_some_and(|e| e.contains("disabled")),
        "{:?}",
        disabled.error
    );

    stop.store(true, Ordering::Release);
    let _ = handle.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_peer_m2pt_rejects_stock_traversal_sha_mismatch_wrong_type_size_cap_and_185_host() {
    let valid_bytes = synthetic_myth2_plugin("Custom Arena", 0x3344_5566);
    let valid_sha = sha256_hex_bytes(&valid_bytes);
    let dir = temp_dir("m2pt-sec");
    let client_game_dir = dir.join("client");
    fs::create_dir_all(client_game_dir.join("plugins")).unwrap();
    let policy = FetchSecurityPolicy::production(Vec::new());
    let cancel = AtomicBool::new(false);

    let traversal = download_and_install_item_with_policy(
        &client_game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Evil".to_owned(),
            plugin_checksum: 0x3344_5566,
            source_url: "m2pt://127.0.0.1:9/33445566".to_owned(),
            sha256: valid_sha.clone(),
            size_bytes: valid_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "../Evil".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(!traversal.is_empty());

    let stock = download_and_install_item_with_policy(
        &client_game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Patch 1.5".to_owned(),
            plugin_checksum: 0x3344_5566,
            source_url: "m2pt://127.0.0.1:9/33445566".to_owned(),
            sha256: valid_sha.clone(),
            size_bytes: valid_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Patch 1.5".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(stock.contains("protected"), "{stock}");

    let (hdir, addr, stop, handle, _) =
        spawn_m2pt_host_with_plugin("Custom Arena", &valid_bytes, 0x3344_5566, true);
    let cap_err = download_and_install_item_with_policy(
        &client_game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Custom Arena".to_owned(),
            plugin_checksum: 0x3344_5566,
            source_url: format!("m2pt://{addr}/33445566"),
            sha256: valid_sha,
            size_bytes: valid_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Custom Arena".to_owned(),
        },
        16,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(cap_err.contains("cap"), "{cap_err}");
    stop.store(true, Ordering::Release);
    let _ = handle.join();
    let _ = fs::remove_dir_all(&hdir);

    let wrong_sha = download_and_install_item_with_policy(
        &client_game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Custom Arena".to_owned(),
            plugin_checksum: 0x3344_5566,
            source_url: "m2pt://127.0.0.1:9/33445566".to_owned(),
            sha256: "00".repeat(32),
            size_bytes: valid_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Custom Arena".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(!wrong_sha.is_empty());

    let iface_header = mandrake_tag::SBMonoHeader {
        r#type: mandrake_tag::tag_files::TYPE_INTERFACE,
        version: 1,
        name: mandrake_tag::encode_c_string("Bad Interface"),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 1,
        checksum: 0x7788_9900u32.to_be_bytes(),
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: mandrake_tag::SBMonoHeader::SIG_MTH2,
    };
    let iface_tag = mandrake_tag::MonolithTag {
        header: mandrake_tag::SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: mandrake_tag::encode_c_string("test"),
            tag_type: FourCC(*b"stli"),
            tag_id: FourCC(*b"test"),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version: 1,
            destination: -1,
            owner_index: -1,
            signature: mandrake_tag::SBTagHeader::SIGNATURE,
        },
        data: b"iface".to_vec(),
    };
    let iface_bytes = mandrake_tag::write_monolith(&iface_header, &[], &[iface_tag]).unwrap();
    let iface_sha = sha256_hex_bytes(&iface_bytes);
    let (idir, iaddr, istop, ihandle, _) =
        spawn_m2pt_host_with_plugin("Bad Interface", &iface_bytes, 0x7788_9900, true);
    let iface_err = download_and_install_item_with_policy(
        &client_game_dir,
        &PluginFetchConfirmItem {
            plugin_name: "Bad Interface".to_owned(),
            plugin_checksum: 0x7788_9900,
            source_url: format!("m2pt://{iaddr}/77889900"),
            sha256: iface_sha,
            size_bytes: iface_bytes.len() as u64,
            archive_kind: ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Bad Interface".to_owned(),
        },
        TEST_CAP,
        &policy,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(iface_err.contains("non-plugin"), "{iface_err}");
    istop.store(true, Ordering::Release);
    let _ = ihandle.join();
    let _ = fs::remove_dir_all(&idir);
    assert!(!client_game_dir.join("plugins/Bad Interface").exists());

    let legacy = TcpListener::bind("127.0.0.1:0").unwrap();
    let legacy_addr = legacy.local_addr().unwrap();
    let legacy_thread = std::thread::spawn(move || {
        if let Ok((mut s, _)) = legacy.accept() {
            let mut req = [0u8; 32];
            let _ = s.read(&mut req);
            let _ = s.write_all(&[0x00, 0x00, 0x86, 0x9F]);
            let _ = s.flush();
        }
    });
    let legacy_res = resolve_missing_plugins_with_peer_and_policy(
        Some(&PeerQueryTarget::Socket(legacy_addr)),
        "",
        None,
        None,
        &[MissingPluginSpec {
            name: b"Custom Arena".to_vec(),
            checksum: 0x3344_5566,
            url: Vec::new(),
        }],
        TEST_CAP,
        &policy,
    )
    .unwrap();
    assert!(legacy_res.items.is_empty());
    let _ = legacy_thread.join();

    let toml_path = dir.join("mandrake.toml");
    fs::write(&toml_path, "[plugins]\nauto_fetch = true\n").unwrap();
    let mut cfg = mandrake_conf::plugin_settings::PluginsSettings::default();
    let (changed, msg) =
        apply_plugins_peer_uploads_args(&mut cfg, Some(&toml_path), &["on".to_owned()]).unwrap();
    assert!(changed);
    assert!(msg.contains("on"));
    assert!(
        mandrake_conf::plugin_settings::read_plugins_settings_file(&toml_path).allow_peer_uploads
    );

    let _ = fs::remove_dir_all(&dir);
}
