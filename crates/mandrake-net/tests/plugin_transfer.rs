#![cfg(not(target_arch = "wasm32"))]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mandrake_common::report::Sha256;
use mandrake_net::endpoint::{Endpoint, Event, HostOptions};
use mandrake_net::game_description::{
    GameDescription, GameParameters, PARAMETERS_SIZE, PluginList,
};
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_net::plugin_transfer::{
    HostPluginHashCache, HostSharedPlugin, M2PT_MAGIC, M2PT_MAX_HASH_CACHE_ENTRIES,
    M2PT_QUERY_TIMEOUT, OfferedPlugin, PeerPluginHostState, PeerPluginServerConfig, PeerRequest,
    PeerResponse, PeerTransferError, PeerTransferErrorCode, encode_request, encode_response,
    fetch_peer_plugin_to_writer, handle_incoming_m2pt, query_peer_plugins, read_request,
    read_response_header,
};

fn test_temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "m2-m2pt-{label}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn host_with_opts(allow_peer_uploads: bool) -> Endpoint {
    let mut parameters = GameParameters::read(&[0; PARAMETERS_SIZE]);
    parameters.max_players = 4;
    parameters.mesh = *b"wabe";
    let desc = GameDescription {
        parameters,
        plugins: PluginList::default(),
        foundation_checksum: 0,
        field_230: 0,
        flags: 0,
        player_count: 0,
        game_name: b"M2PT Host".to_vec(),
        map_name: Vec::new(),
    };
    let ep = Endpoint::host_at(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        HostOptions {
            player: JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: PlayerData::new(b"Host", b"Team", [0; 8]),
            },
            password: Vec::new(),
            description: desc,
        },
        0,
    )
    .unwrap();
    ep.set_peer_plugin_config(PeerPluginServerConfig {
        allow_peer_uploads,
        max_upload_bytes_per_sec: 0,
        ..PeerPluginServerConfig::default()
    });
    ep
}

#[test]
fn wire_request_and_response_round_trip() {
    let req = PeerRequest::Query {
        checksums: vec![0x1122_3344, 0xdead_beef],
    };
    let bytes = encode_request(&req).unwrap();
    let decoded = read_request(&mut &bytes[..]).unwrap();
    assert_eq!(decoded, req);

    let fetch = PeerRequest::Fetch {
        checksum: 0x5566_7788,
    };
    let f_bytes = encode_request(&fetch).unwrap();
    assert_eq!(read_request(&mut &f_bytes[..]).unwrap(), fetch);

    let offer = PeerResponse::Offer {
        plugins: vec![OfferedPlugin {
            name: "Desert Mod".to_owned(),
            checksum: 0x1122_3344,
            size_bytes: 4096,
            sha256: [0xab; 32],
        }],
    };
    let o_bytes = encode_response(&offer).unwrap();
    assert_eq!(read_response_header(&mut &o_bytes[..]).unwrap(), offer);
}

#[test]
fn unsafe_names_and_stock_archives_refused_in_offer_decode() {
    for bad_name in ["../../evil", "Patch 1.5", "small install", "CON", ".hidden"] {
        let encoded = encode_response(&PeerResponse::Offer {
            plugins: vec![OfferedPlugin {
                name: bad_name.to_owned(),
                checksum: 0x1234_5678,
                size_bytes: 1024,
                sha256: [1; 32],
            }],
        })
        .unwrap();
        let err = read_response_header(&mut &encoded[..]).unwrap_err();
        assert!(
            matches!(
                err,
                PeerTransferError::UnsafeFilename(_) | PeerTransferError::ProtectedArchive(_)
            ),
            "expected refusal for {bad_name}, got {err:?}"
        );
    }
}

#[test]
fn endpoint_shares_m2pt_and_normal_myth2_joins_on_same_port() {
    let dir = test_temp_dir("same-port");
    let plugin_path = dir.join("Oasis Pack");
    let payload = vec![0x5a; 96 * 1024];
    std::fs::write(&plugin_path, &payload).unwrap();

    let shared =
        HostSharedPlugin::from_path("Oasis Pack".to_owned(), 0x2233_4455, plugin_path, 1 << 20)
            .unwrap();

    let mut host = host_with_opts(true);
    host.set_peer_shared_plugins(vec![shared.clone()]);
    let addr = host.listen_addr().unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let host_thread = std::thread::spawn(move || {
        let start = Instant::now();
        let mut joined_ok = false;
        while !stop_srv.load(Ordering::Acquire) {
            let now = start.elapsed().as_millis() as u64;
            host.poll(now);
            if host
                .as_host()
                .is_some_and(|h| h.topology().joined().count() >= 2)
            {
                joined_ok = true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        (host, joined_ok)
    });

    let offers = query_peer_plugins(addr, &[0x2233_4455, 0x9999_9999], M2PT_QUERY_TIMEOUT)
        .expect("query succeeds");
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].name, "Oasis Pack");
    assert_eq!(offers[0].checksum, 0x2233_4455);
    assert_eq!(offers[0].size_bytes, payload.len() as u64);
    assert_eq!(offers[0].sha256, shared.sha256);

    let cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    let mut last_progress = 0u64;
    let summary = fetch_peer_plugin_to_writer(
        addr,
        offers[0].checksum,
        &offers[0].sha256,
        offers[0].size_bytes,
        1 << 20,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut out,
        &mut |done, _| last_progress = done,
    )
    .expect("fetch succeeds");
    assert_eq!(summary.bytes_written, payload.len() as u64);
    assert_eq!(last_progress, payload.len() as u64);
    assert_eq!(out, payload);

    let mut joiner = Endpoint::join(
        addr,
        JoinRequest {
            name: b"Classic185".to_vec(),
            password: Vec::new(),
            player: PlayerData::new(b"Classic185", b"Team", [0; 8]),
        },
        0,
    )
    .unwrap();
    let start = Instant::now();
    let mut got_desc = false;
    while start.elapsed() < Duration::from_secs(3) {
        for ev in joiner.poll(start.elapsed().as_millis() as u64) {
            if matches!(ev, Event::Description(_)) {
                got_desc = true;
            }
        }
        if got_desc {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(got_desc, "normal Myth II handshake must pass untouched");

    stop.store(true, Ordering::Release);
    let (host, joined_ok) = host_thread.join().unwrap();
    assert!(joined_ok);
    host.leave();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn simulated_original_185_host_rejects_m2pt_without_hanging() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.write_all(&0xa635u16.to_be_bytes());
            let mut peek_req = [0u8; 4];
            let _ = s.read(&mut peek_req);
            let _ = s.shutdown(Shutdown::Both);
        }
    });
    let started = Instant::now();
    let err = query_peer_plugins(addr, &[0x1234_5678], Duration::from_secs(2)).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(err, PeerTransferError::UnsupportedHost);
    server.join().unwrap();
}

#[test]
fn peer_uploads_disabled_and_unlisted_and_oversized_and_corrupted_are_rejected() {
    let dir = test_temp_dir("rejections");
    let plugin_path = dir.join("Custom Arena");
    let bytes = vec![0x33; 4096];
    std::fs::write(&plugin_path, &bytes).unwrap();
    let shared =
        HostSharedPlugin::from_path("Custom Arena".to_owned(), 0xaaaa_bbbb, plugin_path, 65536)
            .unwrap();

    let mut host = host_with_opts(false);
    host.set_peer_shared_plugins(vec![shared.clone()]);
    let addr = host.listen_addr().unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let state = host.peer_plugins_state().unwrap();
    let host_thread = std::thread::spawn(move || {
        let mut t = 0u64;
        while !stop_srv.load(Ordering::Acquire) {
            host.poll(t);
            t += 2;
            std::thread::sleep(Duration::from_millis(2));
        }
        host
    });

    let err = query_peer_plugins(addr, &[0xaaaa_bbbb], M2PT_QUERY_TIMEOUT).unwrap_err();
    assert!(matches!(
        err,
        PeerTransferError::Remote {
            code: PeerTransferErrorCode::PeerUploadsDisabled,
            ..
        }
    ));
    let cancel = AtomicBool::new(false);
    let err = fetch_peer_plugin_to_writer(
        addr,
        0xaaaa_bbbb,
        &shared.sha256,
        shared.size_bytes,
        65536,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(
        err,
        PeerTransferError::Remote {
            code: PeerTransferErrorCode::PeerUploadsDisabled,
            ..
        }
    ));

    state.set_config(PeerPluginServerConfig {
        allow_peer_uploads: true,
        max_plugin_bytes: 65536,
        max_concurrent_uploads: 2,
        max_upload_bytes_per_sec: 0,
    });
    assert!(
        query_peer_plugins(addr, &[0xdead_0001], M2PT_QUERY_TIMEOUT)
            .unwrap()
            .is_empty()
    );
    let unlisted = fetch_peer_plugin_to_writer(
        addr,
        0xdead_0001,
        &shared.sha256,
        shared.size_bytes,
        65536,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(
        unlisted,
        PeerTransferError::Remote {
            code: PeerTransferErrorCode::NotFound,
            ..
        }
    ));

    let too_big = fetch_peer_plugin_to_writer(
        addr,
        0xaaaa_bbbb,
        &shared.sha256,
        shared.size_bytes,
        1024,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(too_big, PeerTransferError::TooLarge { .. }));

    let mut wrong_sha = shared.sha256;
    wrong_sha[0] ^= 0xff;
    let bad_sha = fetch_peer_plugin_to_writer(
        addr,
        0xaaaa_bbbb,
        &wrong_sha,
        shared.size_bytes,
        65536,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(bad_sha, PeerTransferError::Sha256Mismatch { .. }));

    assert!(matches!(
        HostSharedPlugin::from_path(
            "Patch 1.5".to_owned(),
            0xa45c_5dba,
            dir.join("Custom Arena"),
            65536,
        ),
        Err(PeerTransferError::ProtectedArchive(_))
    ));

    stop.store(true, Ordering::Release);
    let host = host_thread.join().unwrap();
    host.leave();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn disabled_host_rejects_partial_magic_only_peer_immediately_without_blocking() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(PeerPluginHostState::new(PeerPluginServerConfig {
        allow_peer_uploads: false,
        ..PeerPluginServerConfig::default()
    }));
    let srv_state = Arc::clone(&state);
    let srv = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        handle_incoming_m2pt(stream, &srv_state);
    });

    let started = Instant::now();
    let mut client = TcpStream::connect(addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(&M2PT_MAGIC).unwrap();
    client.flush().unwrap();
    let resp = read_response_header(&mut client).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "disabled host must not block 5s waiting for request body, elapsed {:?}",
        started.elapsed()
    );
    assert!(matches!(
        resp,
        PeerResponse::Error {
            code: PeerTransferErrorCode::PeerUploadsDisabled,
            ..
        }
    ));
    srv.join().unwrap();
}

#[test]
fn fetch_respects_header_timeout_and_cancels_stalled_body_within_poll_interval() {
    let stalled_header = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let header_addr = stalled_header.local_addr().unwrap();
    let hold_header = std::thread::spawn(move || {
        let (_stream, _) = stalled_header.accept().unwrap();
        std::thread::sleep(Duration::from_millis(450));
    });
    let cancel = AtomicBool::new(false);
    let expected_sha = Sha256::new().finalize();
    let started = Instant::now();
    let err = fetch_peer_plugin_to_writer(
        header_addr,
        0x1234_5678,
        &expected_sha,
        1024,
        65536,
        Duration::from_millis(120),
        &cancel,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "header read must honor caller timeout rather than 30s idle timeout: {:?}",
        started.elapsed()
    );
    assert_eq!(err, PeerTransferError::UnsupportedHost);
    hold_header.join().unwrap();

    let stalled_body = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let body_addr = stalled_body.local_addr().unwrap();
    let payload = vec![0x7b; 2048];
    let payload_len = payload.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(&payload);
    let sha = hasher.finalize();

    let stop_peer = Arc::new(AtomicBool::new(false));
    let stop_peer_srv = Arc::clone(&stop_peer);
    let srv = std::thread::spawn(move || {
        let (mut stream, _) = stalled_body.accept().unwrap();
        let _ = read_request(&mut stream).unwrap();
        let hdr = encode_response(&PeerResponse::FileData {
            checksum: 0x1234_5678,
            size_bytes: payload_len,
            sha256: sha,
        })
        .unwrap();
        stream.write_all(&hdr).unwrap();
        stream.write_all(&payload[..512]).unwrap();
        stream.flush().unwrap();
        while !stop_peer_srv.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(20));
        }
    });

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_flag);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let fetch_started = Instant::now();
    let err = fetch_peer_plugin_to_writer(
        body_addr,
        0x1234_5678,
        &sha,
        payload_len,
        65536,
        Duration::from_secs(5),
        &cancel_flag,
        &mut Vec::new(),
        &mut |_, _| {},
    )
    .unwrap_err();
    let elapsed = fetch_started.elapsed();
    assert_eq!(err, PeerTransferError::Cancelled);
    assert!(
        elapsed < Duration::from_millis(900),
        "cancelled stalled body transfer must exit within <= 500ms after cancel, took {elapsed:?}"
    );
    stop_peer.store(true, Ordering::Release);
    srv.join().unwrap();
}

#[test]
fn host_plugin_hash_cache_caps_entries_at_512() {
    let dir = test_temp_dir("hash-cache-cap");
    let cache = HostPluginHashCache::default();
    for i in 0..(M2PT_MAX_HASH_CACHE_ENTRIES + 40) {
        let path = dir.join(format!("Map {i}"));
        std::fs::write(&path, format!("payload-{i}").as_bytes()).unwrap();
        let shared = cache
            .load_shared_plugin(format!("Map {i}"), (i as u32) + 1, path, 65536)
            .unwrap();
        assert!(shared.size_bytes > 0);
        assert!(cache.len() <= M2PT_MAX_HASH_CACHE_ENTRIES);
    }
    assert_eq!(cache.len(), M2PT_MAX_HASH_CACHE_ENTRIES);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn endpoint_accept_outbound_stream_demuxes_m2pt_and_myth2_over_reverse_connect() {
    let dir = test_temp_dir("reverse-connect");
    let plugin_path = dir.join("Proxy Arena");
    let payload = vec![0x6c; 64 * 1024];
    std::fs::write(&plugin_path, &payload).unwrap();

    let shared =
        HostSharedPlugin::from_path("Proxy Arena".to_owned(), 0x3344_5566, plugin_path, 1 << 20)
            .unwrap();

    let mut host = host_with_opts(true);
    host.set_peer_shared_plugins(vec![shared.clone()]);

    let (outbound_tx, outbound_rx) = std::sync::mpsc::channel::<TcpStream>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let host_thread = std::thread::spawn(move || {
        let start = Instant::now();
        let mut joined_ok = false;
        while !stop_srv.load(Ordering::Acquire) {
            while let Ok(stream) = outbound_rx.try_recv() {
                assert!(host.accept_outbound_stream(stream));
            }
            let now = start.elapsed().as_millis() as u64;
            host.poll(now);
            if host
                .as_host()
                .is_some_and(|h| h.topology().joined().count() >= 2)
            {
                joined_ok = true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        (host, joined_ok)
    });

    // Simulate a metaserver host proxy: each inbound joiner connection triggers an outbound
    // TCP connection from the host and bridges the two streams.
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    proxy_listener.set_nonblocking(true).unwrap();
    let stop_proxy = Arc::clone(&stop);
    let proxy_thread = std::thread::spawn(move || {
        let mut relays = Vec::new();
        while !stop_proxy.load(Ordering::Acquire) {
            match proxy_listener.accept() {
                Ok((joiner_stream, _)) => {
                    joiner_stream.set_nonblocking(false).unwrap();
                    let back_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                    let back_addr = back_listener.local_addr().unwrap();
                    let host_outbound = TcpStream::connect(back_addr).unwrap();
                    let (proxy_host_stream, _) = back_listener.accept().unwrap();
                    if outbound_tx.send(host_outbound).is_err() {
                        break;
                    }
                    let mut j_read = joiner_stream.try_clone().unwrap();
                    let mut h_write = proxy_host_stream.try_clone().unwrap();
                    relays.push(std::thread::spawn(move || {
                        let _ = std::io::copy(&mut j_read, &mut h_write);
                        let _ = h_write.shutdown(Shutdown::Write);
                    }));
                    let mut h_read = proxy_host_stream;
                    let mut j_write = joiner_stream;
                    relays.push(std::thread::spawn(move || {
                        let _ = std::io::copy(&mut h_read, &mut j_write);
                        let _ = j_write.shutdown(Shutdown::Write);
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        relays
    });

    let offers = query_peer_plugins(proxy_addr, &[0x3344_5566, 0x9999_9999], M2PT_QUERY_TIMEOUT)
        .expect("M2PT query over reverse-connect succeeds");
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].name, "Proxy Arena");
    assert_eq!(offers[0].checksum, 0x3344_5566);
    assert_eq!(offers[0].size_bytes, payload.len() as u64);
    assert_eq!(offers[0].sha256, shared.sha256);

    let cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    let summary = fetch_peer_plugin_to_writer(
        proxy_addr,
        offers[0].checksum,
        &offers[0].sha256,
        offers[0].size_bytes,
        1 << 20,
        M2PT_QUERY_TIMEOUT,
        &cancel,
        &mut out,
        &mut |_, _| {},
    )
    .expect("M2PT fetch over reverse-connect succeeds");
    assert_eq!(summary.bytes_written, payload.len() as u64);
    assert_eq!(out, payload);

    let mut joiner = Endpoint::join_metaserver(
        proxy_addr,
        JoinRequest {
            name: b"ProxyJoiner".to_vec(),
            password: Vec::new(),
            player: PlayerData::new(b"ProxyJoiner", b"Team", [0; 8]),
        },
        None,
        0,
    )
    .unwrap();

    // Joining endpoints must reject outbound host streams.
    let dummy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dummy_stream = TcpStream::connect(dummy_listener.local_addr().unwrap()).unwrap();
    assert!(!joiner.accept_outbound_stream(dummy_stream));

    let start = Instant::now();
    let mut got_desc = false;
    while start.elapsed() < Duration::from_secs(3) {
        for ev in joiner.poll(start.elapsed().as_millis() as u64) {
            if matches!(ev, Event::Description(_)) {
                got_desc = true;
            }
        }
        if got_desc {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        got_desc,
        "normal Myth II lobby join over reverse-connect must succeed"
    );
    joiner.leave();

    stop.store(true, Ordering::Release);
    let (host, joined_ok) = host_thread.join().unwrap();
    assert!(joined_ok);
    host.leave();
    let relays = proxy_thread.join().unwrap();
    for relay in relays {
        let _ = relay.join();
    }
    let _ = std::fs::remove_dir_all(dir);
}
