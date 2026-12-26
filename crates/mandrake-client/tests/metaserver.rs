#![cfg(not(target_arch = "wasm32"))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mandrake_client::metaserver::{
    MetaserverConnection, MetaserverRecordingStream, RECORDING_HEADER_CHUNK_SIZE,
    discover_metaserver_config, extract_inms_room_names, metaserver_game_player_teams_from_sim,
    metaserver_game_score_from_sim, parse_inms_host, validate_http_url,
};
use mandrake_client::settings::{
    load_metaserver_settings, parse_metaserver_settings, save_metaserver_settings,
    with_metaserver_settings,
};
use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, HostMode, HostOptions};
use mandrake_net::game_description::{GameDescription, GameParameters, PluginList, new_game_data};
use mandrake_net::metaserver::client::{LoginConfig, MetaserverEvent, RoomTarget};
use mandrake_net::metaserver::crypto::{
    AuthType, CHALLENGE_SALT_LEN, DhKeyPair, SESSION_KEY_LEN, password_challenge_response,
};
use mandrake_net::metaserver::wire::{
    ChatPacket, DEFAULT_LOGIN_PORT, FrameSplitter, GameAuxData, GameListEntry, GamePlayerTeams,
    GameScorePacket, MetaserverGameBlob, MetaserverPacket, MetaserverPlayerData, PlayerAuxData,
    PlayerListEntry, ROOM_TOKEN_LEN, RoomInfo, message_code, player_mode, verb,
};
use mandrake_net::player_data::{APPEARANCE_SIZE, Appearance, JoinRequest, PlayerData};
use mandrake_net::transport::Connection;
use mandrake_rec::writer::{NewGameData, SoloNewGame, sync_command};
use mandrake_rec::{CommandPacket, CommandType, Recording};
use mandrake_session::Text;
use mandrake_session::metaserver::{
    DEFAULT_METASERVER_HOST, MetaserverRequest, MetaserverSessionEvent, MetaserverSettings,
};
use mandrake_sim::Simulation;
use mandrake_sim::players::{Player, Team};
use mandrake_sim::statistics::{PlayerRanking, TeamRanking};

#[derive(Default)]
struct LoopbackCaptured {
    room_chats: Vec<ChatPacket>,
    keepalives_received: usize,
    games_added: Vec<MetaserverGameBlob>,
    game_removed: bool,
    reset_scoring: bool,
    player_lists: Vec<(u32, Vec<u32>)>,
    player_teams: Vec<GamePlayerTeams>,
    start_time_limits: Vec<i32>,
    scores: Vec<GameScorePacket>,
    recording_header: Vec<u8>,
    recording_commands: Vec<Vec<u8>>,
    recording_final_tick: Option<u32>,
    logged_out: bool,
    wire_order: Vec<&'static str>,
}

struct LoopbackMetaserver {
    login_addr: SocketAddr,
    room_addr: SocketAddr,
    captured: Arc<Mutex<LoopbackCaptured>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl LoopbackMetaserver {
    fn start(expected_user: &str, expected_password: &str, send_keepalive: bool) -> Self {
        Self::start_with_checksum(expected_user, expected_password, send_keepalive, 0)
    }

    fn start_with_checksum(
        expected_user: &str,
        expected_password: &str,
        send_keepalive: bool,
        game_foundation_checksum: u32,
    ) -> Self {
        let login_listener = TcpListener::bind("127.0.0.1:0").expect("bind login");
        let room_listener = TcpListener::bind("127.0.0.1:0").expect("bind room");
        login_listener
            .set_nonblocking(true)
            .expect("login nonblocking");
        room_listener
            .set_nonblocking(true)
            .expect("room nonblocking");
        let login_addr = login_listener.local_addr().expect("login addr");
        let room_addr = room_listener.local_addr().expect("room addr");
        let captured = Arc::new(Mutex::new(LoopbackCaptured::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = [0x5au8; ROOM_TOKEN_LEN];

        let login_stop = stop.clone();
        let user = expected_user.as_bytes().to_vec();
        let password = expected_password.as_bytes().to_vec();
        let room_port = room_addr.port();
        let login_thread = thread::spawn(move || {
            while !login_stop.load(Ordering::Relaxed) {
                match login_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_login_conn(stream, &user, &password, token, room_port);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let room_stop = stop.clone();
        let room_captured = captured.clone();
        let room_thread = thread::spawn(move || {
            while !room_stop.load(Ordering::Relaxed) {
                match room_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_room_conn(
                            stream,
                            token,
                            room_port,
                            send_keepalive,
                            game_foundation_checksum,
                            &room_stop,
                            &room_captured,
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            login_addr,
            room_addr,
            captured,
            stop,
            threads: vec![login_thread, room_thread],
        }
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for LoopbackMetaserver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn read_next_packet(
    stream: &mut TcpStream,
    splitter: &mut FrameSplitter,
    timeout: Duration,
) -> Option<MetaserverPacket> {
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    loop {
        if let Ok(Some(raw)) = splitter.next_frame() {
            return MetaserverPacket::decode_raw(&raw).ok();
        }
        if Instant::now() >= deadline {
            return None;
        }
        match stream.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => splitter.push(&buf[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return None,
        }
    }
}

fn send_packet(
    stream: &mut TcpStream,
    pkt: &MetaserverPacket,
    key: Option<&[u8; SESSION_KEY_LEN]>,
) -> bool {
    let Ok(frame) = pkt.encode(key) else {
        return false;
    };
    stream.write_all(&frame).is_ok()
}

fn sample_rooms(room_port: u16) -> Vec<RoomInfo> {
    vec![
        RoomInfo {
            room_id: 0,
            player_count: 2,
            host_ip: 0,
            port: room_port,
            game_count: 1,
            room_type: 1,
            room_flags: 3,
            unused: [0; 4],
        },
        RoomInfo {
            room_id: 1,
            player_count: 0,
            host_ip: 0,
            port: room_port,
            game_count: 0,
            room_type: 0,
            room_flags: 0,
            unused: [0; 4],
        },
    ]
}

fn handle_login_conn(
    mut stream: TcpStream,
    expected_user: &[u8],
    expected_password: &[u8],
    token: [u8; ROOM_TOKEN_LEN],
    room_port: u16,
) -> Option<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut splitter = FrameSplitter::new();

    let dh = DhKeyPair::generate();
    let MetaserverPacket::SessionKey(client_pub) =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };
    send_packet(
        &mut stream,
        &MetaserverPacket::SessionKey(dh.public_key),
        None,
    );
    let key = dh.derive_session_key(&client_pub);
    splitter.set_session_key(Some(key));

    let MetaserverPacket::Login(login) =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };
    let is_guest = login.user_id == -1;
    if !is_guest {
        let salt = [0x33u8; CHALLENGE_SALT_LEN];
        send_packet(
            &mut stream,
            &MetaserverPacket::PasswordChallenge {
                auth_type: AuthType::Md5 as u16,
                salt,
            },
            Some(&key),
        );
        let MetaserverPacket::PasswordResponse(resp) =
            read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
        else {
            return None;
        };
        let want = password_challenge_response(expected_password, &salt, AuthType::Md5);
        let login_end = login
            .login_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(login.login_name.len());
        if &login.login_name[..login_end] != expected_user || resp != want {
            send_packet(
                &mut stream,
                &MetaserverPacket::Message {
                    code: message_code::BAD_PASSWORD,
                    text: b"Invalid login or password.".to_vec(),
                },
                Some(&key),
            );
            return Some(());
        }
    }

    send_packet(
        &mut stream,
        &MetaserverPacket::VersionCheckRequest,
        Some(&key),
    );
    let MetaserverPacket::VersionControl { .. } =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };

    send_packet(
        &mut stream,
        &MetaserverPacket::LoginSuccessful {
            user_id: if is_guest { 9001 } else { 101 },
            order_id: 7,
            unused: 0,
            token,
        },
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::RoomList(sample_rooms(room_port)),
        Some(&key),
    );
    Some(())
}

fn handle_room_conn(
    mut stream: TcpStream,
    expected_token: [u8; ROOM_TOKEN_LEN],
    room_port: u16,
    send_keepalive: bool,
    game_foundation_checksum: u32,
    stop: &AtomicBool,
    captured: &Arc<Mutex<LoopbackCaptured>>,
) -> Option<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
    let mut splitter = FrameSplitter::new();

    let dh = DhKeyPair::generate();
    let MetaserverPacket::SessionKey(client_pub) =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };
    send_packet(
        &mut stream,
        &MetaserverPacket::SessionKey(dh.public_key),
        None,
    );
    let key = dh.derive_session_key(&client_pub);
    splitter.set_session_key(Some(key));

    let MetaserverPacket::RoomLogin { token, .. } =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };
    if token != expected_token {
        return None;
    }

    let MetaserverPacket::SetPlayerData(raw_pd) =
        read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };

    send_packet(
        &mut stream,
        &MetaserverPacket::RoomLoginSuccessful {
            user_id: 101,
            unused: 0,
            max_players_per_room: 64,
            extra: Vec::new(),
        },
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::Message {
            code: message_code::ROOM_LOGIN_OK,
            text: Vec::new(),
        },
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::MessageOfTheDay(b"Welcome to the local test metaserver!".to_vec()),
        Some(&key),
    );

    let mut peer_pd =
        MetaserverPlayerData::from_appearance(&Appearance::read(&[0u8; APPEARANCE_SIZE]), false);
    peer_pd.name = b"Alric".to_vec();
    peer_pd.team_name = b"Legion".to_vec();
    peer_pd.caste_index = 9;
    let peer_raw = peer_pd.to_bytes();

    let players = vec![
        PlayerListEntry {
            aux: PlayerAuxData {
                verb: verb::ADD,
                flags: 0,
                ranking: 1500,
                player_id: 101,
                room_id: 0,
                caste_icon: 6,
                player_data_length: raw_pd.len() as u16,
                order_id: 7,
                unused: 0,
            },
            raw_data: raw_pd,
        },
        PlayerListEntry {
            aux: PlayerAuxData {
                verb: verb::ADD,
                flags: 0,
                ranking: 1750,
                player_id: 202,
                room_id: 0,
                caste_icon: 9,
                player_data_length: peer_raw.len() as u16,
                order_id: 7,
                unused: 0,
            },
            raw_data: peer_raw,
        },
    ];
    send_packet(
        &mut stream,
        &MetaserverPacket::PlayerList(players),
        Some(&key),
    );

    let sample_desc = sample_game_description(b"Gimble in the Wabe", game_foundation_checksum);
    let sample_blob = MetaserverGameBlob::from_game_description(&sample_desc, 0);
    let sample_raw = sample_blob.to_bytes();
    send_packet(
        &mut stream,
        &MetaserverPacket::GameList(vec![GameListEntry {
            aux: GameAuxData {
                game_id: 42,
                host_ip: u32::from_be_bytes([127, 0, 0, 1]),
                port: 3453,
                verb: verb::ADD as u8,
                game_data_length: sample_raw.len() as u16,
                seconds_remaining: 900,
                ..GameAuxData::default()
            },
            raw_data: sample_raw,
        }]),
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::RoomList(sample_rooms(room_port)),
        Some(&key),
    );

    if send_keepalive {
        send_packet(&mut stream, &MetaserverPacket::Keepalive, Some(&key));
    }

    let mut buf = [0u8; 4096];
    let mut next_game_id = 500u32;
    while !stop.load(Ordering::Relaxed) {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => splitter.push(&buf[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
        while let Ok(Some(raw)) = splitter.next_frame() {
            let Ok(pkt) = MetaserverPacket::decode_raw(&raw) else {
                continue;
            };
            match pkt {
                MetaserverPacket::Keepalive => {
                    captured.lock().unwrap().keepalives_received += 1;
                }
                MetaserverPacket::RoomBroadcast(bytes) => {
                    if let Ok(mut chat) = ChatPacket::read(&bytes) {
                        chat.sender_id = 101;
                        captured.lock().unwrap().room_chats.push(chat.clone());
                        send_packet(
                            &mut stream,
                            &MetaserverPacket::RoomBroadcast(chat.to_bytes()),
                            Some(&key),
                        );
                    }
                }
                MetaserverPacket::GameData {
                    port, game_data, ..
                } => {
                    {
                        let mut cap = captured.lock().unwrap();
                        cap.wire_order.push("game_data");
                        if let Ok(blob) = MetaserverGameBlob::read(&game_data) {
                            cap.games_added.push(blob);
                        }
                    }
                    let gid = next_game_id;
                    next_game_id += 1;
                    send_packet(
                        &mut stream,
                        &MetaserverPacket::GameList(vec![GameListEntry {
                            aux: GameAuxData {
                                game_id: gid,
                                host_ip: u32::from_be_bytes([127, 0, 0, 1]),
                                port,
                                verb: verb::ADD as u8,
                                creating_player_id: 101,
                                game_data_length: game_data.len() as u16,
                                seconds_remaining: 900,
                                ..GameAuxData::default()
                            },
                            raw_data: game_data,
                        }]),
                        Some(&key),
                    );
                }
                MetaserverPacket::RemoveGame => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("remove_game");
                    cap.game_removed = true;
                }
                MetaserverPacket::ResetGame => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("reset_game");
                    cap.reset_scoring = true;
                }
                MetaserverPacket::GamePlayerList {
                    game_id,
                    player_ids,
                } => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("player_list");
                    cap.player_lists.push((game_id, player_ids));
                }
                MetaserverPacket::GamePlayerTeams(teams) => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("player_teams");
                    cap.player_teams.push(teams);
                }
                MetaserverPacket::StartGame {
                    time_limit_secs, ..
                } => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("start_game");
                    cap.start_time_limits.push(time_limit_secs);
                }
                MetaserverPacket::GameScore(score) => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("game_score");
                    cap.scores.push(*score);
                }
                MetaserverPacket::RecordingStreamHeader(chunk) => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("recording_header");
                    cap.recording_header.extend_from_slice(&chunk);
                }
                MetaserverPacket::RecordingStreamCommand(chunk) => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("recording_command");
                    cap.recording_commands.push(chunk.clone());
                }
                MetaserverPacket::RecordingStreamEnd { final_tick } => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("recording_end");
                    cap.recording_final_tick = Some(final_tick);
                }
                MetaserverPacket::Logout => {
                    let mut cap = captured.lock().unwrap();
                    cap.wire_order.push("logout");
                    cap.logged_out = true;
                    return Some(());
                }
                _ => {}
            }
        }
    }
    Some(())
}

fn sample_game_description(name: &[u8], foundation_checksum: u32) -> GameDescription {
    GameDescription {
        parameters: GameParameters {
            mode: 1,
            game_type: 2,
            options: 0,
            time_limit: 15 * 1800,
            mesh: *b"85gi",
            difficulty: 2,
            max_players: 8,
            seed_low: 1,
            field_16: 0,
            seed: 0x1234_5678,
            planning_time: 0,
            flags: 0,
            build: mandrake_net::player_data::BUILD_NUMBER,
            version: u32::from(mandrake_net::player_data::GAMEPLAY_VERSION),
            field_28: 0,
            plugin_count: 0,
        },
        plugins: PluginList::default(),
        foundation_checksum,
        field_230: 0,
        flags: 0,
        player_count: 1,
        game_name: name.to_vec(),
        map_name: b"Gimble in the Wabe".to_vec(),
    }
}

fn wait_for_event<F>(
    conn: &mut MetaserverConnection,
    timeout: Duration,
    mut pred: F,
) -> Vec<MetaserverSessionEvent>
where
    F: FnMut(&MetaserverSessionEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        for ev in conn.poll() {
            let matched = pred(&ev);
            all.push(ev);
            if matched {
                return all;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for metaserver event; saw: {all:?}");
}

#[test]
fn metaserver_settings_toml_round_trip_and_cli_override() {
    let mut ms = MetaserverSettings {
        plugin: "GateofStormsNet".to_owned(),
        login: Text(b"Soul\xd5blighter".to_vec()),
        encoded_password: Vec::new(),
        save_password: true,
        update_appearance: true,
        last_room: Some(3),
        host_override: Some("127.0.0.1:7777".to_owned()),
        use_metaserver: true,
    };
    ms.set_password_plaintext(b"s3cr3t!");

    let base = "# user comment\n[display]\nui_zoom = 150\n\n[net]\nname = \"Alric\"\n";
    let written = with_metaserver_settings(base, &ms).expect("write [net.metaserver]");
    assert!(written.contains("# user comment\n"));
    assert!(written.contains("ui_zoom = 150\n"));
    assert!(written.contains("name = \"Alric\"\n"));
    assert!(
        !written.contains("s3cr3t!"),
        "plaintext password must never appear in mandrake.toml"
    );

    let parsed = parse_metaserver_settings(&written).expect("parse [net.metaserver]");
    assert_eq!(parsed.plugin, "GateofStormsNet");
    assert_eq!(parsed.login.0, b"Soul\xd5blighter");
    assert!(parsed.save_password);
    assert_eq!(parsed.password_plaintext(), b"s3cr3t!");
    assert!(parsed.update_appearance);
    assert_eq!(parsed.last_room, Some(3));
    assert_eq!(parsed.host_override.as_deref(), Some("127.0.0.1:7777"));

    let mut cleared = parsed.clone();
    cleared.save_password = false;
    cleared.clear_password();
    cleared.last_room = None;
    cleared.host_override = None;
    let dir = std::env::temp_dir().join(format!("m2-ms-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("mandrake.toml");
    save_metaserver_settings(&path, &cleared).expect("save file");
    let reloaded = load_metaserver_settings(&path).expect("load file");
    assert!(!reloaded.save_password);
    assert!(reloaded.encoded_password.is_empty());
    assert_eq!(reloaded.last_room, None);
    assert_eq!(reloaded.host_override, None);
    let _ = std::fs::remove_dir_all(&dir);

    let args = mandrake_client::parse_command_line(vec![
        "mandrake".into(),
        "--headless".into(),
        "--metaserver-host".into(),
        "127.0.0.1:6400".into(),
    ])
    .expect("parse --metaserver-host");
    assert!(format!("{args:?}").contains("127.0.0.1:6400"));
}

#[test]
fn inms_host_parser_room_names_and_url_safety() {
    let mut lines = vec![Vec::new(); 43];
    lines[11] = b"metaserver.example.org".to_vec();
    lines[39] = b"Newbie Room".to_vec();
    lines[40] = b"Ranked Arena".to_vec();
    lines[42] = b"Tourney Hall".to_vec();

    assert_eq!(
        parse_inms_host(&lines),
        Some(("metaserver.example.org".to_owned(), DEFAULT_LOGIN_PORT))
    );
    lines[11] = b"127.0.0.1:7123".to_vec();
    assert_eq!(
        parse_inms_host(&lines),
        Some(("127.0.0.1".to_owned(), 7123))
    );
    lines[11] = b"   ".to_vec();
    assert_eq!(parse_inms_host(&lines), None);

    let rooms = extract_inms_room_names(&lines);
    assert_eq!(
        rooms.get(&0).map(|t| t.0.as_slice()),
        Some(&b"Newbie Room"[..])
    );
    assert_eq!(
        rooms.get(&1).map(|t| t.0.as_slice()),
        Some(&b"Ranked Arena"[..])
    );
    assert_eq!(
        rooms.get(&3).map(|t| t.0.as_slice()),
        Some(&b"Tourney Hall"[..])
    );
    assert!(!rooms.contains_key(&2));

    assert_eq!(
        validate_http_url(&Text(b"https://example.org/profile".to_vec())).as_deref(),
        Ok("https://example.org/profile")
    );
    assert_eq!(
        validate_http_url(&Text(b"http://127.0.0.1/status".to_vec())).as_deref(),
        Ok("http://127.0.0.1/status")
    );
    assert!(validate_http_url(&Text(b"file:///etc/passwd".to_vec())).is_err());
    assert!(validate_http_url(&Text(b"not-a-url".to_vec())).is_err());
}

#[test]
fn native_tcp_metaserver_connection_lifecycle_scoring_and_recording_stream() {
    let server = LoopbackMetaserver::start("Connacht", "balor123", true);
    let mut conn = MetaserverConnection::new();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = wake_count.clone();
    conn.set_waker(Some(Arc::new(move || {
        wake_counter.fetch_add(1, Ordering::Relaxed);
    })));

    let mut pd =
        MetaserverPlayerData::from_appearance(&Appearance::read(&[0u8; APPEARANCE_SIZE]), false);
    pd.name = b"Connacht".to_vec();
    let login_cfg = LoginConfig {
        login_host: "127.0.0.1".to_owned(),
        login_port: server.login_addr.port(),
        login: b"Connacht".to_vec(),
        password: b"balor123".to_vec(),
        guest: false,
        update_appearance: false,
        player_data: pd,
        language: 0,
        game_kind: mandrake_net::game_kind::GameKind::Myth2,
    };

    assert!(
        conn.send_request(MetaserverRequest::ConnectLogin {
            host: "127.0.0.1".to_owned(),
            port: server.login_addr.port(),
            config: login_cfg,
        })
        .is_none()
    );

    let login_events = wait_for_event(&mut conn, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            MetaserverSessionEvent::Wire(MetaserverEvent::RoomList(_))
        )
    });
    assert!(login_events.iter().any(|ev| matches!(
        ev,
        MetaserverSessionEvent::Wire(MetaserverEvent::LoggedIn {
            user_id: 101,
            order_id: 7
        })
    )));
    assert!(wake_count.load(Ordering::Relaxed) > 0);

    thread::sleep(Duration::from_millis(50));
    let spurious: Vec<_> = conn
        .poll()
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                MetaserverSessionEvent::Wire(MetaserverEvent::Disconnected)
            )
        })
        .collect();
    assert!(
        spurious.is_empty(),
        "login EOF must not disconnect before ConnectRoom"
    );

    let target = RoomTarget {
        room_id: 0,
        host: "127.0.0.1".to_owned(),
        port: server.room_addr.port(),
        room_type: 1,
        room_flags: 3,
    };
    conn.send_request(MetaserverRequest::ConnectRoom(target));

    let room_events = wait_for_event(&mut conn, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            MetaserverSessionEvent::Wire(MetaserverEvent::GameList(_))
        )
    });
    assert!(room_events.iter().any(|ev| matches!(
        ev,
        MetaserverSessionEvent::Wire(MetaserverEvent::RoomEntered {
            room_id: 0,
            user_id: 101,
            ..
        })
    )));
    assert!(room_events.iter().any(|ev| matches!(
        ev,
        MetaserverSessionEvent::Wire(MetaserverEvent::PlayerList(players)) if players.len() == 2
    )));

    let chat = ChatPacket {
        packet_type: 0,
        flags: 0,
        unused: 0,
        color: [0xffff, 0xffff, 0xffff, 0],
        sender_id: 101,
        target_id: 0,
        sender_name: b"Connacht".to_vec(),
        message: b"Ready for Gimble!".to_vec(),
    };
    conn.send_request(MetaserverRequest::SendRoomChat(chat));
    let chat_events = wait_for_event(&mut conn, Duration::from_secs(3), |ev| {
        matches!(
            ev,
            MetaserverSessionEvent::Wire(MetaserverEvent::RoomChat(_))
        )
    });
    assert!(chat_events.iter().any(|ev| matches!(
        ev,
        MetaserverSessionEvent::Wire(MetaserverEvent::RoomChat(c)) if c.message == b"Ready for Gimble!"
    )));

    let desc = sample_game_description(b"Test Match", 0x144a_14d3);
    let blob = MetaserverGameBlob::from_game_description(&desc, 0);
    conn.send_request(MetaserverRequest::SyncGameAdd {
        port: 3453,
        order_index: 0,
        blob: Box::new(blob),
    });
    let host_events = wait_for_event(&mut conn, Duration::from_secs(3), |ev| {
        matches!(
            ev,
            MetaserverSessionEvent::Wire(MetaserverEvent::GameList(list))
                if list.iter().any(|g| g.aux.game_id == 500)
        )
    });
    assert!(!host_events.is_empty());

    conn.send_request(MetaserverRequest::SetPlayerMode(player_mode::DEAF));
    conn.send_request(MetaserverRequest::ResetScoring);
    conn.send_request(MetaserverRequest::SendGamePlayerList {
        game_id: 500,
        player_ids: vec![101, 202],
    });
    conn.send_request(MetaserverRequest::SendStartGame {
        game_id: 500,
        time_limit_secs: 900,
    });

    let mut sim = Simulation::new(0x1234);
    sim.current_tick = 1800;
    sim.engine.game_type = 2;
    sim.engine.players.players = vec![
        Player {
            flags: 1,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        },
        Player {
            flags: 1 | 4,
            field_09: 0,
            team: 1,
            field_0b: 1,
            id: 1,
        },
        Player {
            flags: 0,
            field_09: 1,
            team: 2,
            field_0b: 2,
            id: -1,
        },
    ];
    sim.engine.players.teams = vec![
        Team {
            flags: 0,
            players: 1,
            player: 0,
        },
        Team {
            flags: 1,
            players: 1,
            player: 1,
        },
    ];
    sim.engine.statistics.team_rankings = vec![
        TeamRanking {
            team: 0,
            rank: 0,
            score: 12,
            ..Default::default()
        },
        TeamRanking {
            team: 1,
            rank: 1,
            score: 4,
            ..Default::default()
        },
    ];
    sim.engine.statistics.player_rankings = vec![
        PlayerRanking {
            player: 0,
            parent: -1,
            kills: 15,
            losses: 3,
            damage_dealt: 4200,
            damage_taken: 1100,
            ..Default::default()
        },
        PlayerRanking {
            player: 1,
            parent: -1,
            kills: 3,
            losses: 15,
            damage_dealt: 1100,
            damage_taken: 4200,
            ..Default::default()
        },
    ];

    let mut p0 = PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    p0.net_id = 0;
    p0.metaserver = 1;
    p0.metaserver_id = 101;
    let mut p1 = PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    p1.net_id = 1;
    p1.metaserver = 1;
    p1.metaserver_id = 202;
    let ngd = new_game_data(&desc, &[p0, p1], 0).expect("new_game_data");

    let teams_pkt = metaserver_game_player_teams_from_sim(500, &sim, Some(&ngd));
    assert_eq!(teams_pkt.teams.len(), 2);
    assert_eq!(teams_pkt.teams[0].player_id, 101);
    assert_eq!(teams_pkt.teams[0].team_index, 0);
    assert_eq!(teams_pkt.teams[1].player_id, 202);
    assert_eq!(teams_pkt.teams[1].team_index, 1);

    let score_pkt = metaserver_game_score_from_sim(500, &sim, Some(&ngd), 101);
    assert_eq!(score_pkt.game_id, 500);
    assert_eq!(score_pkt.game_type, 2);
    assert_eq!(score_pkt.elapsed_time, 1800);
    assert_eq!(score_pkt.time_limit, 15 * 1800);
    assert_eq!(score_pkt.host_player_id, 101);
    assert_eq!(score_pkt.team_count, 2);
    assert_eq!(score_pkt.teams[0].place, 0);
    assert_eq!(score_pkt.teams[0].captain_index, 0);
    assert!(!score_pkt.is_tied(0));
    assert_eq!(score_pkt.teams[0].eliminated, 0);
    assert_eq!(score_pkt.teams[1].place, 1);
    assert_eq!(score_pkt.teams[1].captain_index, 1);
    assert_eq!(score_pkt.teams[1].eliminated, 1);
    assert_eq!(score_pkt.player_count, 2);
    assert_eq!(score_pkt.players[0].metaserver_id, 101);
    assert_eq!(score_pkt.players[0].finished, 1);
    assert_eq!(score_pkt.players[0].units_killed, 15);
    assert_eq!(score_pkt.players[1].metaserver_id, 202);
    assert_eq!(score_pkt.players[1].finished, 0);
    assert_eq!(score_pkt.players[1].units_lost, 15);

    conn.send_request(MetaserverRequest::SendGamePlayerTeams(teams_pkt));
    conn.send_request(MetaserverRequest::SetRecordingStream(true));

    let mut streamer = MetaserverRecordingStream::new();
    streamer.set_active(true);
    let rec_game = NewGameData::solo(&SoloNewGame {
        mesh: FourCC(*b"85gi"),
        difficulty: 2,
        seed: 0x1234,
        options: 0,
        plugins: Vec::new(),
    });
    let header_chunks = streamer.build_header_chunks(&rec_game, &[]);
    assert!(!header_chunks.is_empty());
    assert!(
        header_chunks
            .iter()
            .all(|c| c.len() <= RECORDING_HEADER_CHUNK_SIZE)
    );
    for chunk in header_chunks {
        conn.send_request(MetaserverRequest::SendRecordingHeader(chunk));
    }

    let commands = vec![
        CommandPacket {
            tick: 120,
            player_index: 0,
            command_type: CommandType::Sync,
            payload: sync_command(0x1111, 120),
            raw_payload: Vec::new(),
        },
        CommandPacket {
            tick: 240,
            player_index: 0,
            command_type: CommandType::Sync,
            payload: sync_command(0x2222, 240),
            raw_payload: Vec::new(),
        },
    ];
    let (cmd_chunks, end_tick) = streamer.finish(&commands, 300);
    assert_eq!(end_tick, Some(300));
    for chunk in cmd_chunks {
        conn.send_request(MetaserverRequest::SendRecordingCommand(chunk));
    }
    conn.send_request(MetaserverRequest::SendRecordingEnd { final_tick: 300 });
    conn.send_request(MetaserverRequest::SendGameScore(Box::new(score_pkt)));
    conn.send_request(MetaserverRequest::SyncGameRemove);
    conn.send_request(MetaserverRequest::Disconnect);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let cap = server.captured.lock().unwrap();
        if cap.logged_out && cap.recording_final_tick == Some(300) && !cap.scores.is_empty() {
            break;
        }
        drop(cap);
        thread::sleep(Duration::from_millis(10));
    }

    let cap = server.captured.lock().unwrap();
    assert!(cap.logged_out);
    assert!(
        cap.keepalives_received >= 1,
        "worker must echo server keepalives"
    );
    assert!(cap.reset_scoring);
    assert!(cap.game_removed);
    assert_eq!(cap.player_lists, vec![(500, vec![101, 202])]);
    assert_eq!(cap.start_time_limits, vec![900]);
    assert_eq!(cap.player_teams.len(), 1);
    assert_eq!(cap.scores.len(), 1);
    assert_eq!(cap.recording_final_tick, Some(300));

    // As the original game streams a film: a bare header, then one command per message. The
    // metaserver may pack them into blocks; a block per command is the simplest valid film.
    assert_eq!(mandrake_rec::header::data_offset(&cap.recording_header), 0);
    assert_eq!(
        cap.recording_commands,
        commands
            .iter()
            .map(CommandPacket::to_bytes)
            .collect::<Vec<_>>()
    );
    let mut assembled = mandrake_rec::writer::tag_header(
        b"Streamed Match",
        mandrake_rec::writer::RECORDING_GROUP,
        FourCC(*b"film"),
        mandrake_rec::writer::RECORDING_VERSION,
    )
    .to_vec();
    assembled.extend_from_slice(&cap.recording_header);
    for command in &cap.recording_commands {
        assembled.extend_from_slice(&0u32.to_be_bytes());
        assembled.extend_from_slice(&(command.len() as u16).to_be_bytes());
        assembled.extend_from_slice(&1u16.to_be_bytes());
        assembled.extend_from_slice(command);
    }
    assembled.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
    let data_offset = mandrake_rec::header::data_offset(&assembled);
    assembled[data_offset + 8..data_offset + 12].copy_from_slice(&300u32.to_be_bytes());
    let parsed = Recording::from_bytes(&assembled).expect("streamed .m2rec parses cleanly");
    assert_eq!(parsed.header.end_tick, 300);
    assert_eq!(parsed.header.mesh_tag_id, FourCC(*b"85gi"));
    assert_eq!(parsed.total_command_count(), 2);
    drop(cap);

    server.shutdown();
}

#[test]
fn metaserver_game_transport_no_greeting_and_reverse_connect() {
    let foundation = 0x144a_14d3;
    let desc = sample_game_description(b"Meta Direct", foundation);
    let mut host_pd =
        PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    host_pd.metaserver = 1;
    host_pd.metaserver_id = 101;
    let mut host = Endpoint::host_at_with_mode(
        "127.0.0.1:0".parse().unwrap(),
        HostOptions {
            player: JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: host_pd,
            },
            password: Vec::new(),
            description: desc,
        },
        HostMode::METASERVER,
        0,
    )
    .expect("host metaserver endpoint");
    let host_addr = host.listen_addr().expect("listen addr");

    let mut joiner_pd =
        PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    joiner_pd.metaserver = 1;
    joiner_pd.metaserver_id = 202;
    let mut joiner = Endpoint::join_metaserver(
        host_addr,
        JoinRequest {
            name: b"Joiner".to_vec(),
            password: Vec::new(),
            player: joiner_pd,
        },
        None,
        0,
    )
    .expect("join metaserver endpoint");

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut joined = false;
    while Instant::now() < deadline && !joined {
        let _ = host.poll(10);
        for ev in joiner.poll(10) {
            if matches!(ev, mandrake_net::endpoint::Event::Joined { .. }) {
                joined = true;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        joined,
        "metaserver joiner must join host without UDP greeting"
    );

    let zero_cs_desc = sample_game_description(b"Real 1.8.5 Host", 0);
    let mut host0_pd =
        PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    host0_pd.metaserver = 1;
    host0_pd.metaserver_id = 303;
    let mut host0 = Endpoint::host_at_with_mode(
        "127.0.0.1:0".parse().unwrap(),
        HostOptions {
            player: JoinRequest {
                name: b"Host0".to_vec(),
                password: Vec::new(),
                player: host0_pd,
            },
            password: Vec::new(),
            description: zero_cs_desc,
        },
        HostMode::METASERVER,
        0,
    )
    .expect("host zero-checksum metaserver endpoint");
    let host0_addr = host0.listen_addr().expect("host0 listen addr");
    let mut joiner0_pd =
        PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    joiner0_pd.metaserver = 1;
    joiner0_pd.metaserver_id = 404;
    let mut joiner0 = Endpoint::join_metaserver(
        host0_addr,
        JoinRequest {
            name: b"Joiner0".to_vec(),
            password: Vec::new(),
            player: joiner0_pd,
        },
        None,
        0,
    )
    .expect("join zero-checksum metaserver endpoint");
    let deadline0 = Instant::now() + Duration::from_secs(3);
    let mut saw_desc0 = false;
    while Instant::now() < deadline0 && !saw_desc0 {
        let _ = host0.poll(10);
        for ev in joiner0.poll(10) {
            if matches!(ev, mandrake_net::endpoint::Event::Description(_)) {
                saw_desc0 = true;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        saw_desc0,
        "metaserver TCP join must accept host GameDescription with foundation_checksum == 0"
    );
    joiner0.leave();
    host0.leave();

    let proxy_listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy listener");
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let accept_thread = thread::spawn(move || proxy_listener.accept().expect("accept outbound"));
    let outbound = Connection::connect_outbound_host_peer(proxy_addr, Duration::from_secs(2))
        .expect("outbound host peer");
    let peer_id = host
        .accept_outbound_peer(outbound)
        .expect("host accepts outbound peer");
    assert!(peer_id > 0);
    let (_peer_stream, _) = accept_thread.join().unwrap();

    joiner.leave();
    host.leave();
}

#[test]
fn myth2_coop_score_treats_any_non_victory_as_loss() {
    let mut desc = sample_game_description(b"Co-op Match", 0x144a_14d3);
    desc.parameters.options = mandrake_common::game_options::COOPERATIVE;
    let mut p0 = PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    p0.net_id = 0;
    p0.metaserver = 1;
    p0.metaserver_id = 101;
    let ngd = new_game_data(&desc, &[p0], 0).expect("new_game_data");

    let build_sim = |game_options: u32, end_code: i16| {
        let mut sim = Simulation::new(0x1234);
        sim.current_tick = 900;
        sim.engine.game_type = 0;
        sim.engine.game_options = game_options;
        sim.engine.game.end_code = end_code;
        sim.engine.players.players = vec![Player {
            flags: 1,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        }];
        sim.engine.players.teams = vec![Team {
            flags: 0,
            players: 1,
            player: 0,
        }];
        sim.engine.statistics.team_rankings = vec![TeamRanking {
            team: 0,
            rank: 0,
            score: 10,
            ..Default::default()
        }];
        sim.engine.statistics.player_rankings = vec![PlayerRanking {
            player: 0,
            parent: -1,
            kills: 5,
            ..Default::default()
        }];
        sim
    };

    let coop = mandrake_common::game_options::COOPERATIVE;
    let win = metaserver_game_score_from_sim(501, &build_sim(coop, 1), Some(&ngd), 101);
    assert_eq!(win.team_count, 1);
    assert_eq!(win.teams[0].place, 0);

    for end_code in [0, 2, 3] {
        let loss = metaserver_game_score_from_sim(501, &build_sim(coop, end_code), Some(&ngd), 101);
        assert_eq!(
            loss.teams[0].place, 1,
            "co-op end_code {end_code} should place second"
        );
    }

    for end_code in [0, 2, 3] {
        let mp = metaserver_game_score_from_sim(502, &build_sim(0, end_code), Some(&ngd), 101);
        assert_eq!(
            mp.teams[0].place, 0,
            "non-co-op end_code {end_code} should keep first place"
        );
    }
}

#[test]
fn discover_metaserver_config_defaults_to_bagrada_and_preserves_plugin_selection() {
    use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
    use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
    use mandrake_tag::tagset::TYPE_COMPONENT;

    let build_inms_monolith = |file_type: i16, name: &str, host: &str, rooms: &[&str]| -> Vec<u8> {
        let mut lines: Vec<String> = (0..39).map(|i| format!("line-{i}")).collect();
        lines[11] = host.to_owned();
        for room in rooms {
            lines.push((*room).to_owned());
        }
        let mut raw = Vec::new();
        for line in lines {
            raw.extend_from_slice(line.as_bytes());
            raw.push(b'\r');
        }
        raw.push(0);

        let mono_header = SBMonoHeader {
            r#type: file_type,
            version: 0,
            name: encode_c_string(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tag = MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("inms"),
                tag_type: FourCC::new(*b"stli"),
                tag_id: FourCC::new(*b"inms"),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: raw,
        };
        write_monolith(&mono_header, &[], &[tag]).expect("write synthetic monolith")
    };

    let dir = std::env::temp_dir().join(format!(
        "mandrake-m2-metaserver-defaults-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tags")).expect("create tags dir");
    std::fs::create_dir_all(dir.join("plugins")).expect("create plugins dir");

    std::fs::write(
        dir.join("tags/small install"),
        build_inms_monolith(1, "small install", "bungie.net", &["Bungie Room", "Ranked"]),
    )
    .expect("write synthetic small install");

    let no_plugin = discover_metaserver_config(&dir, MetaserverSettings::default(), None, None);
    assert_eq!(no_plugin.default_host, DEFAULT_METASERVER_HOST);
    assert_eq!(no_plugin.default_port, DEFAULT_LOGIN_PORT);
    assert_eq!(
        no_plugin.active_endpoint(),
        (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT)
    );
    assert_eq!(
        no_plugin.room_names.get(&0),
        Some(&Text(b"Bungie Room".to_vec()))
    );
    assert_eq!(
        no_plugin.room_names.get(&1),
        Some(&Text(b"Ranked".to_vec()))
    );

    std::fs::write(
        dir.join("plugins/GateofStormsNet"),
        build_inms_monolith(
            TYPE_COMPONENT,
            "GateofStormsNet",
            "gateofstorms.net:6322",
            &["GoS Lobby"],
        ),
    )
    .expect("write synthetic metaserver plugin");

    let with_plugin = discover_metaserver_config(
        &dir,
        MetaserverSettings::default(),
        Some("GateofStormsNet".to_owned()),
        None,
    );
    assert_eq!(
        with_plugin.active_endpoint(),
        ("gateofstorms.net".to_owned(), 6322)
    );
    assert_eq!(
        with_plugin.room_names.get(&0),
        Some(&Text(b"GoS Lobby".to_vec()))
    );

    let default_with_installed =
        discover_metaserver_config(&dir, MetaserverSettings::default(), None, None);
    assert_eq!(
        default_with_installed.active_endpoint(),
        (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT)
    );

    let with_cli = discover_metaserver_config(
        &dir,
        MetaserverSettings::default(),
        Some("GateofStormsNet".to_owned()),
        Some("127.0.0.1:6400"),
    );
    assert_eq!(with_cli.active_endpoint(), ("127.0.0.1".to_owned(), 6400));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn myth2_host_midgame_quit_sends_tied_game_score_before_sync_game_remove_and_guards_duplicates() {
    use mandrake_client::metaserver::{
        MetaserverDrainState, dispatch_common_metaserver_request, report_myth2_metaserver_map_over,
        update_metaserver_user_id,
    };
    use mandrake_session::metaserver::{
        MetaserverAction, MetaserverConfig, MetaserverPlugin, MetaserverScreen,
    };
    use mandrake_session::net::{CODE_START, NetEvent, NetSettings, Networking};
    use mandrake_session::{Action, Catalog, GameEvent, Progress, Screen, Session};

    let foundation = 0x144a_14d3;
    let server = LoopbackMetaserver::start_with_checksum("Connacht", "balor123", false, foundation);
    let mut conn = MetaserverConnection::new();
    let mut recording_stream = MetaserverRecordingStream::new();
    let mut active_game_id = 0u32;
    let mut user_id = 0u32;
    let mut score_reported_for_match = false;

    let mut session = Session::new(Catalog::default(), Progress::default());
    let mut net_settings = NetSettings::default();
    net_settings.set_name(&Text(b"Connacht".to_vec()));
    net_settings.set_team(&Text(b"Heron Guard".to_vec()));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: net_settings,
        plugins: Vec::new(),
        foundation_checksum: foundation,
        allow_downloads: false,
        server: None,
    }))));
    let endpoint = format!("127.0.0.1:{}", server.login_addr.port());
    session.set_metaserver_config(MetaserverConfig {
        installed_plugins: vec![MetaserverPlugin::from_host_spec("Local", &endpoint)],
        active_plugin: Some("Local".to_owned()),
        default_host: "127.0.0.1".to_owned(),
        default_port: server.login_addr.port(),
        ..MetaserverConfig::default()
    });
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();

    let drain = |session: &mut Session,
                 conn: &mut MetaserverConnection,
                 active_game_id: &mut u32,
                 user_id: &mut u32,
                 score_reported_for_match: &mut bool,
                 recording_stream: &mut MetaserverRecordingStream| {
        for req in session.drain_metaserver_requests() {
            let _ = dispatch_common_metaserver_request(
                MetaserverDrainState {
                    conn,
                    active_game_id,
                    user_id,
                    score_reported_for_match,
                    recording_stream: Some(recording_stream),
                    log_prefix: "test",
                },
                req,
            );
        }
    };
    let pump = |session: &mut Session,
                conn: &mut MetaserverConnection,
                active_game_id: &mut u32,
                user_id: &mut u32,
                score_reported_for_match: &mut bool,
                recording_stream: &mut MetaserverRecordingStream| {
        drain(
            session,
            conn,
            active_game_id,
            user_id,
            score_reported_for_match,
            recording_stream,
        );
        for ev in conn.poll() {
            update_metaserver_user_id(user_id, &ev);
            session.metaserver_event(ev);
        }
        drain(
            session,
            conn,
            active_game_id,
            user_id,
            score_reported_for_match,
            recording_stream,
        );
    };

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Connacht".to_vec()),
        password: Text(b"balor123".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        pump(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut user_id,
            &mut score_reported_for_match,
            &mut recording_stream,
        );
        if matches!(
            session.metaserver_screen(),
            Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(0) && !r.games.is_empty()
        ) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(user_id, 101);

    let build_unfinished_two_team_sim = |tick: u32, initialized_rankings: bool| {
        let mut sim = Simulation::new(0x1234);
        sim.current_tick = tick;
        sim.engine.game_type = 2;
        sim.engine.game.end_code = 0;
        sim.engine.players.players = vec![
            Player {
                flags: 1,
                field_09: 0,
                team: 0,
                field_0b: 0,
                id: 0,
            },
            Player {
                flags: 1,
                field_09: 0,
                team: 1,
                field_0b: 1,
                id: 1,
            },
        ];
        sim.engine.players.teams = vec![
            Team {
                flags: 0,
                players: 1,
                player: 0,
            },
            Team {
                flags: 0,
                players: 1,
                player: 1,
            },
        ];
        sim.engine.statistics =
            mandrake_sim::statistics::Statistics::new_map(&sim.engine.players, &[]);
        if initialized_rankings {
            sim.engine.statistics.rebuilds = 1;
            sim.engine.statistics.team_rankings = vec![
                TeamRanking {
                    team: 0,
                    rank: 0,
                    ..TeamRanking::default()
                },
                TeamRanking {
                    team: 1,
                    rank: 0,
                    ..TeamRanking::default()
                },
            ];
        }
        sim
    };

    let desc = sample_game_description(b"Midgame Quit Match", foundation);
    let mut p0 = PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    p0.net_id = 0;
    p0.metaserver = 1;
    p0.metaserver_id = 101;
    let mut p1 = PlayerData::read(&[0u8; mandrake_net::player_data::PLAYER_DATA_SIZE]).unwrap();
    p1.net_id = 1;
    p1.ready = 1;
    p1.metaserver = 1;
    p1.metaserver_id = 202;
    let ngd = new_game_data(&desc, &[p0, p1.clone()], 0).expect("new_game_data");

    let start_hosted_match = |session: &mut Session,
                              conn: &mut MetaserverConnection,
                              active_game_id: &mut u32,
                              user_id: &mut u32,
                              score_reported_for_match: &mut bool,
                              recording_stream: &mut MetaserverRecordingStream,
                              name: &[u8],
                              sim: &Simulation|
     -> u32 {
        session.metaserver_action(MetaserverAction::HostGame {
            name: Text(name.to_vec()),
            password: Text::default(),
            port: 3453,
            autohost: false,
        });
        let _ = session.take_requests();
        session.game_event(GameEvent::Net(NetEvent::Listening));
        let host_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < host_deadline {
            pump(
                session,
                conn,
                active_game_id,
                user_id,
                score_reported_for_match,
                recording_stream,
            );
            let saw_gid = server
                .captured
                .lock()
                .unwrap()
                .games_added
                .iter()
                .any(|g| g.game_name == name);
            if saw_gid {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..10 {
            pump(
                session,
                conn,
                active_game_id,
                user_id,
                score_reported_for_match,
                recording_stream,
            );
            thread::sleep(Duration::from_millis(5));
        }
        session.game_event(GameEvent::Net(NetEvent::Player(Box::new(p1.clone()))));
        session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
        let _ = session.take_requests();
        drain(
            session,
            conn,
            active_game_id,
            user_id,
            score_reported_for_match,
            recording_stream,
        );
        assert!(*active_game_id >= 500);
        assert!(recording_stream.is_active());

        *score_reported_for_match = false;
        session.game_event(GameEvent::Loaded);
        session.game_event(GameEvent::Net(NetEvent::AllSynced));
        assert!(matches!(session.screen(), Screen::Playing { .. }));

        let teams = metaserver_game_player_teams_from_sim(*active_game_id, sim, Some(&ngd));
        session.metaserver_event(MetaserverSessionEvent::GamePlayerTeamsReady(teams));
        for chunk in recording_stream.build_header_chunks(&ngd, &[]) {
            session.metaserver_event(MetaserverSessionEvent::RecordingHeaderChunk(chunk));
        }
        drain(
            session,
            conn,
            active_game_id,
            user_id,
            score_reported_for_match,
            recording_stream,
        );
        *active_game_id
    };

    let sim1 = build_unfinished_two_team_sim(0, false);
    let gid1 = start_hosted_match(
        &mut session,
        &mut conn,
        &mut active_game_id,
        &mut user_id,
        &mut score_reported_for_match,
        &mut recording_stream,
        b"Midgame Quit Match",
        &sim1,
    );
    assert_eq!(gid1, 500);

    session.act(Action::OpenPause);
    assert!(report_myth2_metaserver_map_over(
        &mut session,
        &mut score_reported_for_match,
        &mut recording_stream,
        true,
        active_game_id,
        user_id,
        &sim1,
        Some(&ngd),
    ));
    assert!(score_reported_for_match);
    assert!(!report_myth2_metaserver_map_over(
        &mut session,
        &mut score_reported_for_match,
        &mut recording_stream,
        true,
        active_game_id,
        user_id,
        &sim1,
        Some(&ngd),
    ));
    session.act(Action::QuitToMenu);
    let _ = session.take_requests();
    drain(
        &mut session,
        &mut conn,
        &mut active_game_id,
        &mut user_id,
        &mut score_reported_for_match,
        &mut recording_stream,
    );
    assert_eq!(active_game_id, 0);
    assert!(
        !score_reported_for_match,
        "SyncGameRemove must reset score_reported_for_match for subsequent matches"
    );

    let wait1 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < wait1 {
        let cap = server.captured.lock().unwrap();
        if cap.game_removed && cap.scores.len() == 1 {
            break;
        }
        drop(cap);
        thread::sleep(Duration::from_millis(5));
    }
    {
        let cap = server.captured.lock().unwrap();
        assert_eq!(cap.scores.len(), 1);
        let score = &cap.scores[0];
        assert_eq!(score.game_id, 500);
        assert_eq!(score.host_player_id, 101);
        assert_eq!(score.team_count, 2);
        assert_eq!(score.teams[0].place, 0);
        assert_eq!(score.teams[1].place, 0);
        assert!(score.is_tied(0));
        let score_idx = cap
            .wire_order
            .iter()
            .position(|&op| op == "game_score")
            .expect("game_score wire packet");
        let rec_end_idx = cap
            .wire_order
            .iter()
            .position(|&op| op == "recording_end")
            .expect("recording_end wire packet");
        let remove_idx = cap
            .wire_order
            .iter()
            .position(|&op| op == "remove_game")
            .expect("remove_game wire packet");
        assert!(
            score_idx < remove_idx,
            "GameScorePacket must precede SyncGameRemove on mid-game quit: {:?}",
            cap.wire_order
        );
        assert!(
            rec_end_idx < remove_idx,
            "RecordingStreamEnd must precede SyncGameRemove on mid-game quit: {:?}",
            cap.wire_order
        );
    }

    let mut sim2 = build_unfinished_two_team_sim(600, true);
    sim2.engine.statistics.team_rankings[1].rank = 1;
    let gid2 = start_hosted_match(
        &mut session,
        &mut conn,
        &mut active_game_id,
        &mut user_id,
        &mut score_reported_for_match,
        &mut recording_stream,
        b"Finished Match",
        &sim2,
    );
    assert!(gid2 > gid1);
    assert!(report_myth2_metaserver_map_over(
        &mut session,
        &mut score_reported_for_match,
        &mut recording_stream,
        true,
        active_game_id,
        user_id,
        &sim2,
        Some(&ngd),
    ));
    drain(
        &mut session,
        &mut conn,
        &mut active_game_id,
        &mut user_id,
        &mut score_reported_for_match,
        &mut recording_stream,
    );
    assert!(
        !report_myth2_metaserver_map_over(
            &mut session,
            &mut score_reported_for_match,
            &mut recording_stream,
            true,
            active_game_id,
            user_id,
            &sim2,
            Some(&ngd),
        ),
        "quit after map_over must not send a second GameScorePacket"
    );
    session.act(Action::OpenPause);
    session.act(Action::QuitToMenu);
    session.metaserver_action(MetaserverAction::Disconnect);
    drain(
        &mut session,
        &mut conn,
        &mut active_game_id,
        &mut user_id,
        &mut score_reported_for_match,
        &mut recording_stream,
    );

    let wait2 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < wait2 {
        let cap = server.captured.lock().unwrap();
        if cap.logged_out {
            break;
        }
        drop(cap);
        thread::sleep(Duration::from_millis(5));
    }
    {
        let cap = server.captured.lock().unwrap();
        assert_eq!(cap.scores.len(), 2);
        assert_eq!(cap.scores[1].game_id, gid2);
        assert!(!cap.scores[1].is_tied(0));
    }

    server.shutdown();
}
