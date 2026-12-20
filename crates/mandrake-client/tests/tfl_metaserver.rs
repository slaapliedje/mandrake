#![cfg(not(target_arch = "wasm32"))]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mandrake_client::metaserver::MetaserverConnection;
use mandrake_client::settings::{
    load_metaserver_settings, load_tfl_metaserver_settings, parse_metaserver_settings,
    parse_tfl_metaserver_settings, save_metaserver_settings, save_tfl_metaserver_settings,
    with_metaserver_settings, with_tfl_metaserver_settings,
};
use mandrake_client::tfl::metaserver::{
    discover_tfl_installed_plugins, discover_tfl_metaserver_config,
    discover_tfl_metaserver_config_in_dir, read_tfl_metaserver_room_art,
    tfl_game_player_teams_from_parts, tfl_game_score_from_parts,
};
use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, Event, HostEvent, HostMode, HostOptions};
use mandrake_net::game_kind::{GameKind, TFL_GAMEPLAY_VERSION};
use mandrake_net::metaserver::client::MetaserverEvent;
use mandrake_net::metaserver::crypto::{
    AuthType, CHALLENGE_SALT_LEN, DhKeyPair, SESSION_KEY_LEN, password_challenge_response,
};
use mandrake_net::metaserver::wire::{
    ChatPacket, DEFAULT_LOGIN_PORT, FrameSplitter, GameAuxData, GameListEntry, GamePlayerTeams,
    GameScorePacket, MetaserverGameBlob, MetaserverPacket, MetaserverPlayerData, PlayerAuxData,
    PlayerListEntry, ROOM_TOKEN_LEN, RoomInfo, message_code, verb,
};
use mandrake_net::player_data::{
    JoinRequest, PlayerData, TFL_BUILD_NUMBER, TFL_PLAYER_VERSION, until_nul,
};
use mandrake_net::tfl::{NO_PLUGIN, TflWireMode};
use mandrake_rec::tfl::TflFilmPlayer;
use mandrake_session::metaserver::{
    DEFAULT_METASERVER_HOST, MetaserverAction, MetaserverRequest, MetaserverScreen,
    MetaserverSessionEvent, MetaserverSettings,
};
use mandrake_session::net::{NetEvent, NetRequest, Networking};
use mandrake_session::tfl::{TflGame, TflPrefs};
use mandrake_session::{Action, GameEvent, Request, Session, Text};
use mandrake_tag::TagArchive;
use mandrake_tag::tfl::GorTagHeader;
use mandrake_tfl_sim::statistics::Statistics;

#[derive(Default)]
struct TflLoopbackCaptured {
    login_apps: Vec<Vec<u8>>,
    login_player_versions: Vec<(u16, u16)>,
    version_controls: Vec<(u32, u32)>,
    room_chats: Vec<ChatPacket>,
    games_added: Vec<MetaserverGameBlob>,
    game_removed: bool,
    player_lists: Vec<(u32, Vec<u32>)>,
    player_teams: Vec<GamePlayerTeams>,
    start_time_limits: Vec<i32>,
    scores: Vec<GameScorePacket>,
    recording_packets: usize,
    logged_out: bool,
}

struct TflLoopbackMetaserver {
    login_addr: SocketAddr,
    captured: Arc<Mutex<TflLoopbackCaptured>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl TflLoopbackMetaserver {
    fn start(expected_user: &str, expected_password: &str) -> Self {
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
        let captured = Arc::new(Mutex::new(TflLoopbackCaptured::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = [0x4bu8; ROOM_TOKEN_LEN];

        let login_stop = stop.clone();
        let login_captured = captured.clone();
        let user = expected_user.as_bytes().to_vec();
        let password = expected_password.as_bytes().to_vec();
        let room_port = room_addr.port();
        let login_thread = thread::spawn(move || {
            while !login_stop.load(Ordering::Relaxed) {
                match login_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_login_conn(
                            stream,
                            &user,
                            &password,
                            token,
                            room_port,
                            &login_captured,
                        );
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
                        let _ =
                            handle_room_conn(stream, token, room_port, &room_stop, &room_captured);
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

impl Drop for TflLoopbackMetaserver {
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
    vec![RoomInfo {
        room_id: 0,
        player_count: 1,
        host_ip: u32::from(Ipv4Addr::LOCALHOST),
        port: room_port,
        game_count: 0,
        room_type: 1,
        room_flags: 3,
        unused: [0; 4],
    }]
}

fn handle_login_conn(
    mut stream: TcpStream,
    expected_user: &[u8],
    expected_password: &[u8],
    token: [u8; ROOM_TOKEN_LEN],
    room_port: u16,
    captured: &Arc<Mutex<TflLoopbackCaptured>>,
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
    {
        let mut cap = captured.lock().unwrap();
        cap.login_apps
            .push(until_nul(&login.application_name).to_vec());
        if let Ok(pd) = MetaserverPlayerData::read(&login.player_data) {
            cap.login_player_versions.push((pd.version, pd.build));
        }
    }

    let salt = [0x22u8; CHALLENGE_SALT_LEN];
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
    let expected = password_challenge_response(expected_password, &salt, AuthType::Md5);
    if until_nul(&login.login_name) != expected_user || resp != expected {
        send_packet(
            &mut stream,
            &MetaserverPacket::Message {
                code: message_code::BAD_PASSWORD,
                text: b"Invalid credentials".to_vec(),
            },
            Some(&key),
        );
        return Some(());
    }

    send_packet(
        &mut stream,
        &MetaserverPacket::VersionCheckRequest,
        Some(&key),
    );
    let MetaserverPacket::VersionControl {
        game_version,
        build_number,
        ..
    } = read_next_packet(&mut stream, &mut splitter, Duration::from_secs(3))?
    else {
        return None;
    };
    captured
        .lock()
        .unwrap()
        .version_controls
        .push((game_version, build_number));

    send_packet(
        &mut stream,
        &MetaserverPacket::LoginSuccessful {
            user_id: 101,
            order_id: 0,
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
    stop: &Arc<AtomicBool>,
    captured: &Arc<Mutex<TflLoopbackCaptured>>,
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
        &MetaserverPacket::MessageOfTheDay(b"Welcome to TFL loopback!".to_vec()),
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::PlayerList(vec![PlayerListEntry {
            aux: PlayerAuxData {
                verb: verb::ADD,
                flags: 0,
                ranking: 1500,
                player_id: 101,
                room_id: 0,
                caste_icon: 5,
                player_data_length: raw_pd.len() as u16,
                order_id: 0,
                unused: 0,
            },
            raw_data: raw_pd,
        }]),
        Some(&key),
    );
    send_packet(
        &mut stream,
        &MetaserverPacket::RoomList(sample_rooms(room_port)),
        Some(&key),
    );

    let mut next_game_id = 700u32;
    let mut buf = [0u8; 4096];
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
                MetaserverPacket::RoomBroadcast(bytes) => {
                    if let Ok(mut chat) = ChatPacket::read(&bytes) {
                        chat.sender_id = 101;
                        captured.lock().unwrap().room_chats.push(chat.clone());
                        let _ = send_packet(
                            &mut stream,
                            &MetaserverPacket::RoomBroadcast(chat.to_bytes()),
                            Some(&key),
                        );
                    }
                }
                MetaserverPacket::GameData {
                    port, game_data, ..
                } => {
                    if let Ok(blob) = MetaserverGameBlob::read(&game_data) {
                        captured.lock().unwrap().games_added.push(blob);
                    }
                    let gid = next_game_id;
                    next_game_id += 1;
                    let entry = GameListEntry {
                        aux: GameAuxData {
                            game_id: gid,
                            host_ip: u32::from_be_bytes([127, 0, 0, 1]),
                            port,
                            verb: verb::ADD as u8,
                            game_data_length: game_data.len() as u16,
                            seconds_remaining: 1800,
                            ..GameAuxData::default()
                        },
                        raw_data: game_data,
                    };
                    let _ = send_packet(
                        &mut stream,
                        &MetaserverPacket::GameList(vec![entry]),
                        Some(&key),
                    );
                }
                MetaserverPacket::RemoveGame => {
                    captured.lock().unwrap().game_removed = true;
                }
                MetaserverPacket::GamePlayerList {
                    game_id,
                    player_ids,
                } => {
                    captured
                        .lock()
                        .unwrap()
                        .player_lists
                        .push((game_id, player_ids));
                }
                MetaserverPacket::GamePlayerTeams(teams) => {
                    captured.lock().unwrap().player_teams.push(teams);
                }
                MetaserverPacket::StartGame {
                    time_limit_secs, ..
                } => {
                    captured
                        .lock()
                        .unwrap()
                        .start_time_limits
                        .push(time_limit_secs);
                }
                MetaserverPacket::GameScore(score) => {
                    captured.lock().unwrap().scores.push(*score);
                }
                MetaserverPacket::RecordingStreamHeader(_)
                | MetaserverPacket::RecordingStreamCommand(_)
                | MetaserverPacket::RecordingStreamEnd { .. } => {
                    captured.lock().unwrap().recording_packets += 1;
                }
                MetaserverPacket::Logout => {
                    captured.lock().unwrap().logged_out = true;
                    return Some(());
                }
                _ => {}
            }
        }
    }
    Some(())
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mandrake_tfl_meta_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn synthetic_inms_archive(host_line: &str) -> TagArchive {
    let lines = [
        "Connecting...",
        "Connected",
        "Error 2",
        "Error 3",
        "Error 4",
        "Error 5",
        "Error 6",
        "Error 7",
        "OK",
        "Mute",
        "Unmute",
        host_line,
    ];
    let mut raw = Vec::new();
    for line in lines {
        raw.extend_from_slice(line.as_bytes());
        raw.push(b'\r');
    }
    raw.push(0);
    let header = GorTagHeader {
        name: "inms".to_owned(),
        name_bytes: [0; 32],
        group: FourCC(*b"stli"),
        id: FourCC(*b"inms"),
        reserved: 0,
        version: 1,
        unknown_2c: 0,
        flags: 0,
        offset: 0,
        size: raw.len() as u32,
        user_data: 0,
    };
    TagArchive::from_tfl_tags("synthetic", vec![(header, raw)])
}

#[test]
fn tfl_metaserver_settings_round_trip_and_stay_isolated_from_myth2() {
    let dir = temp_dir("settings");
    let path = dir.join("mandrake.toml");
    let initial = "# header\n[display]\nui_zoom = 125\n";
    std::fs::write(&path, initial).unwrap();

    let myth2_ms = MetaserverSettings {
        plugin: "Bagrada".to_owned(),
        login: Text(b"Myth2User".to_vec()),
        encoded_password: vec![0xaa, 0xbb, 0xcc],
        save_password: true,
        update_appearance: false,
        last_room: Some(3),
        host_override: Some("myth2.example.test:6321".to_owned()),
        ..MetaserverSettings::default()
    };
    save_metaserver_settings(&path, &myth2_ms).unwrap();

    assert_eq!(
        load_tfl_metaserver_settings(&path).unwrap(),
        MetaserverSettings::default(),
        "TFL metaserver settings must not inherit Myth II's [net.metaserver]"
    );

    let tfl_ms = MetaserverSettings {
        plugin: String::new(),
        login: Text(b"TflUser".to_vec()),
        encoded_password: vec![0x10, 0x20, 0xfe, 0x01],
        save_password: true,
        update_appearance: true,
        last_room: Some(1),
        host_override: Some("tfl.example.test:6329".to_owned()),
        ..MetaserverSettings::default()
    };
    save_tfl_metaserver_settings(&path, &tfl_ms).unwrap();

    assert_eq!(load_tfl_metaserver_settings(&path).unwrap(), tfl_ms);
    assert_eq!(load_metaserver_settings(&path).unwrap(), myth2_ms);

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# header"));
    assert!(text.contains("[net.tfl.metaserver]"), "{text}");
    assert_eq!(parse_tfl_metaserver_settings(&text).unwrap(), tfl_ms);
    assert_eq!(parse_metaserver_settings(&text).unwrap(), myth2_ms);

    let cleared = MetaserverSettings {
        save_password: false,
        ..tfl_ms.clone()
    };
    let cleared_text = with_tfl_metaserver_settings(&text, &cleared).unwrap();
    let parsed_cleared = parse_tfl_metaserver_settings(&cleared_text).unwrap();
    assert!(!parsed_cleared.save_password);
    assert!(parsed_cleared.encoded_password.is_empty());

    let updated_m2 = with_metaserver_settings(&cleared_text, &myth2_ms).unwrap();
    assert_eq!(
        parse_tfl_metaserver_settings(&updated_m2).unwrap(),
        parsed_cleared
    );

    let bad_err = parse_tfl_metaserver_settings(
        "[net.tfl.metaserver]\nsave_password = true\npassword = \"zz\"\n",
    )
    .unwrap_err();
    assert!(bad_err.contains("net.tfl.metaserver"), "{bad_err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tfl_session_end_to_end_metaserver_login_room_chat_host_join_score_and_return() {
    let tfl_data = [0x4433_2211, NO_PLUGIN];
    let server = TflLoopbackMetaserver::start("Alric", "sword");
    let archive = synthetic_inms_archive("myth.mariusnet.com");
    let config = discover_tfl_metaserver_config(
        &archive,
        MetaserverSettings::default(),
        Some(&format!(
            "{}:{}",
            server.login_addr.ip(),
            server.login_addr.port()
        )),
    );
    assert_eq!(
        config.active_endpoint(),
        (server.login_addr.ip().to_string(), server.login_addr.port())
    );

    let tfl_game = TflGame::with(
        &PathBuf::from("/nonexistent"),
        archive,
        TflPrefs::default(),
        None,
    );
    let mut session = Session::new_tfl(tfl_game, None, tfl_data);
    session.enable_metaserver(config);
    assert!(session.metaserver_available());

    let mut conn = MetaserverConnection::new();
    let mut active_game_id = 0u32;
    let mut active_user_id = 0u32;
    let mut host_ep: Option<Endpoint> = None;

    let pump_meta = |session: &mut Session,
                     conn: &mut MetaserverConnection,
                     active_game_id: &mut u32,
                     active_user_id: &mut u32,
                     host_ep: &mut Option<Endpoint>| {
        for ev in conn.poll() {
            if let MetaserverSessionEvent::Wire(
                MetaserverEvent::LoggedIn { user_id, .. }
                | MetaserverEvent::RoomEntered { user_id, .. },
            ) = &ev
                && *user_id != 0
            {
                *active_user_id = *user_id;
            }
            session.metaserver_event(ev);
        }
        for req in session.drain_metaserver_requests() {
            match req {
                MetaserverRequest::SetRecordingStream(_)
                | MetaserverRequest::SendRecordingHeader(_)
                | MetaserverRequest::SendRecordingCommand(_)
                | MetaserverRequest::SendRecordingEnd { .. }
                | MetaserverRequest::SaveSettings(_)
                | MetaserverRequest::SwitchPlugin(_)
                | MetaserverRequest::ConfigureGameTransport { .. }
                | MetaserverRequest::OpenUrl(_)
                | MetaserverRequest::HostProxyConnect(_) => {}
                MetaserverRequest::SendStartGame {
                    game_id,
                    time_limit_secs,
                } => {
                    if game_id != 0 {
                        *active_game_id = game_id;
                    }
                    let _ = conn.send_request(MetaserverRequest::SendStartGame {
                        game_id,
                        time_limit_secs,
                    });
                }
                MetaserverRequest::SendGamePlayerList {
                    game_id,
                    player_ids,
                } => {
                    if game_id != 0 {
                        *active_game_id = game_id;
                    }
                    let _ = conn.send_request(MetaserverRequest::SendGamePlayerList {
                        game_id,
                        player_ids,
                    });
                }
                MetaserverRequest::SyncGameRemove => {
                    *active_game_id = 0;
                    let _ = conn.send_request(MetaserverRequest::SyncGameRemove);
                }
                other => {
                    let _ = conn.send_request(other);
                }
            }
        }
        for req in session.take_requests() {
            match req {
                Request::Net(NetRequest::Host {
                    port,
                    password,
                    player,
                    description,
                }) => {
                    assert!(session.active_game_is_metaserver());
                    assert!(!session.active_game_uses_greeting());
                    let ep = Endpoint::host_at_with_mode(
                        SocketAddr::from(([127, 0, 0, 1], port)),
                        HostOptions {
                            player: JoinRequest {
                                name: until_nul(&player.appearance.name).to_vec(),
                                password: Vec::new(),
                                player: *player,
                            },
                            password: password.0,
                            description: *description,
                        },
                        HostMode::tfl_metaserver(TflWireMode::Mandrake),
                        0,
                    )
                    .expect("host TFL metaserver endpoint");
                    *host_ep = Some(ep);
                    session.game_event(GameEvent::Net(NetEvent::Listening));
                }
                Request::Net(NetRequest::Leave) => {
                    if let Some(ep) = host_ep.take() {
                        ep.leave();
                    }
                }
                _ => {}
            }
        }
    };

    let mut net_settings = mandrake_session::net::NetSettings::default();
    net_settings.set_name(&Text(b"Alric".to_vec()));
    net_settings.set_team(&Text(b"Legion".to_vec()));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: net_settings,
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Alric".to_vec()),
        password: Text(b"sword".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut now_ms = 0u64;
    while !matches!(session.metaserver_screen(), Some(MetaserverScreen::Room(_))) {
        assert!(
            Instant::now() < deadline,
            "timed out entering TFL medi room"
        );
        now_ms += 10;
        session.metaserver_action(MetaserverAction::Tick { now_ms });
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(active_user_id, 101);

    {
        let cap = server.captured.lock().unwrap();
        assert_eq!(cap.login_apps, vec![b"MYTH1".to_vec()]);
        assert_eq!(cap.login_player_versions, vec![(TFL_PLAYER_VERSION, 0)]);
        assert_eq!(
            cap.version_controls,
            vec![(u32::from(TFL_PLAYER_VERSION), u32::from(TFL_BUILD_NUMBER))]
        );
    }

    session.metaserver_action(MetaserverAction::SendChat(Text(
        b"Hello TFL metaserver!".to_vec(),
    )));
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for room chat");
        now_ms += 10;
        session.metaserver_action(MetaserverAction::Tick { now_ms });
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        if let Some(MetaserverScreen::Room(room)) = session.metaserver_screen()
            && room
                .chat
                .iter()
                .any(|c| c.text.0.windows(21).any(|w| w == b"Hello TFL metaserver!"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let free_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"TFL Loopback Match".to_vec()),
        password: Text::default(),
        port: free_port,
        autohost: false,
    });

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out advertising TFL game");
        now_ms += 10;
        session.metaserver_action(MetaserverAction::Tick { now_ms });
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        if host_ep.is_some() && !server.captured.lock().unwrap().games_added.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    {
        let cap = server.captured.lock().unwrap();
        let advertised = &cap.games_added[0];
        assert_eq!(advertised.foundation_checksum, !tfl_data[0]);
        assert_eq!(advertised.private_checksum, NO_PLUGIN);
        assert_eq!(advertised.parameters.version, TFL_GAMEPLAY_VERSION);
    }

    let host_addr = host_ep.as_ref().unwrap().listen_addr().unwrap();
    let mut join_player = PlayerData::new(b"Shiver", b"Dark", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_as_with_greeting(
        GameKind::Tfl,
        host_addr,
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        false,
    )
    .expect("TFL no-greeting join");

    let mut host_saw_shiver = false;
    let mut shiver_joined = false;
    for step in 1..=200 {
        let t = step * 10;
        if let Some(ep) = host_ep.as_mut() {
            for ev in ep.poll(t) {
                if let Some(ne) = NetEvent::from_endpoint(&ev) {
                    session.game_event(GameEvent::Net(ne));
                }
            }
            for he in ep.as_host_mut().unwrap().take_events() {
                if matches!(he, HostEvent::Joined { name, .. } if name == b"Shiver") {
                    host_saw_shiver = true;
                }
            }
        }
        for ev in joiner_ep.poll(t) {
            if matches!(ev, Event::Joined { .. }) {
                shiver_joined = true;
            }
        }
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        if host_saw_shiver && shiver_joined {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(host_saw_shiver);
    assert!(shiver_joined);

    let players = vec![
        TflFilmPlayer {
            slot: 0,
            name: "Alric".to_owned(),
            team_name: "Legion".to_owned(),
            primary: [0; 4],
            secondary: [0; 4],
            team: 0,
            field_02: 0,
            flags: 0,
            captain: -1,
            net_id: 0,
            field_0a: 0,
            metaserver_id: 101,
            field_10: [0; 8],
            appearance_00: 0,
            appearance_02: 0,
        },
        TflFilmPlayer {
            slot: 1,
            name: "Shiver".to_owned(),
            team_name: "Dark".to_owned(),
            primary: [0; 4],
            secondary: [0; 4],
            team: 1,
            field_02: 0,
            flags: 0,
            captain: -1,
            net_id: 1,
            field_0a: 0,
            metaserver_id: 202,
            field_10: [0; 8],
            appearance_00: 0,
            appearance_02: 0,
        },
    ];
    let teams = tfl_game_player_teams_from_parts(700, &players, &[0, 1]);
    session.metaserver_event(MetaserverSessionEvent::GamePlayerTeamsReady(teams));
    let score = tfl_game_score_from_parts(
        700,
        0,
        0,
        0,
        18_000,
        3000,
        active_user_id,
        &Statistics::default(),
        &players,
        &[0, 1],
        &[],
    );
    session.metaserver_event(MetaserverSessionEvent::GameScoringReport(Box::new(score)));

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out delivering TFL score");
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        let cap = server.captured.lock().unwrap();
        if !cap.player_teams.is_empty() && !cap.scores.is_empty() {
            assert_eq!(cap.recording_packets, 0);
            break;
        }
        drop(cap);
        thread::sleep(Duration::from_millis(5));
    }

    joiner_ep.leave();
    session.act(Action::Leave);

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out returning to TFL medi room"
        );
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        if matches!(session.metaserver_screen(), Some(MetaserverScreen::Room(_)))
            && server.captured.lock().unwrap().game_removed
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    session.metaserver_action(MetaserverAction::Disconnect);
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out logging out");
        pump_meta(
            &mut session,
            &mut conn,
            &mut active_game_id,
            &mut active_user_id,
            &mut host_ep,
        );
        if server.captured.lock().unwrap().logged_out {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    server.shutdown();
}

#[test]
fn tfl_coop_score_treats_any_non_victory_as_loss() {
    use mandrake_tfl_sim::statistics::TeamRanking;

    let players = vec![TflFilmPlayer {
        slot: 0,
        name: "Alric".to_owned(),
        team_name: "Legion".to_owned(),
        primary: [0; 4],
        secondary: [0; 4],
        team: 0,
        field_02: 0,
        flags: 0,
        captain: -1,
        net_id: 0,
        field_0a: 0,
        metaserver_id: 101,
        field_10: [0; 8],
        appearance_00: 0,
        appearance_02: 0,
    }];
    let mut stats = Statistics::default();
    stats.teams.push(TeamRanking {
        team: 0,
        rank: 0,
        ..TeamRanking::default()
    });

    let coop = mandrake_common::game_options::COOPERATIVE;
    let win = tfl_game_score_from_parts(701, 0, coop, 1, 0, 1200, 101, &stats, &players, &[0], &[]);
    assert_eq!(win.team_count, 1);
    assert_eq!(win.teams[0].place, 0);

    for end_reason in [0, 2, 3] {
        let loss = tfl_game_score_from_parts(
            701,
            0,
            coop,
            end_reason,
            0,
            1200,
            101,
            &stats,
            &players,
            &[0],
            &[],
        );
        assert_eq!(
            loss.teams[0].place, 1,
            "TFL co-op end_reason {end_reason} should place second"
        );
    }

    for end_reason in [0, 2, 3] {
        let mp = tfl_game_score_from_parts(
            702,
            0,
            0,
            end_reason,
            18_000,
            1200,
            101,
            &stats,
            &players,
            &[0],
            &[],
        );
        assert_eq!(
            mp.teams[0].place, 0,
            "TFL non-co-op end_reason {end_reason} should keep first place"
        );
    }
}

#[test]
fn discover_tfl_metaserver_config_defaults_to_bagrada_keeps_rooms_and_applies_overrides() {
    let mut lines: Vec<String> = (0..39).map(|i| format!("line-{i}")).collect();
    lines[11] = "myth.bungie.net".to_owned();
    lines.push("Madrigal".to_owned());
    lines.push("Covenant".to_owned());
    let mut raw = Vec::new();
    for line in lines {
        raw.extend_from_slice(line.as_bytes());
        raw.push(b'\r');
    }
    raw.push(0);
    let header = GorTagHeader {
        name: "inms".to_owned(),
        name_bytes: [0; 32],
        group: FourCC(*b"stli"),
        id: FourCC(*b"inms"),
        reserved: 0,
        version: 1,
        unknown_2c: 0,
        flags: 0,
        offset: 0,
        size: raw.len() as u32,
        user_data: 0,
    };
    let archive = TagArchive::from_tfl_tags("synthetic", vec![(header, raw)]);

    let base = discover_tfl_metaserver_config(&archive, MetaserverSettings::default(), None);
    assert_eq!(base.default_host, DEFAULT_METASERVER_HOST);
    assert_eq!(base.default_port, DEFAULT_LOGIN_PORT);
    assert_eq!(
        base.active_endpoint(),
        (DEFAULT_METASERVER_HOST.to_owned(), DEFAULT_LOGIN_PORT)
    );
    assert_eq!(base.room_names.get(&0), Some(&Text(b"Madrigal".to_vec())));
    assert_eq!(base.room_names.get(&1), Some(&Text(b"Covenant".to_vec())));

    let saved = MetaserverSettings {
        host_override: Some("saved.tfl.test:6325".to_owned()),
        ..MetaserverSettings::default()
    };
    let from_saved = discover_tfl_metaserver_config(&archive, saved.clone(), None);
    assert_eq!(
        from_saved.active_endpoint(),
        ("saved.tfl.test".to_owned(), 6325)
    );

    let from_cli = discover_tfl_metaserver_config(&archive, saved, Some("127.0.0.1:6400"));
    assert_eq!(from_cli.active_endpoint(), ("127.0.0.1".to_owned(), 6400));
}

fn write_component_monolith(
    path: &std::path::Path,
    name: &str,
    tags: &[([u8; 4], [u8; 4], &[u8])],
) {
    use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
    use mandrake_tag::tagset::TYPE_COMPONENT;

    let mut data_offset = (SBMonoHeader::SIZE + SBTagHeader::SIZE * tags.len()) as u32;
    let mut headers = Vec::with_capacity(tags.len());
    let mut payloads = Vec::new();
    for (idx, (group, id, payload)) in tags.iter().enumerate() {
        headers.push(SBTagHeader {
            identifier: idx as i16,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>("tag"),
            tag_type: FourCC(*group),
            tag_id: FourCC(*id),
            tag_data_offset: data_offset as i32,
            tag_data_size: payload.len() as i32,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        });
        data_offset += payload.len() as u32;
        payloads.extend_from_slice(payload);
    }
    let mono = SBMonoHeader {
        r#type: TYPE_COMPONENT,
        version: 1,
        name: encode_c_string::<32>(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: tags.len() as u16,
        checksum: [0x11, 0x22, 0x33, 0x44],
        flags: 0,
        size: data_offset,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_MTH2,
    };
    let mut bytes = Vec::with_capacity(data_offset as usize);
    mono.write(&mut bytes).unwrap();
    for h in headers {
        h.write(&mut bytes).unwrap();
    }
    bytes.extend_from_slice(&payloads);
    std::fs::write(path, bytes).unwrap();
}

fn encode_stli_lines(lines: &[&str]) -> Vec<u8> {
    let mut raw = Vec::new();
    for line in lines {
        raw.extend_from_slice(line.as_bytes());
        raw.push(b'\r');
    }
    raw.push(0);
    raw
}

#[test]
fn tfl_metaserver_plugin_discovery_room_names_and_inrg_art() {
    let dir = temp_dir("plugin_discovery");
    let plugins_dir = dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let mut archive_lines: Vec<String> = (0..39).map(|i| format!("tfl-{i}")).collect();
    archive_lines[11] = "myth.bungie.net".to_owned();
    archive_lines.push("TflArchiveRoom0".to_owned());
    let archive_line_refs: Vec<&str> = archive_lines.iter().map(String::as_str).collect();
    let archive_inms = encode_stli_lines(&archive_line_refs);
    let archive = TagArchive::from_tfl_tags(
        "synthetic-tfl",
        vec![(
            GorTagHeader {
                name: "inms".to_owned(),
                name_bytes: [0; 32],
                group: FourCC(*b"stli"),
                id: FourCC(*b"inms"),
                reserved: 0,
                version: 1,
                unknown_2c: 0,
                flags: 0,
                offset: 0,
                size: archive_inms.len() as u32,
                user_data: 0,
            },
            archive_inms,
        )],
    );

    let mut plugin_lines: Vec<String> = (0..39).map(|i| format!("plug-{i}")).collect();
    plugin_lines[11] = "meta.example.test:6329".to_owned();
    plugin_lines.push("PluginRoom0".to_owned());
    plugin_lines.push("PluginRoom1".to_owned());
    let plugin_line_refs: Vec<&str> = plugin_lines.iter().map(String::as_str).collect();
    let plugin_inms = encode_stli_lines(&plugin_line_refs);
    let plugin_inrg = b"SYNTHETIC_PLUGIN_INRG";
    let dummy_medi = b"DUMMY_M2_MEDI_SHOULD_NOT_LOAD";

    write_component_monolith(
        &plugins_dir.join("GateOfStorms"),
        "GateOfStorms",
        &[
            (*b"stli", *b"inms", &plugin_inms),
            (*b".256", *b"inrg", plugin_inrg),
            (*b"bina", *b"medi", dummy_medi),
        ],
    );

    let mut minimal_lines: Vec<String> = (0..12).map(|i| format!("min-{i}")).collect();
    minimal_lines[11] = "minimal.example.test".to_owned();
    let minimal_refs: Vec<&str> = minimal_lines.iter().map(String::as_str).collect();
    let minimal_inms = encode_stli_lines(&minimal_refs);
    write_component_monolith(
        &plugins_dir.join("MinimalMeta"),
        "MinimalMeta",
        &[(*b"stli", *b"inms", &minimal_inms)],
    );

    let installed = discover_tfl_installed_plugins(&dir);
    assert_eq!(installed.len(), 2);
    assert_eq!(installed[0].name, "GateOfStorms");
    assert_eq!(installed[0].host, "meta.example.test");
    assert_eq!(installed[0].port, 6329);
    assert_eq!(installed[1].name, "MinimalMeta");
    assert_eq!(installed[1].host, "minimal.example.test");
    assert_eq!(installed[1].port, DEFAULT_LOGIN_PORT);

    let settings = MetaserverSettings {
        plugin: "gateofstorms".to_owned(),
        ..MetaserverSettings::default()
    };
    let config = discover_tfl_metaserver_config_in_dir(&dir, &archive, settings, None, None);
    assert_eq!(config.active_plugin.as_deref(), Some("GateOfStorms"));
    assert_eq!(config.default_host, DEFAULT_METASERVER_HOST);
    assert_eq!(config.default_port, DEFAULT_LOGIN_PORT);
    assert_eq!(
        config.active_endpoint(),
        ("meta.example.test".to_owned(), 6329)
    );
    assert_eq!(
        config.room_names.get(&0),
        Some(&Text(b"PluginRoom0".to_vec()))
    );
    assert_eq!(
        config.room_names.get(&1),
        Some(&Text(b"PluginRoom1".to_vec()))
    );

    let art = read_tfl_metaserver_room_art(&dir, config.active_plugin.as_deref());
    assert_eq!(art.as_deref(), Some(&plugin_inrg[..]));
    assert_eq!(
        read_tfl_metaserver_room_art(&dir, Some("gateofstorms")).as_deref(),
        Some(&plugin_inrg[..])
    );
    assert_eq!(read_tfl_metaserver_room_art(&dir, None), None);
    assert_eq!(
        read_tfl_metaserver_room_art(&dir, Some("MinimalMeta")),
        None
    );

    let overridden = discover_tfl_metaserver_config_in_dir(
        &dir,
        &archive,
        MetaserverSettings::default(),
        Some("GateOfStorms"),
        Some("override.example.test:6401"),
    );
    assert_eq!(overridden.active_plugin.as_deref(), Some("GateOfStorms"));
    assert_eq!(
        overridden.active_endpoint(),
        ("override.example.test".to_owned(), 6401)
    );

    let fallback_rooms = discover_tfl_metaserver_config_in_dir(
        &dir,
        &archive,
        MetaserverSettings::default(),
        Some("MinimalMeta"),
        None,
    );
    assert_eq!(fallback_rooms.active_plugin.as_deref(), Some("MinimalMeta"));
    assert_eq!(
        fallback_rooms.active_endpoint(),
        ("minimal.example.test".to_owned(), DEFAULT_LOGIN_PORT)
    );
    assert_eq!(
        fallback_rooms.room_names.get(&0),
        Some(&Text(b"TflArchiveRoom0".to_vec()))
    );

    let mut dialogs = mandrake_dialogs::tfl::TflDialogs::with_shared_archive(Arc::new(archive));
    dialogs.set_metaserver_room_art(art);

    let _ = std::fs::remove_dir_all(&dir);
}
