use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mandrake_launcher::bagrada_api::{
    AccountApiError, AccountClient, ApiSession, ApprovedTitle, BAGRADA_PROTOCOL_VERSION,
    BagradaCommand, BagradaEvent, BagradaWorkerHandle, ClientMessage, DEFAULT_BAGRADA_API_TITLE,
    DEFAULT_BAGRADA_RANK_SERVER_BASE, DeviceKey, LinkPollOutcome, LinkStart, MAX_CHAT_TEXT_CHARS,
    MAX_OUTBOUND_WS_FRAME_BYTES, MetaserverLaunchIntent, ServerMessage, StatusInstance, WsClient,
    WsError, WsIncoming, build_metaserver_host_args, build_metaserver_join_args,
    build_metaserver_launch_args, build_metaserver_room_args, delete_device_key,
    game_from_bagrada_title, has_device_key, key_file_path, load_device_key,
    normalize_rank_server_base_url, normalize_title_slug, parse_and_validate_ws_url,
    sanitize_chat_text, save_device_key, validate_title_slug, websocket_accept_key,
};
use mandrake_launcher::launcher_state::LauncherState;
use mandrake_tag::tfl::Game;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mandrake-bagrada-test-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn read_http_request(stream: &mut TcpStream) -> (String, HashMap<String, String>, Vec<u8>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).expect("read request headers");
        assert!(n > 0, "unexpected EOF reading HTTP request headers");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut chunk).expect("read request body");
        assert!(n > 0, "unexpected EOF reading HTTP request body");
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);
    (request_line, headers, body)
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    );
    stream
        .write_all(resp.as_bytes())
        .expect("write HTTP response");
    let _ = stream.flush();
}

fn upgrade_server_ws(stream: &mut TcpStream) {
    let (req_line, headers, _) = read_http_request(stream);
    assert!(
        req_line.starts_with("GET "),
        "unexpected request: {req_line}"
    );
    assert_eq!(
        headers.get("upgrade").map(String::as_str),
        Some("websocket")
    );
    let sec_key = headers
        .get("sec-websocket-key")
        .expect("missing Sec-WebSocket-Key");
    let accept = websocket_accept_key(sec_key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    );
    stream
        .write_all(resp.as_bytes())
        .expect("write 101 upgrade");
    stream.flush().expect("flush 101 upgrade");
}

fn server_encode_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    let first = (if fin { 0x80 } else { 0x00 }) | (opcode & 0x0f);
    out.push(first);
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xffff => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

fn server_send_text(stream: &mut TcpStream, json: &str) {
    let frame = server_encode_frame(true, 0x1, json.as_bytes());
    stream.write_all(&frame).expect("server write text frame");
    stream.flush().expect("server flush text frame");
}

fn server_read_client_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set ws server read timeout");
    let mut hdr = [0u8; 2];
    if stream.read_exact(&mut hdr).is_err() {
        return None;
    }
    let fin = (hdr[0] & 0x80) != 0;
    assert!(fin, "expected FIN on client frame");
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    assert!(masked, "RFC 6455 requires client frames to be masked");
    let len = match hdr[1] & 0x7f {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).expect("read 16-bit len");
            usize::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).expect("read 64-bit len");
            u64::from_be_bytes(ext) as usize
        }
        n => usize::from(n),
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).expect("read 4-byte mask");
    let mut payload = vec![0u8; len];
    stream
        .read_exact(&mut payload)
        .expect("read masked payload");
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    Some((opcode, payload))
}

fn recv_event_matching<F>(
    worker: &BagradaWorkerHandle,
    timeout: Duration,
    mut pred: F,
) -> BagradaEvent
where
    F: FnMut(&BagradaEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        if let Some(ev) = worker.try_recv() {
            if pred(&ev) {
                return ev;
            }
            seen.push(format!("{ev:?}"));
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    panic!("timed out waiting for BagradaEvent; seen events: {seen:?}");
}

#[test]
fn types_forward_compatibility_redaction_sanitization_and_title_mapping() {
    let link = LinkStart {
        device_code: "super-secret-device-code".to_owned(),
        user_code: "ABCD-EFGH".to_owned(),
        verify_url: "https://bagrada.net/link?code=ABCD-EFGH".to_owned(),
        expires_in: 600,
        interval: 3,
    };
    let link_dbg = format!("{link:?}");
    assert!(!link_dbg.contains("super-secret-device-code"));
    assert!(link_dbg.contains("ABCD-EFGH"));

    let linked = LinkPollOutcome::Linked {
        device_key: "secret-device-key-value".to_owned(),
        user_id: 7,
        device_id: 12,
        title: "mandrake".to_owned(),
    };
    assert!(!format!("{linked:?}").contains("secret-device-key-value"));

    let session = ApiSession {
        token: "secret-single-use-session-token".to_owned(),
        expires_in: 300,
        user_id: 7,
        nick_name: "Alric".to_owned(),
        title: "mandrake".to_owned(),
    };
    assert!(!format!("{session:?}").contains("secret-single-use-session-token"));

    let hello = ClientMessage::hello("secret-hello-token");
    assert!(!format!("{hello:?}").contains("secret-hello-token"));
    let hello_json = hello.encode_json().unwrap();
    let hello_val: serde_json::Value = serde_json::from_str(&hello_json).unwrap();
    assert_eq!(hello_val["type"], "hello");
    assert_eq!(hello_val["version"], BAGRADA_PROTOCOL_VERSION);
    assert_eq!(hello_val["token"], "secret-hello-token");

    let dev_key = DeviceKey::new("secret-stored-key").unwrap();
    assert!(!format!("{dev_key:?}").contains("secret-stored-key"));

    let unknown_msg = ServerMessage::parse_json(
        r#"{"type":"future.event.v1","unexpected_field":[1,2,3],"nested":{"ok":true}}"#,
    )
    .expect("unknown v1 message type must deserialize cleanly");
    assert_eq!(
        unknown_msg,
        ServerMessage::Unknown {
            msg_type: "future.event.v1".to_owned()
        }
    );

    let welcome_extra = ServerMessage::parse_json(
        r##"{
            "type": "welcome",
            "version": 1,
            "companion": true,
            "future_flag": "ignored",
            "you": {
                "user_id": 42,
                "name": "Connacht",
                "team": "Heron Guard",
                "game": "myth2",
                "tag": "M2",
                "primary_color": 16711680,
                "secondary_color": 255,
                "in_game": false,
                "extra_member_prop": 99
            },
            "room": {
                "instance_id": 3,
                "room_id": 40,
                "max_members": 200,
                "extra_room_prop": "ok"
            }
        }"##,
    )
    .expect("welcome with extra fields");
    match welcome_extra {
        ServerMessage::Welcome(w) => {
            assert!(w.companion);
            assert_eq!(w.you.user_id, 42);
            assert_eq!(w.room.instance_id, 3);
            assert_eq!(w.room.room_id_i16(), Some(40));
        }
        other => panic!("expected Welcome, got {other:?}"),
    }

    let status_json = r##"[
        {
            "instance_id": 2,
            "api_url": "wss://bagrada.net/rooms/2/api",
            "unknown_top": true,
            "rooms": [
                {
                    "room_id": 11,
                    "room_name": "Forest Heart",
                    "active": true,
                    "player_count": 3,
                    "game_count": 2,
                    "room_type": 1,
                    "requires_films": true,
                    "lobby_players": [
                        "Rabican",
                        {"user_id": 9, "nick_name": "Shiver", "game": "tfl", "coat_color": "#ff3366", "in_game": true}
                    ],
                    "games": [
                        {
                            "game_name": "Gimble",
                            "map_name": "Gimble in the Wabe",
                            "scoring_name": "Body Count",
                            "title": "myth2",
                            "creating_player_id": 77,
                            "players": ["a", "b", "c"],
                            "max_players": 8,
                            "elapsed_seconds": 0
                        },
                        {
                            "name": "Wolf Age Skirmish",
                            "map": "River of Blood",
                            "mode": "King of the Hill",
                            "game": "myth3",
                            "host": "Mazzarin",
                            "player_count": 4,
                            "max_players": 6,
                            "elapsed_seconds": 120
                        }
                    ]
                }
            ]
        }
    ]"##;
    let instances =
        StatusInstance::parse_list_json(status_json.as_bytes()).expect("lenient status v2 parse");
    assert_eq!(instances.len(), 1);
    let room = instances[0].primary_room().unwrap();
    assert_eq!(room.display_name(), Some("Forest Heart"));
    let players = room.player_previews();
    assert_eq!(players.len(), 2);
    assert_eq!(players[0].name, "Rabican");
    assert_eq!(players[1].name, "Shiver");
    assert_eq!(players[1].user_id, Some(9));
    assert_eq!(players[1].primary_color, Some(0xff3366));
    assert!(players[1].in_game);

    let games = room.game_previews();
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].name, "Gimble");
    assert_eq!(games[0].host_user_id, Some(77));
    assert_eq!(games[0].players, Some(3));
    assert_eq!(games[0].max_players, Some(8));
    assert!(!games[0].in_progress);
    assert_eq!(games[1].title, "myth3");
    assert_eq!(games[1].host_name, "Mazzarin");
    assert!(games[1].in_progress);

    let dirty = format!("hi\nthere\t\x07{}", "a".repeat(300));
    let sanitized = sanitize_chat_text(&dirty);
    assert_eq!(sanitized.chars().count(), MAX_CHAT_TEXT_CHARS);
    assert!(sanitized.starts_with("hi there  a"));
    assert!(!sanitized.chars().any(char::is_control));
    assert!(ClientMessage::chat_send("   \n\t  ", None).is_err());

    let huge_token = "t".repeat(MAX_OUTBOUND_WS_FRAME_BYTES + 10);
    assert!(ClientMessage::hello(huge_token).encode_json().is_err());

    assert_eq!(game_from_bagrada_title("myth2"), Some(Game::Myth2));
    assert_eq!(game_from_bagrada_title("Soulblighter"), Some(Game::Myth2));
    assert_eq!(game_from_bagrada_title("tfl"), Some(Game::Tfl));
    assert_eq!(game_from_bagrada_title("myth1"), Some(Game::Tfl));
    assert_eq!(game_from_bagrada_title("MYTH3"), Some(Game::Myth3));
    assert_eq!(game_from_bagrada_title("fable"), None);
    assert_eq!(game_from_bagrada_title("mandrake"), None);
}

#[test]
fn key_store_enforces_slug_pattern_and_private_permissions() {
    let dir = temp_dir("key-store");

    for bad in [
        "",
        "../evil",
        "a/b",
        "a\\b",
        "-leading",
        "_leading",
        "UpperCase",
        "has.dot",
        "has space",
        &"a".repeat(33),
    ] {
        assert!(
            validate_title_slug(bad).is_err(),
            "expected slug `{bad}` to be rejected"
        );
        assert!(key_file_path(&dir, bad).is_err());
    }

    assert_eq!(
        normalize_title_slug("  Mandrake_v1-test ").unwrap(),
        "mandrake_v1-test"
    );
    assert!(!has_device_key(&dir, "mandrake"));
    assert_eq!(load_device_key(&dir, "mandrake").unwrap(), None);

    save_device_key(&dir, "mandrake", "  dk_live_test_key_12345  ").expect("save private key");
    assert!(has_device_key(&dir, "mandrake"));
    let path = key_file_path(&dir, "mandrake").unwrap();
    assert!(path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        use mandrake_launcher::bagrada_api::key_dir;

        let dir_mode = std::fs::metadata(key_dir(&dir))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    let loaded = load_device_key(&dir, "mandrake")
        .unwrap()
        .expect("key exists");
    assert_eq!(loaded, DeviceKey::new("dk_live_test_key_12345").unwrap());

    assert!(delete_device_key(&dir, "mandrake").unwrap());
    assert!(!delete_device_key(&dir, "mandrake").unwrap());
    assert!(!has_device_key(&dir, "mandrake"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launch_args_builders_cover_room_host_and_join_variants() {
    assert_eq!(
        build_metaserver_room_args(40),
        vec![OsString::from("--metaserver-room"), OsString::from("40"),]
    );
    assert_eq!(
        build_metaserver_host_args(11),
        vec![
            OsString::from("--metaserver-room"),
            OsString::from("11"),
            OsString::from("--metaserver-host-game"),
        ]
    );
    assert_eq!(
        build_metaserver_join_args(38, Some(77), Some("  Bag of Bones  ")),
        vec![
            OsString::from("--metaserver-room"),
            OsString::from("38"),
            OsString::from("--metaserver-join-host"),
            OsString::from("77"),
            OsString::from("--metaserver-join-game"),
            OsString::from("Bag of Bones"),
        ]
    );
    assert_eq!(
        build_metaserver_join_args(6, Some(0), Some("   ")),
        vec![OsString::from("--metaserver-room"), OsString::from("6")]
    );
    assert_eq!(
        build_metaserver_launch_args(MetaserverLaunchIntent::JoinGame {
            room_id: 11,
            host_user_id: None,
            game_name: Some("TFL Co-op"),
        }),
        vec![
            OsString::from("--metaserver-room"),
            OsString::from("11"),
            OsString::from("--metaserver-join-game"),
            OsString::from("TFL Co-op"),
        ]
    );
}

#[test]
fn launcher_state_persists_bagrada_settings_and_omits_default_base_url() {
    let dir = temp_dir("launcher-state-bagrada");
    std::fs::write(
        dir.join("launcher.toml"),
        "# Preserve user comment\n[launcher]\ngame = \"soulblighter\"\n",
    )
    .unwrap();

    let defaults = LauncherState::load(&dir);
    assert_eq!(defaults.bagrada_api_base, DEFAULT_BAGRADA_RANK_SERVER_BASE);
    assert_eq!(defaults.bagrada_api_title, DEFAULT_BAGRADA_API_TITLE);
    assert_eq!(defaults.bagrada_last_instance, None);

    defaults.save(&dir).expect("save defaults");
    let raw_default = std::fs::read_to_string(dir.join("launcher.toml")).unwrap();
    assert!(raw_default.contains("# Preserve user comment"));
    assert!(raw_default.contains("bagrada_api_title = \"mandrake\""));
    assert!(
        !raw_default.contains("bagrada_api_base"),
        "default bagrada_api_base must be omitted: {raw_default}"
    );
    assert!(!raw_default.contains("bagrada_last_instance"));

    let custom = LauncherState {
        bagrada_api_base: "https://staging.bagrada.example/rank-server/".to_owned(),
        bagrada_api_title: "fable_2".to_owned(),
        bagrada_last_instance: Some(4),
        ..defaults
    };
    custom.save(&dir).expect("save custom bagrada settings");
    let raw_custom = std::fs::read_to_string(dir.join("launcher.toml")).unwrap();
    assert!(raw_custom.contains("# Preserve user comment"));
    assert!(
        raw_custom.contains("bagrada_api_base = \"https://staging.bagrada.example/rank-server\"")
    );
    assert!(raw_custom.contains("bagrada_api_title = \"fable_2\""));
    assert!(raw_custom.contains("bagrada_last_instance = 4"));

    let reloaded = LauncherState::load(&dir);
    assert_eq!(
        reloaded.bagrada_api_base,
        "https://staging.bagrada.example/rank-server"
    );
    assert_eq!(reloaded.bagrada_api_title, "fable_2");
    assert_eq!(reloaded.bagrada_last_instance, Some(4));

    let reset = LauncherState {
        bagrada_api_base: DEFAULT_BAGRADA_RANK_SERVER_BASE.to_owned(),
        bagrada_last_instance: None,
        ..reloaded
    };
    reset.save(&dir).expect("save reset bagrada settings");
    let raw_reset = std::fs::read_to_string(dir.join("launcher.toml")).unwrap();
    assert!(!raw_reset.contains("bagrada_api_base"));
    assert!(!raw_reset.contains("bagrada_last_instance"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn url_and_ssrf_guards_and_ws_fragmentation_and_auto_pong() {
    assert!(normalize_rank_server_base_url("http://bagrada.net/rank-server").is_err());
    assert!(normalize_rank_server_base_url("https://10.0.0.1/rank-server").is_err());
    assert!(normalize_rank_server_base_url("https://169.254.169.254/rank-server").is_err());
    let (clean_prod, loopback_prod) =
        normalize_rank_server_base_url("https://bagrada.net/rank-server/api/public/").unwrap();
    assert_eq!(clean_prod, "https://bagrada.net/rank-server");
    assert!(!loopback_prod);

    let (clean_loop, loopback_loop) =
        normalize_rank_server_base_url("http://127.0.0.1:18080/rank-server/").unwrap();
    assert_eq!(clean_loop, "http://127.0.0.1:18080/rank-server");
    assert!(loopback_loop);

    assert!(matches!(
        parse_and_validate_ws_url("ws://bagrada.net/rooms/1/api", false),
        Err(WsError::InsecureScheme(_))
    ));
    assert!(matches!(
        parse_and_validate_ws_url("ws://127.0.0.1:9000/api", false),
        Err(WsError::InsecureScheme(_))
    ));
    assert!(matches!(
        parse_and_validate_ws_url("wss://127.0.0.1:9000/api", false),
        Err(WsError::SsrfBlocked(_))
    ));
    assert!(matches!(
        parse_and_validate_ws_url("wss://192.168.1.10:9000/api", true),
        Err(WsError::SsrfBlocked(_))
    ));
    assert!(parse_and_validate_ws_url("ws://127.0.0.1:9000/api", true).is_ok());

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        upgrade_server_ws(&mut stream);

        let mut combined = Vec::new();
        combined.extend_from_slice(&server_encode_frame(false, 0x1, br#"{"type":"not"#));
        combined.extend_from_slice(&server_encode_frame(true, 0x9, b"ping-payload"));
        combined.extend_from_slice(&server_encode_frame(
            true,
            0x0,
            br#"ice","text":"reassembled"}"#,
        ));
        stream.write_all(&combined).unwrap();
        stream.flush().unwrap();

        let (op, pong_payload) = server_read_client_frame(&mut stream).expect("expected auto-pong");
        assert_eq!(op, 0xa);
        assert_eq!(pong_payload, b"ping-payload");

        let close_frame = server_encode_frame(true, 0x8, &1000u16.to_be_bytes());
        stream.write_all(&close_frame).unwrap();
        let _ = stream.flush();
    });

    let mut ws = WsClient::connect(&format!("ws://127.0.0.1:{}/rooms/1/api", addr.port()), true)
        .expect("connect loopback ws");
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_text = None;
    while Instant::now() < deadline {
        if let Some(WsIncoming::Text(t)) = ws.poll_event().unwrap() {
            got_text = Some(t);
            break;
        }
    }
    assert_eq!(
        got_text.as_deref(),
        Some(r#"{"type":"notice","text":"reassembled"}"#)
    );
    server.join().unwrap();
}

#[test]
fn account_client_handles_expired_refused_and_401_unauthorized() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (req_line, headers, body) = read_http_request(&mut stream);
            if req_line.starts_with("POST /api/public/api/v1/link/poll ") {
                let text = String::from_utf8_lossy(&body);
                if text.contains("expired-code") {
                    write_http_json(&mut stream, 410, "Gone", r#"{"status":"expired"}"#);
                } else {
                    write_http_json(
                        &mut stream,
                        403,
                        "Forbidden",
                        r#"{"status":"refused","error":"Title disabled by admin"}"#,
                    );
                }
            } else if req_line.starts_with("POST /api/public/api/v1/session ") {
                assert_eq!(
                    headers.get("authorization").map(String::as_str),
                    Some("Bearer revoked_key_xyz")
                );
                write_http_json(
                    &mut stream,
                    401,
                    "Unauthorized",
                    r#"{"error":"unknown or revoked key"}"#,
                );
            }
        }
    });

    let client = AccountClient::new(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
    assert_eq!(
        client.poll_link("expired-code").unwrap(),
        LinkPollOutcome::Expired
    );
    assert_eq!(
        client.poll_link("refused-code").unwrap(),
        LinkPollOutcome::Refused("Title disabled by admin".to_owned())
    );
    let err = client
        .new_session(&DeviceKey::new("revoked_key_xyz").unwrap())
        .unwrap_err();
    assert!(err.is_unauthorized());
    assert!(matches!(err, AccountApiError::Unauthorized(_)));

    server.join().unwrap();
}

#[test]
fn worker_links_device_auto_connects_handles_room_events_companion_and_room_move() {
    let dir = temp_dir("worker-e2e");

    let ws_room1 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ws_room1_port = ws_room1.local_addr().unwrap().port();

    let ws_room2 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ws_room2_port = ws_room2.local_addr().unwrap().port();

    let http_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let http_port = http_listener.local_addr().unwrap().port();

    let poll_calls = Arc::new(AtomicUsize::new(0));
    let session_calls = Arc::new(AtomicUsize::new(0));
    let poll_calls_srv = Arc::clone(&poll_calls);
    let session_calls_srv = Arc::clone(&session_calls);

    let http_thread = std::thread::spawn(move || {
        while let Ok((mut stream, _)) = http_listener.accept() {
            let (req_line, headers, body) = read_http_request(&mut stream);
            if req_line.starts_with("GET /api/public/api/v1/titles ") {
                write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    r#"[{"slug":"mandrake","name":"Mandrake","tag":"MDK","website":"https://example.com","description":"Myth port"}]"#,
                );
            } else if req_line.starts_with("GET /api/public/metaserver-status/v2 ") {
                let body_json = format!(
                    r#"[{{"instance_id":1,"api_url":"ws://127.0.0.1:{ws_room1_port}/rooms/1/api","rooms":[{{"room_id":40,"active":true,"player_count":2,"game_count":1,"room_type":1,"requires_films":true}}]}},{{"instance_id":2,"api_url":"ws://127.0.0.1:{ws_room2_port}/rooms/2/api","rooms":[{{"room_id":11,"active":true,"player_count":1,"game_count":0,"room_type":0,"requires_films":false}}]}}]"#
                );
                write_http_json(&mut stream, 200, "OK", &body_json);
            } else if req_line.starts_with("POST /api/public/api/v1/link/start ") {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(parsed["title"], "mandrake");
                write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    r#"{"device_code":"dc_secret_1","user_code":"WOLF-CODE","verify_url":"https://bagrada.net/link?code=WOLF-CODE","expires_in":600,"interval":1}"#,
                );
            } else if req_line.starts_with("POST /api/public/api/v1/link/poll ") {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(parsed["device_code"], "dc_secret_1");
                let n = poll_calls_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    write_http_json(&mut stream, 200, "OK", r#"{"status":"pending"}"#);
                } else {
                    write_http_json(
                        &mut stream,
                        200,
                        "OK",
                        r#"{"status":"linked","device_key":"dk_linked_secret_99","user_id":7,"device_id":12,"title":"mandrake"}"#,
                    );
                }
            } else if req_line.starts_with("POST /api/public/api/v1/session ") {
                assert_eq!(
                    headers.get("authorization").map(String::as_str),
                    Some("Bearer dk_linked_secret_99")
                );
                let n = session_calls_srv.fetch_add(1, Ordering::SeqCst) + 1;
                let tok = format!("sess_tok_{n}");
                let body_json = format!(
                    r#"{{"token":"{tok}","expires_in":300,"user_id":7,"nick_name":"Alric","title":"mandrake"}}"#
                );
                write_http_json(&mut stream, 200, "OK", &body_json);
                if n >= 2 {
                    break;
                }
            }
        }
    });

    let received_client_msgs: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let received_msgs_room1 = Arc::clone(&received_client_msgs);

    let room1_thread = std::thread::spawn(move || {
        let (mut stream, _) = ws_room1.accept().unwrap();
        upgrade_server_ws(&mut stream);

        let (op, hello_bytes) = server_read_client_frame(&mut stream).expect("read hello");
        assert_eq!(op, 0x1);
        let hello_json: serde_json::Value = serde_json::from_slice(&hello_bytes).unwrap();
        assert_eq!(hello_json["type"], "hello");
        assert_eq!(hello_json["version"], 1);
        assert_eq!(hello_json["token"], "sess_tok_1");

        server_send_text(
            &mut stream,
            r#"{"type":"welcome","version":1,"companion":false,"you":{"user_id":7,"name":"Alric","team":"","game":"mandrake","tag":"MDK","primary_color":255,"secondary_color":0,"in_game":false},"room":{"instance_id":1,"room_id":40,"max_members":200}}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"room.snapshot","members":[{"user_id":7,"name":"Alric","team":"","game":"mandrake","tag":"MDK","primary_color":255,"secondary_color":0,"in_game":false},{"user_id":12,"name":"Dani","team":"Order","game":"myth2","tag":"M2","primary_color":16711680,"secondary_color":0,"in_game":false}],"listings":[{"host":12,"title":"myth2","name":"Dani's FFA","map":"Willow Creek","mode":"Body Count","players":3,"max_players":8,"in_progress":false,"joinable":true}]}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"member.join","member":{"user_id":15,"name":"Balor","team":"","game":"tfl","tag":"TFL","primary_color":0,"secondary_color":0,"in_game":true}}"#,
        );
        server_send_text(&mut stream, r#"{"type":"member.leave","user_id":99999}"#);
        server_send_text(
            &mut stream,
            r#"{"type":"listing.put","listing":{"host":15,"title":"tfl","name":"Across the Gjol","map":"Across the Gjol","mode":"Co-op","players":2,"max_players":4,"in_progress":false,"joinable":true}}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"you","member":{"user_id":7,"name":"Alric","team":"","game":"myth2","tag":"M2","primary_color":255,"secondary_color":0,"in_game":true},"companion":true}"#,
        );

        while received_msgs_room1.lock().unwrap().len() < 2 {
            let (op, frame_bytes) =
                server_read_client_frame(&mut stream).expect("client chat/whisper");
            assert_eq!(op, 0x1);
            let val: serde_json::Value = serde_json::from_slice(&frame_bytes).unwrap();
            if val["type"] == "ping" {
                server_send_text(&mut stream, r#"{"type":"pong"}"#);
                continue;
            }
            received_msgs_room1.lock().unwrap().push(val);
        }

        server_send_text(
            &mut stream,
            r#"{"type":"chat","from":7,"name":"Alric","text":"gg everyone"}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"whisper","from":12,"name":"Dani","text":"ready for game 2?"}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"room.move","instance_id":2,"api_url":"ws://10.0.0.1:9999/rooms/blocked","room_id":99,"room_name":"Blocked","reason":"ssrf-check","in_seconds":5}"#,
        );
        server_send_text(
            &mut stream,
            &format!(
                r#"{{"type":"room.move","instance_id":2,"api_url":"ws://127.0.0.1:{ws_room2_port}/rooms/2/api","room_id":11,"room_name":"Forest Heart","reason":"maintenance","in_seconds":10}}"#
            ),
        );

        let mut saw_close = false;
        while let Some((op, _)) = server_read_client_frame(&mut stream) {
            if op == 0x8 {
                saw_close = true;
                break;
            }
        }
        assert!(saw_close, "old room must receive clean close after move");
    });

    let room2_thread = std::thread::spawn(move || {
        let (mut stream, _) = ws_room2.accept().unwrap();
        upgrade_server_ws(&mut stream);

        let (op, hello_bytes) = server_read_client_frame(&mut stream).expect("read room2 hello");
        assert_eq!(op, 0x1);
        let hello_json: serde_json::Value = serde_json::from_slice(&hello_bytes).unwrap();
        assert_eq!(hello_json["token"], "sess_tok_2");

        server_send_text(
            &mut stream,
            r#"{"type":"welcome","version":1,"companion":false,"you":{"user_id":7,"name":"Alric","team":"","game":"mandrake","tag":"MDK","primary_color":255,"secondary_color":0,"in_game":false},"room":{"instance_id":2,"room_id":11,"max_members":200}}"#,
        );
        server_send_text(
            &mut stream,
            r#"{"type":"room.snapshot","members":[{"user_id":7,"name":"Alric","team":"","game":"mandrake","tag":"MDK","primary_color":255,"secondary_color":0,"in_game":false}],"listings":[]}"#,
        );

        let mut saw_ping = false;
        let mut saw_close = false;
        while let Some((op, frame_bytes)) = server_read_client_frame(&mut stream) {
            if op == 0x1 {
                let ping_json: serde_json::Value = serde_json::from_slice(&frame_bytes).unwrap();
                if ping_json["type"] == "ping" {
                    saw_ping = true;
                    server_send_text(&mut stream, r#"{"type":"pong"}"#);
                }
            } else if op == 0x8 {
                saw_close = true;
                break;
            }
        }
        assert!(saw_ping, "expected periodic ping on room2");
        assert!(saw_close, "expected clean close on room2 disconnect");
    });

    let base_url = format!("http://127.0.0.1:{http_port}");
    let worker = BagradaWorkerHandle::spawn_with_timings(
        dir.clone(),
        None,
        Duration::from_millis(250),
        1,
        4,
    );

    assert!(worker.send(BagradaCommand::RefreshStatus {
        base_url: base_url.clone(),
        quiet: false,
    }));
    let status_ev = recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::StatusUpdated { .. })
    });
    match status_ev {
        BagradaEvent::StatusUpdated { instances, titles } => {
            assert_eq!(instances.len(), 2);
            assert_eq!(
                titles,
                Some(vec![ApprovedTitle {
                    slug: "mandrake".to_owned(),
                    name: "Mandrake".to_owned(),
                    tag: "MDK".to_owned(),
                    website: "https://example.com".to_owned(),
                    description: "Myth port".to_owned(),
                }])
            );
        }
        other => panic!("unexpected event {other:?}"),
    }

    assert!(worker.send(BagradaCommand::StartLink {
        base_url: base_url.clone(),
        title: "mandrake".to_owned(),
        device_name: "Test Workstation".to_owned(),
        auto_connect_instance: Some(Some(1)),
    }));

    let prompt_ev = recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::LinkStarted { .. })
    });
    if let BagradaEvent::LinkStarted { title, prompt } = prompt_ev {
        assert_eq!(title, "mandrake");
        assert_eq!(prompt.user_code, "WOLF-CODE");
    }

    recv_event_matching(&worker, Duration::from_secs(6), |ev| {
        matches!(ev, BagradaEvent::LinkSucceeded { user_id: 7, .. })
    });
    assert!(has_device_key(&dir, "mandrake"));
    assert!(poll_calls.load(Ordering::SeqCst) >= 2);

    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            BagradaEvent::Connected {
                instance_id: 1,
                companion: false,
                ..
            }
        )
    });
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            BagradaEvent::YouUpdated {
                companion: true,
                ..
            }
        )
    });

    assert!(worker.send(BagradaCommand::SendChat {
        text: "gg everyone".to_owned(),
        target: Some(12),
    }));
    assert!(worker.send(BagradaCommand::SendWhisper {
        to: 12,
        to_name: "Dani".to_owned(),
        text: "psst!".to_owned(),
    }));

    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::WhisperSent { to: 12, .. })
    });
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::ChatReceived { from: 7, .. })
    });
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::WhisperReceived { from: 12, .. })
    });
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            BagradaEvent::ServerError { code, .. } if code == "room_move_failed"
        )
    });
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            BagradaEvent::Connected {
                instance_id: 2,
                companion: false,
                ..
            }
        )
    });
    assert_eq!(session_calls.load(Ordering::SeqCst), 2);

    {
        let sent = received_client_msgs.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["type"], "chat.send");
        assert_eq!(sent[0]["text"], "gg everyone");
        assert_eq!(sent[0]["target"], 12);
        assert_eq!(sent[1]["type"], "whisper.send");
        assert_eq!(sent[1]["to"], 12);
        assert_eq!(sent[1]["text"], "psst!");
    }

    std::thread::sleep(Duration::from_millis(350));
    assert!(worker.send(BagradaCommand::Disconnect));
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            BagradaEvent::Disconnected {
                will_reconnect: false,
                ..
            }
        )
    });

    drop(worker);
    room1_thread.join().unwrap();
    room2_thread.join().unwrap();
    http_thread.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn worker_deletes_revoked_key_on_401_retries_bad_token_once_and_stops_on_kicked() {
    let dir = temp_dir("worker-errors");
    save_device_key(&dir, "revoked_app", "dk_revoked_1").unwrap();
    save_device_key(&dir, "mandrake", "dk_valid_2").unwrap();

    let ws_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ws_port = ws_listener.local_addr().unwrap().port();

    let http_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let http_port = http_listener.local_addr().unwrap().port();

    let valid_sessions = Arc::new(AtomicUsize::new(0));
    let valid_sessions_srv = Arc::clone(&valid_sessions);

    let http_thread = std::thread::spawn(move || {
        for _ in 0..6 {
            let Ok((mut stream, _)) = http_listener.accept() else {
                break;
            };
            let (req_line, headers, _) = read_http_request(&mut stream);
            if req_line.starts_with("GET /api/public/metaserver-status/v2 ") {
                let body_json = format!(
                    r#"[{{"instance_id":1,"api_url":"ws://127.0.0.1:{ws_port}/rooms/1/api","rooms":[{{"room_id":40,"active":true,"player_count":1,"game_count":0}}]}}]"#
                );
                write_http_json(&mut stream, 200, "OK", &body_json);
            } else if req_line.starts_with("POST /api/public/api/v1/session ") {
                let auth = headers
                    .get("authorization")
                    .map(String::as_str)
                    .unwrap_or("");
                if auth == "Bearer dk_revoked_1" {
                    write_http_json(&mut stream, 401, "Unauthorized", r#"{"error":"revoked"}"#);
                } else {
                    let n = valid_sessions_srv.fetch_add(1, Ordering::SeqCst) + 1;
                    let body_json = format!(
                        r#"{{"token":"tok_{n}","expires_in":300,"user_id":7,"nick_name":"Alric","title":"mandrake"}}"#
                    );
                    write_http_json(&mut stream, 200, "OK", &body_json);
                    if n >= 2 {
                        break;
                    }
                }
            }
        }
    });

    let ws_thread = std::thread::spawn(move || {
        {
            let (mut stream, _) = ws_listener.accept().unwrap();
            upgrade_server_ws(&mut stream);
            let (_, hello_bytes) = server_read_client_frame(&mut stream).unwrap();
            let hello: serde_json::Value = serde_json::from_slice(&hello_bytes).unwrap();
            assert_eq!(hello["token"], "tok_1");
            server_send_text(
                &mut stream,
                r#"{"type":"error","code":"bad_token","message":"spent token"}"#,
            );
        }
        {
            let (mut stream, _) = ws_listener.accept().unwrap();
            upgrade_server_ws(&mut stream);
            let (_, hello_bytes) = server_read_client_frame(&mut stream).unwrap();
            let hello: serde_json::Value = serde_json::from_slice(&hello_bytes).unwrap();
            assert_eq!(hello["token"], "tok_2");
            server_send_text(
                &mut stream,
                r#"{"type":"welcome","version":1,"companion":false,"you":{"user_id":7,"name":"Alric","team":"","game":"mandrake","tag":"MDK","primary_color":0,"secondary_color":0,"in_game":false},"room":{"instance_id":1,"room_id":40,"max_members":200}}"#,
            );
            server_send_text(
                &mut stream,
                r#"{"type":"error","code":"kicked","message":"Removed by moderator"}"#,
            );
        }
    });

    let base_url = format!("http://127.0.0.1:{http_port}");
    let worker =
        BagradaWorkerHandle::spawn_with_timings(dir.clone(), None, Duration::from_secs(30), 1, 4);

    assert!(has_device_key(&dir, "revoked_app"));
    assert!(worker.send(BagradaCommand::ConnectRoom {
        base_url: base_url.clone(),
        title: "revoked_app".to_owned(),
        instance_id: Some(1),
    }));
    recv_event_matching(
        &worker,
        Duration::from_secs(5),
        |ev| matches!(ev, BagradaEvent::KeyRevoked { title, .. } if title == "revoked_app"),
    );
    assert!(
        !has_device_key(&dir, "revoked_app"),
        "401 Unauthorized must automatically delete the revoked device key file"
    );

    assert!(worker.send(BagradaCommand::ConnectRoom {
        base_url,
        title: "mandrake".to_owned(),
        instance_id: Some(1),
    }));
    recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::Connected { instance_id: 1, .. })
    });
    assert_eq!(valid_sessions.load(Ordering::SeqCst), 2);

    let kicked_disc = recv_event_matching(&worker, Duration::from_secs(5), |ev| {
        matches!(ev, BagradaEvent::Disconnected { .. })
    });
    match kicked_disc {
        BagradaEvent::Disconnected {
            reason,
            will_reconnect,
        } => {
            assert!(!will_reconnect);
            assert!(
                reason.as_deref().is_some_and(|r| r.contains("kicked")),
                "expected kicked reason, got {reason:?}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    std::thread::sleep(Duration::from_millis(150));
    assert!(
        worker.try_recv().is_none(),
        "worker must not reconnect after kicked"
    );

    drop(worker);
    ws_thread.join().unwrap();
    http_thread.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
