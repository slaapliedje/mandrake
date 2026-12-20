use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, Event, HostEvent, HostMode, HostOptions, Joiner};
use mandrake_net::game_description::{
    GameDescription, GameParameters, PARAMETERS_SIZE, PluginList,
};
use mandrake_net::game_kind::GameKind;
use mandrake_net::metaserver::client::{
    ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent,
};
use mandrake_net::metaserver::crypto::AuthType;
use mandrake_net::metaserver::wire::{
    CHAT_FLAG_LOCAL_ECHO, ChatPacket, FrameSplitter, GamePlayerTeamEntry, GamePlayerTeams,
    GameScorePacket, GameScorePlayer, GameScoreTeam, LoginPacket, MetaserverGameBlob,
    MetaserverPacket, MetaserverPlayerData, message_code, player_mode,
};
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_net::transport::Connection;
use mandrake_rec::Recording;
use mandrake_rec::writer::{
    NewGameData, RECORDING_GROUP, RECORDING_VERSION, Recorder, SoloNewGame, tag_header,
};
use mandrake_server::metaserver::{
    AccountConfig, FIRST_GUEST_USER_ID, MetaserverConfig, MetaserverHandle, RoomConfig,
    sanitize_recording_filename,
};

struct TcpMetaClient {
    client: MetaserverClient,
    stream: TcpStream,
    now_ms: u64,
}

impl TcpMetaClient {
    fn connect_login(addr: SocketAddr, cfg: LoginConfig) -> Self {
        let stream = TcpStream::connect(addr).expect("connect login port");
        stream.set_nodelay(true).unwrap();
        stream.set_nonblocking(true).unwrap();
        let client = MetaserverClient::new(cfg, 0);
        let mut this = Self {
            client,
            stream,
            now_ms: 0,
        };
        this.flush_outgoing();
        this
    }

    fn flush_outgoing(&mut self) {
        let out = self.client.take_outgoing();
        if out.is_empty() {
            return;
        }
        let mut written = 0;
        let deadline = Instant::now() + Duration::from_secs(3);
        while written < out.len() {
            match self.stream.write(&out[written..]) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "timed out writing to metaserver");
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    fn step(&mut self) -> Vec<MetaserverEvent> {
        let mut buf = [0u8; 8192];
        let mut eof = false;
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => self.client.receive(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    eof = true;
                    break;
                }
            }
        }
        self.now_ms += 5;
        let mut events = self.client.poll(self.now_ms);
        self.flush_outgoing();
        if eof && self.client.phase() != ClientPhase::Disconnected {
            events.push(self.client.connection_lost());
        }
        events
    }

    fn wait_for<F>(&mut self, mut pred: F) -> Vec<MetaserverEvent>
    where
        F: FnMut(&[MetaserverEvent], &MetaserverClient) -> bool,
    {
        let mut all = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let evs = self.step();
            all.extend(evs);
            if pred(&all, &self.client) {
                return all;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for metaserver condition; phase={:?}, events={all:?}",
                self.client.phase()
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn complete_login(&mut self) -> Vec<MetaserverEvent> {
        self.wait_for(|evs, c| {
            c.phase() == ClientPhase::LoginReady
                && evs
                    .iter()
                    .any(|e| matches!(e, MetaserverEvent::RoomList(_)))
        })
    }

    fn enter_room(&mut self, room_id: i16) -> Vec<MetaserverEvent> {
        let target = self
            .client
            .connect_room(room_id, self.now_ms)
            .expect("room_id present in room list");
        let addr: SocketAddr = format!("{}:{}", target.host, target.port)
            .parse()
            .expect("valid room socket addr");
        let stream = TcpStream::connect(addr).expect("connect room port");
        stream.set_nodelay(true).unwrap();
        stream.set_nonblocking(true).unwrap();
        self.stream = stream;
        self.flush_outgoing();
        self.wait_for(|evs, c| {
            c.phase() == ClientPhase::InRoom { room_id }
                && evs
                    .iter()
                    .any(|e| matches!(e, MetaserverEvent::PlayerList(_)))
                && evs
                    .iter()
                    .any(|e| matches!(e, MetaserverEvent::BuddyList(_)))
        })
    }
}

fn player_data(name: &[u8], team: &[u8]) -> MetaserverPlayerData {
    MetaserverPlayerData {
        icon_index: 2,
        caste_index: 5,
        in_game: 0,
        colors: [100, 200, 300, 0, 400, 500, 600, 0],
        name: name.to_vec(),
        team_name: team.to_vec(),
        ..MetaserverPlayerData::default()
    }
}

fn test_config(accounts: Vec<AccountConfig>, recordings_dir: Option<PathBuf>) -> MetaserverConfig {
    MetaserverConfig {
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        login_port: 0,
        advertised_host: 0,
        allow_guests: true,
        rooms: vec![
            RoomConfig {
                room_id: 0,
                port: 0,
                room_type: 0,
                flags: 0,
                max_players: 16,
                motd: "Lobby MOTD".to_string(),
            },
            RoomConfig {
                room_id: 1,
                port: 0,
                room_type: 1,
                flags: 3,
                max_players: 16,
                motd: "Ranked Film Room MOTD".to_string(),
            },
        ],
        accounts,
        recordings_dir,
        ..MetaserverConfig::default()
    }
}

fn sample_accounts() -> Vec<AccountConfig> {
    vec![
        AccountConfig {
            username: "Alric".to_string(),
            password: "sword".to_string(),
            user_id: 101,
            order_id: 7,
            order_name: "The Nine".to_string(),
            caste: 12,
            flags: 1,
            city: "Madrigal".to_string(),
            state: "West".to_string(),
            country: "Province".to_string(),
            quote: "Hold the line.".to_string(),
        },
        AccountConfig {
            username: "Shiver".to_string(),
            password: "frost".to_string(),
            user_id: 202,
            order_id: 7,
            order_name: "The Nine".to_string(),
            caste: 8,
            flags: 0,
            city: "Covenant".to_string(),
            state: "North".to_string(),
            country: "Dark".to_string(),
            quote: "Cold steel.".to_string(),
        },
        AccountConfig {
            username: "Balor".to_string(),
            password: "crown".to_string(),
            user_id: 303,
            order_id: 9,
            order_name: "Fallen".to_string(),
            caste: 15,
            flags: 0,
            ..AccountConfig::default()
        },
    ]
}

fn login_cfg(addr: SocketAddr, user: &str, pass: &str, guest: bool) -> LoginConfig {
    LoginConfig {
        login_host: addr.ip().to_string(),
        login_port: addr.port(),
        login: user.as_bytes().to_vec(),
        password: pass.as_bytes().to_vec(),
        guest,
        update_appearance: false,
        player_data: player_data(user.as_bytes(), b"Legion"),
        language: 0,
        game_kind: mandrake_net::game_kind::GameKind::Myth2,
    }
}

fn sample_game_description(name: &[u8], map: &[u8]) -> GameDescription {
    let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
    params.mesh = *b"02wi";
    params.game_type = 0;
    params.time_limit = 18_000;
    params.max_players = 8;
    params.difficulty = 2;
    GameDescription {
        parameters: params,
        plugins: PluginList::default(),
        foundation_checksum: 0xdead_beef,
        field_230: 0,
        flags: 0,
        player_count: 1,
        game_name: name.to_vec(),
        map_name: map.to_vec(),
    }
}

fn temp_test_dir(label: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mandrake_meta_test_{label}_{}_{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn guest_login_room_chat_dot_commands_and_logout() {
    let server = MetaserverHandle::start(test_config(Vec::new(), None)).unwrap();
    let addr = server.login_addr();

    let mut guest = TcpMetaClient::connect_login(addr, login_cfg(addr, "Guest", "", true));
    let login_evs = guest.complete_login();
    let uid = guest.client.user_id().expect("guest user_id");
    assert!(uid >= FIRST_GUEST_USER_ID);
    assert_eq!(guest.client.room_token(), Some(&[0u8; 32]));
    assert!(login_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::RoomList(rooms) if rooms.len() == 2 && rooms[1].supports_recording_stream()
    )));

    let enter_evs = guest.enter_room(0);
    assert!(enter_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::Motd(m) if m == b"Lobby MOTD"
    )));
    let self_entry = guest.client.players().get(&uid).expect("self in room");
    assert_eq!(self_entry.aux.caste_icon, 0xffff);
    assert_ne!(self_entry.aux.flags & 2, 0);

    let chat = ChatPacket::new(
        [0; 4],
        0,
        999_999,
        0,
        b"Guest".to_vec(),
        b"Hello lobby!".to_vec(),
    );
    assert!(guest.client.send_room_chat(&chat, guest.now_ms));
    guest.flush_outgoing();
    let chat_evs = guest.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomChat(c) if c.message == b"Hello lobby!"))
    });
    let received_chat = chat_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::RoomChat(c) => Some(c),
            _ => None,
        })
        .unwrap();
    assert_eq!(received_chat.sender_id, uid);

    for (cmd, expected_substr) in [
        (".help", ".userid"),
        (".userid", &uid.to_string()),
        (".whereami", "Room 0"),
        (".who", "1 player(s)"),
        (".caste", "-1"),
        (".gameinfo", "No active games"),
        (".time", "UTC"),
    ] {
        let pkt = ChatPacket::new(
            [0; 4],
            0,
            uid,
            0,
            b"Guest".to_vec(),
            cmd.as_bytes().to_vec(),
        );
        guest.client.send_room_chat(&pkt, guest.now_ms);
        guest.flush_outgoing();
        let evs = guest.wait_for(|evs, _| {
            evs.iter().any(|e| match e {
                MetaserverEvent::Motd(m) => String::from_utf8_lossy(m).contains(expected_substr),
                _ => false,
            })
        });
        assert!(
            !evs.iter()
                .any(|e| matches!(e, MetaserverEvent::RoomChat(_))),
            "dot command {cmd} must not broadcast to room"
        );
    }

    assert!(guest.client.request_full_update(guest.now_ms));
    guest.flush_outgoing();
    let full_evs = guest.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomList(_)))
    });
    assert!(full_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::RoomList(rooms) if rooms[0].player_count == 1
    )));

    guest.client.logout(guest.now_ms);
    guest.flush_outgoing();
    assert_eq!(guest.client.phase(), ClientPhase::Disconnected);
    server.shutdown();
}

#[test]
fn guests_disabled_and_connection_cap_enforced() {
    let mut cfg = test_config(sample_accounts(), None);
    cfg.allow_guests = false;
    cfg.max_connections = 2;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();

    let mut guest = TcpMetaClient::connect_login(addr, login_cfg(addr, "Guest", "", true));
    let evs = guest.wait_for(|evs, _| {
        evs.iter().any(|e| {
            matches!(
                e,
                MetaserverEvent::ServerMessage {
                    code: message_code::GUEST_NOT_ALLOWED,
                    ..
                }
            )
        })
    });
    assert!(evs.iter().any(|e| {
        matches!(
            e,
            MetaserverEvent::ServerMessage {
                code: message_code::GUEST_NOT_ALLOWED,
                ..
            }
        )
    }));

    let s1 = TcpStream::connect(addr).unwrap();
    let s2 = TcpStream::connect(addr).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while server.active_connections() < 2 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }

    let mut s3 = TcpStream::connect(addr).unwrap();
    s3.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut byte = [0u8; 1];
    assert!(matches!(s3.read(&mut byte), Ok(0) | Err(_)));
    assert_eq!(server.active_connections(), 2);

    drop(s1);
    drop(s2);
    server.shutdown();
}

#[test]
fn md5_login_wrong_password_room_switch_duplicate_full_and_whisper_anti_spoof() {
    let mut cfg = test_config(sample_accounts(), None);
    cfg.rooms[1].max_players = 1;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();

    let mut bad = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "wrong", false));
    let bad_evs = bad.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 3, .. }))
    });
    assert!(
        bad_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 3, .. }))
    );

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    let alric_login_evs = alric.complete_login();
    assert_eq!(alric.client.user_id(), Some(101));
    assert_eq!(alric.client.order_id(), 7);
    assert!(
        alric_login_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::CanonicalPlayerData { .. }))
    );
    alric.enter_room(0);

    let mut alric_dup =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric_dup.complete_login();
    let dup_target = alric_dup.client.connect_room(0, 0).unwrap();
    let dup_addr: SocketAddr = format!("{}:{}", dup_target.host, dup_target.port)
        .parse()
        .unwrap();
    let dup_stream = TcpStream::connect(dup_addr).unwrap();
    dup_stream.set_nonblocking(true).unwrap();
    alric_dup.stream = dup_stream;
    alric_dup.flush_outgoing();
    let dup_evs = alric_dup.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 12, .. }))
    });
    assert!(
        dup_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 12, .. }))
    );

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver.complete_login();
    shiver.enter_room(0);
    alric.wait_for(|_, c| c.players().contains_key(&202));

    let spoofed_whisper = ChatPacket::new(
        [0; 4],
        1,
        303,
        202,
        b"Impostor".to_vec(),
        b"Secret plan".to_vec(),
    );
    assert!(
        alric
            .client
            .send_whisper(202, &spoofed_whisper, alric.now_ms)
    );
    alric.flush_outgoing();

    let shiver_evs = shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::Whisper { .. }))
    });
    let (w_sender, w_target, w_chat) = shiver_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::Whisper {
                sender_id,
                target_id,
                chat,
            } => Some((*sender_id, *target_id, chat)),
            _ => None,
        })
        .unwrap();
    assert_eq!(w_sender, 101);
    assert_eq!(w_target, 202);
    assert_eq!(w_chat.sender_id, 101);
    assert_eq!(w_chat.sender_name, b"Alric");
    assert_eq!(w_chat.message, b"Secret plan");
    assert_eq!(w_chat.flags & CHAT_FLAG_LOCAL_ECHO, 0);

    let alric_echo_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::Whisper { .. }))
    });
    let echo_chat = alric_echo_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::Whisper { chat, .. } => Some(chat),
            _ => None,
        })
        .unwrap();
    assert_eq!(echo_chat.sender_id, 101);
    assert_eq!(echo_chat.sender_name, b"Alric");
    assert_ne!(echo_chat.flags & CHAT_FLAG_LOCAL_ECHO, 0);

    alric.client.send_change_room(1, alric.now_ms);
    alric.flush_outgoing();
    shiver.wait_for(|_, c| !c.players().contains_key(&101));

    alric.enter_room(1);
    assert_eq!(alric.client.phase(), ClientPhase::InRoom { room_id: 1 });

    shiver.client.send_change_room(1, shiver.now_ms);
    shiver.flush_outgoing();
    shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomList(_)))
    });
    let full_target = shiver.client.connect_room(1, shiver.now_ms).unwrap();
    let full_addr: SocketAddr = format!("{}:{}", full_target.host, full_target.port)
        .parse()
        .unwrap();
    let full_stream = TcpStream::connect(full_addr).unwrap();
    full_stream.set_nonblocking(true).unwrap();
    shiver.stream = full_stream;
    shiver.flush_outgoing();
    let full_evs = shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 13, .. }))
    });
    assert!(
        full_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::ServerMessage { code: 13, .. }))
    );

    server.shutdown();
}

#[test]
fn legacy_unencrypted_plaintext_login_is_supported() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let mut stream = TcpStream::connect(server.login_addr()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut splitter = FrameSplitter::new();

    let mut login = LoginPacket::new(
        b"Alric",
        false,
        false,
        &player_data(b"Alric", b"T").to_bytes(),
    );
    login.max_authentication_type = 0;
    stream
        .write_all(
            &MetaserverPacket::Login(Box::new(login))
                .encode(None)
                .unwrap(),
        )
        .unwrap();

    let recv = |stream: &mut TcpStream, splitter: &mut FrameSplitter| -> MetaserverPacket {
        let mut buf = [0u8; 4096];
        loop {
            if let Some(raw) = splitter.next_frame().unwrap() {
                return MetaserverPacket::decode_raw(&raw).unwrap();
            }
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            splitter.push(&buf[..n]);
        }
    };

    match recv(&mut stream, &mut splitter) {
        MetaserverPacket::PasswordChallenge { auth_type, .. } => {
            assert_eq!(auth_type, AuthType::Plaintext as u16);
        }
        other => panic!("expected plaintext challenge, got {other:?}"),
    }

    stream
        .write_all(
            &MetaserverPacket::PasswordResponse(b"sword\0".to_vec())
                .encode(None)
                .unwrap(),
        )
        .unwrap();

    assert!(matches!(
        recv(&mut stream, &mut splitter),
        MetaserverPacket::VersionCheckRequest
    ));
    stream
        .write_all(
            &MetaserverPacket::VersionControl {
                protocol_version: 300,
                game_version: 0x0889,
                language: 0,
                build_number: 471,
            }
            .encode(None)
            .unwrap(),
        )
        .unwrap();

    match recv(&mut stream, &mut splitter) {
        MetaserverPacket::LoginSuccessful { user_id, .. } => assert_eq!(user_id, 101),
        other => panic!("expected LoginSuccessful, got {other:?}"),
    }
    server.shutdown();
}

#[test]
fn host_update_join_metaserver_game_and_reverse_connect_proxy() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let mut host_meta =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    host_meta.complete_login();
    host_meta.enter_room(0);

    let mut joiner_meta =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    joiner_meta.complete_login();
    joiner_meta.enter_room(0);

    let desc = sample_game_description(b"Willow Brawl", b"Willow Creek");
    let mut host_player = PlayerData::new(b"Alric", b"The Nine", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 101;
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        HostOptions {
            player: JoinRequest {
                name: b"Alric".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::METASERVER,
        0,
    )
    .unwrap();
    let game_port = host_ep.listen_addr().unwrap().port();
    host_ep.poll(0);

    let blob = MetaserverGameBlob::from_game_description(&desc, 0);
    assert!(
        host_meta
            .client
            .add_game(game_port, 0, &blob, host_meta.now_ms)
    );
    host_meta.flush_outgoing();

    joiner_meta.wait_for(|_, c| !c.games().is_empty());
    let (game_id, game_aux) = {
        let (&gid, entry) = joiner_meta.client.games().iter().next().unwrap();
        (gid, entry.aux)
    };
    assert!(game_id > 0);
    assert_eq!(game_aux.host_ip, u32::from(Ipv4Addr::LOCALHOST));
    assert_eq!(game_aux.port, game_port);

    let mut updated_desc = desc.clone();
    updated_desc.player_count = 2;
    let updated_blob = MetaserverGameBlob::from_game_description(&updated_desc, 0);
    assert!(
        host_meta
            .client
            .update_game(game_port, 0, &updated_blob, host_meta.now_ms)
    );
    host_meta.flush_outgoing();
    joiner_meta.wait_for(|_, c| {
        c.games()
            .get(&game_id)
            .and_then(|g| g.game_blob().ok())
            .is_some_and(|b| b.player_count == 2)
    });

    let host_ip = Ipv4Addr::from(game_aux.host_ip);
    let game_addr = SocketAddr::from((host_ip, game_aux.port));
    let mut join_player = PlayerData::new(b"Shiver", b"The Nine", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_metaserver(
        game_addr,
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        Some(desc.foundation_checksum),
        0,
    )
    .unwrap();

    let mut joined_ok = false;
    let mut host_saw_join = false;
    for step in 1..=200 {
        let now = step * 10;
        host_ep.poll(now);
        for ev in host_ep.as_host_mut().unwrap().take_events() {
            if matches!(ev, HostEvent::Joined { name, .. } if name == b"Shiver") {
                host_saw_join = true;
            }
        }
        for ev in joiner_ep.poll(now) {
            if matches!(ev, Event::Joined { .. }) {
                joined_ok = true;
            }
        }
        if joined_ok && host_saw_join {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(joined_ok, "metaserver joiner did not complete handshake");
    assert!(host_saw_join, "metaserver host did not accept joiner");

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    assert!(server.trigger_proxy_connect(game_id, "127.0.0.1", proxy_port));

    let proxy_evs = host_meta.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::HostProxyConnect(_)))
    });
    let proxy = proxy_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::HostProxyConnect(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(proxy.port, proxy_port);
    assert_eq!(proxy.host, b"127.0.0.1");

    let target_addr: SocketAddr =
        format!("{}:{}", String::from_utf8_lossy(&proxy.host), proxy.port)
            .parse()
            .unwrap();
    let outbound = Connection::connect_outbound_host_peer(target_addr, Duration::from_secs(2))
        .expect("outbound proxy connect");
    let peer_id = host_ep.accept_outbound_peer(outbound).expect("peer slot");
    let (nat_stream, _) = proxy_listener.accept().unwrap();
    let mut nat_conn = Connection::accepted_with_greeting(nat_stream, 0, false).unwrap();

    let mut nat_player = PlayerData::new(b"Balor", b"Fallen", [0; 8]);
    nat_player.metaserver = 1;
    nat_player.metaserver_id = 303;
    let mut nat_joiner = Joiner::new_with_greeting(
        GameKind::Myth2,
        JoinRequest {
            name: b"Balor".to_vec(),
            password: Vec::new(),
            player: nat_player,
        },
        0,
        0,
        false,
    );
    nat_conn.queue(&nat_joiner.take_outgoing());
    nat_conn.flush();

    let mut nat_joined = false;
    for step in 1..=200 {
        let now = 3000 + step * 10;
        host_ep.poll(now);
        let mut incoming = Vec::new();
        nat_conn.read(&mut incoming);
        if !incoming.is_empty() {
            nat_joiner.receive(&incoming);
        }
        for ev in nat_joiner.poll(now) {
            if matches!(ev, Event::Joined { id } if id == peer_id) {
                nat_joined = true;
            }
        }
        let out = nat_joiner.take_outgoing();
        if !out.is_empty() {
            nat_conn.queue(&out);
            nat_conn.flush();
        }
        if nat_joined {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(nat_joined, "reverse-connected NAT peer did not join");

    drop(host_meta);
    joiner_meta.wait_for(|_, c| c.games().is_empty() && !c.players().contains_key(&101));

    joiner_ep.leave();
    host_ep.leave();
    server.shutdown();
}

#[test]
fn buddies_order_search_player_info_and_profile_edit() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    let alric_enter = alric.enter_room(0);
    assert!(alric_enter.iter().any(|e| matches!(
        e,
        MetaserverEvent::OrderMemberList(members)
            if members.iter().any(|m| m.player_id == 101)
                && members.iter().any(|m| m.player_id == 202)
    )));

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver.complete_login();
    shiver.enter_room(1);

    alric.client.search_players(b"shiv", alric.now_ms);
    alric.flush_outgoing();
    let search_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerSearchReply(_)))
    });
    assert!(search_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::PlayerSearchReply(entries)
            if entries.len() == 1 && entries[0].room_id == 1 && entries[0].aux.player_id == 202
    )));

    alric.client.query_order(alric.now_ms);
    alric.flush_outgoing();
    let order_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::OrderQueryReply(_)))
    });
    assert!(order_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::OrderQueryReply(entries)
            if entries.len() == 2
                && entries.iter().any(|p| p.aux.player_id == 101 && p.room_id == 0)
                && entries.iter().any(|p| p.aux.player_id == 202 && p.room_id == 1)
    )));

    alric.client.update_buddy(202, true, alric.now_ms);
    alric.flush_outgoing();
    alric.wait_for(|_, c| c.buddies().iter().any(|b| b.player_id == 202));

    shiver.client.query_player_info(202, shiver.now_ms);
    shiver.flush_outgoing();
    shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == 202))
    });
    assert!(
        !shiver.client.buddies().iter().any(|b| b.player_id == 101),
        "adding a buddy must not mutate the target user's buddy list"
    );

    alric.client.update_buddy(999_999, true, alric.now_ms);
    alric.client.query_buddies(alric.now_ms);
    alric.flush_outgoing();
    let buddy_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::BuddyQueryReply(_)))
    });
    assert!(
        !alric
            .client
            .buddies()
            .iter()
            .any(|b| b.player_id == 999_999)
    );
    assert!(buddy_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::BuddyQueryReply(entries)
            if entries.len() == 1 && entries[0].aux.player_id == 202 && entries[0].room_id == 1
    )));

    alric.client.update_buddy(202, false, alric.now_ms);
    alric.flush_outgoing();
    alric.wait_for(|_, c| !c.buddies().iter().any(|b| b.player_id == 202));

    alric.client.update_player_info(
        b"Scale",
        b"East",
        b"Free Cities",
        b"For the Light!",
        alric.now_ms,
    );
    alric.client.query_player_info(101, alric.now_ms);
    alric.flush_outgoing();
    alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.strings[3] == b"Scale"))
    });

    shiver.client.query_player_info(101, shiver.now_ms);
    shiver.flush_outgoing();
    let info_evs = shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(_)))
    });
    let info = info_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::PlayerInfoReply(i) => Some(i),
            _ => None,
        })
        .unwrap();
    assert_eq!(info.user_id, 101);
    assert_eq!(info.order_id, 7);
    assert_eq!(info.caste_icon, 12);
    assert_eq!(info.strings[2], b"The Nine");
    assert_eq!(info.strings[3], b"Scale");
    assert_eq!(info.strings[4], b"East");
    assert_eq!(info.strings[5], b"Free Cities");
    assert_eq!(info.strings[6], b"For the Light!");

    server.shutdown();
}

#[test]
fn full_scoring_lifecycle_updates_player_and_order_stats() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    alric.enter_room(1);

    let desc = sample_game_description(b"Ranked Clash", b"Gimbl");
    let blob = MetaserverGameBlob::from_game_description(&desc, 1);
    alric.client.add_game(3453, 0, &blob, alric.now_ms);
    alric.flush_outgoing();
    alric.wait_for(|_, c| !c.games().is_empty());
    let game_id = *alric.client.games().keys().next().unwrap();

    assert!(alric.client.reset_game_scoring(alric.now_ms));
    assert!(
        alric
            .client
            .send_game_player_list(game_id, &[101, 303], alric.now_ms)
    );
    assert!(alric.client.send_game_player_teams(
        GamePlayerTeams {
            game_id,
            flags: 0,
            teams: vec![
                GamePlayerTeamEntry {
                    player_id: 101,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 303,
                    team_index: 1,
                    unused: 0,
                },
            ],
        },
        alric.now_ms,
    ));
    assert!(alric.client.send_start_game(600, alric.now_ms));
    alric.flush_outgoing();

    alric.wait_for(|_, c| {
        c.games()
            .get(&game_id)
            .is_some_and(|g| g.aux.seconds_remaining > 0)
    });

    let mut score = GameScorePacket {
        game_id,
        game_type: 2,
        time_limit: 18_000,
        elapsed_time: 6_000,
        host_player_id: 101,
        player_count: 2,
        team_count: 2,
        ..GameScorePacket::default()
    };
    score.teams[0] = GameScoreTeam {
        place: 0,
        captain_index: 0,
        valid: 1,
        eliminated: 0,
        time_of_elimination: 0,
    };
    score.teams[1] = GameScoreTeam {
        place: 1,
        captain_index: 1,
        valid: 1,
        eliminated: 1,
        time_of_elimination: 0,
    };
    score.players = vec![
        GameScorePlayer {
            team_index: 0,
            finished: 1,
            time_played: 6_000,
            units_killed: 15,
            units_lost: 4,
            damage_given: 640,
            damage_taken: 180,
            metaserver_id: 101,
        },
        GameScorePlayer {
            team_index: 1,
            finished: 1,
            time_played: 6_000,
            units_killed: 4,
            units_lost: 15,
            damage_given: 180,
            damage_taken: 640,
            metaserver_id: 303,
        },
    ];
    assert!(alric.client.send_game_score(score, alric.now_ms));
    alric.flush_outgoing();

    alric.client.query_player_info(101, alric.now_ms);
    alric.flush_outgoing();
    let winner_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == 101))
    });
    let winner = winner_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::PlayerInfoReply(i) if i.user_id == 101 => Some(i),
            _ => None,
        })
        .unwrap();
    assert_eq!(winner.scores[0].games_played, 1);
    assert_eq!(winner.scores[0].wins, 1);
    assert_eq!(winner.scores[0].losses, 0);
    assert_eq!(winner.scores[0].damage_inflicted, 640);
    assert_eq!(winner.scores[0].damage_received, 180);
    assert_eq!(winner.scores[1].wins, 1);
    assert_eq!(winner.scores[4].wins, 1);
    assert_eq!(winner.scores[18].games_played, 1);
    assert_eq!(winner.scores[18].wins, 1);
    assert_eq!(winner.scores[19].wins, 1);

    alric.client.query_player_info(303, alric.now_ms);
    alric.flush_outgoing();
    let loser_evs = alric.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == 303))
    });
    let loser = loser_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::PlayerInfoReply(i) if i.user_id == 303 => Some(i),
            _ => None,
        })
        .unwrap();
    assert_eq!(loser.scores[0].games_played, 1);
    assert_eq!(loser.scores[0].wins, 0);
    assert_eq!(loser.scores[0].losses, 1);
    assert_eq!(loser.scores[0].damage_inflicted, 180);
    assert_eq!(loser.scores[0].damage_received, 640);
    assert_eq!(loser.scores[1].losses, 1);

    server.shutdown();
}

#[test]
fn live_recording_stream_writes_valid_m2rec_to_disk() {
    let rec_dir = temp_test_dir("recordings");
    let server =
        MetaserverHandle::start(test_config(sample_accounts(), Some(rec_dir.clone()))).unwrap();
    let addr = server.login_addr();

    let mut host = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    host.complete_login();
    host.enter_room(1);

    let desc = sample_game_description(b"Film Test", b"Willow Creek");
    let blob = MetaserverGameBlob::from_game_description(&desc, 1);
    host.client.add_game(3453, 0, &blob, host.now_ms);
    host.flush_outgoing();
    host.wait_for(|_, c| !c.games().is_empty());
    let game_id = *host.client.games().keys().next().unwrap();

    let mut non_host = TcpMetaClient::connect_login(addr, login_cfg(addr, "Balor", "crown", false));
    non_host.complete_login();
    non_host.enter_room(1);
    non_host.client.set_recording_stream_enabled(true);
    non_host
        .client
        .send_recording_header(b"spoofed recording header", non_host.now_ms);
    non_host.client.send_recording_end(777, non_host.now_ms);
    non_host.client.query_player_info(303, non_host.now_ms);
    non_host.flush_outgoing();
    non_host.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(_)))
    });
    assert!(!rec_dir.join(sanitize_recording_filename(0, 777)).exists());
    assert!(
        !rec_dir
            .join(sanitize_recording_filename(game_id, 777))
            .exists()
    );

    assert!(host.client.send_start_game(600, host.now_ms));
    host.flush_outgoing();
    host.wait_for(|_, c| {
        c.games()
            .get(&game_id)
            .is_some_and(|g| g.aux.seconds_remaining > 0)
    });

    let final_tick = 1234u32;
    let game_data = NewGameData::solo(&SoloNewGame {
        mesh: FourCC(*b"02wi"),
        difficulty: 2,
        seed: 0x1234_5678,
        options: 0,
        plugins: Vec::new(),
    });
    let mut recorder = Recorder::new(game_data, &[]);
    let mut cmd_bytes = [0u8; 20];
    cmd_bytes[0..2].copy_from_slice(&20i16.to_be_bytes());
    cmd_bytes[2] = 1;
    cmd_bytes[4..8].copy_from_slice(&100u32.to_be_bytes());
    recorder.record(&cmd_bytes);
    let rec_body = recorder.finish(0);
    let mut full_film = tag_header(
        b"Streamed Film",
        RECORDING_GROUP,
        FourCC(*b"film"),
        RECORDING_VERSION,
    )
    .to_vec();
    full_film.extend_from_slice(&rec_body);

    let header_end = mandrake_rec::writer::TAG_HEADER_SIZE + mandrake_rec::writer::HEADER_SIZE;
    let header_bytes = &full_film[..header_end];
    let command_bytes = &full_film[header_end..];

    host.client.set_recording_stream_enabled(true);
    let mid = header_bytes.len() / 2;
    assert!(
        host.client
            .send_recording_header(&header_bytes[..mid], host.now_ms)
    );
    assert!(
        host.client
            .send_recording_header(&header_bytes[mid..], host.now_ms)
    );
    let cmd_mid = command_bytes.len() / 2;
    assert!(
        host.client
            .send_recording_command(&command_bytes[..cmd_mid], host.now_ms)
    );
    assert!(
        host.client
            .send_recording_command(&command_bytes[cmd_mid..], host.now_ms)
    );
    assert!(host.client.send_recording_end(final_tick, host.now_ms));
    host.flush_outgoing();

    let expected_path = rec_dir.join(sanitize_recording_filename(game_id, final_tick));
    let deadline = Instant::now() + Duration::from_secs(3);
    while !expected_path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for streamed recording at {}",
            expected_path.display()
        );
        thread::sleep(Duration::from_millis(5));
    }

    let saved = std::fs::read(&expected_path).unwrap();
    let mut expected_film = full_film.clone();
    expected_film
        [mandrake_rec::writer::TAG_HEADER_SIZE + 8..mandrake_rec::writer::TAG_HEADER_SIZE + 12]
        .copy_from_slice(&final_tick.to_be_bytes());
    assert_eq!(saved, expected_film);

    let parsed = Recording::from_bytes(&saved).expect("saved .m2rec parses cleanly");
    assert_eq!(parsed.header.end_tick, final_tick);
    assert_eq!(parsed.header.mesh_tag_id, FourCC(*b"02wi"));
    assert_eq!(parsed.total_command_count(), 1);

    let mut non_film_host =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    non_film_host.complete_login();
    non_film_host.enter_room(0);
    let blob0 = MetaserverGameBlob::from_game_description(&desc, 0);
    non_film_host
        .client
        .add_game(3454, 0, &blob0, non_film_host.now_ms);
    non_film_host.flush_outgoing();
    non_film_host.wait_for(|_, c| !c.games().is_empty());
    let game_id_0 = *non_film_host.client.games().keys().next().unwrap();
    non_film_host.client.set_recording_stream_enabled(true);
    non_film_host
        .client
        .send_recording_header(header_bytes, non_film_host.now_ms);
    non_film_host
        .client
        .send_recording_end(555, non_film_host.now_ms);
    non_film_host
        .client
        .query_player_info(202, non_film_host.now_ms);
    non_film_host.flush_outgoing();
    non_film_host.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(_)))
    });
    assert!(
        !rec_dir
            .join(sanitize_recording_filename(game_id_0, 555))
            .exists()
    );

    server.shutdown();
    let _ = std::fs::remove_dir_all(&rec_dir);
}

#[test]
fn keepalive_pings_active_client_and_respects_deaf_mode() {
    let mut cfg = test_config(sample_accounts(), None);
    cfg.keepalive_idle_secs = 1;
    cfg.keepalive_missed_limit = 2;
    cfg.deaf_timeout_secs = 30;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();

    let mut active = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    active.complete_login();
    active.enter_room(0);

    let mut deaf = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    deaf.complete_login();
    deaf.enter_room(0);
    assert!(deaf.client.set_player_mode(player_mode::DEAF, deaf.now_ms));
    deaf.flush_outgoing();

    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(2400) {
        active.step();
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(active.client.phase(), ClientPhase::InRoom { room_id: 0 });

    assert!(
        deaf.client
            .set_player_mode(player_mode::NORMAL, deaf.now_ms)
    );
    deaf.client.query_player_info(101, deaf.now_ms);
    deaf.flush_outgoing();
    let evs = deaf.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == 101))
    });
    assert!(
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == 101))
    );

    server.shutdown();
}

fn make_two_player_score(game_id: u32, host_id: u32, player_ids: &[u32]) -> GameScorePacket {
    let mut score = GameScorePacket {
        game_id,
        game_type: 2,
        time_limit: 18_000,
        elapsed_time: 6_000,
        host_player_id: host_id as i32,
        player_count: player_ids.len() as u16,
        team_count: 2,
        ..GameScorePacket::default()
    };
    score.teams[0] = GameScoreTeam {
        place: 0,
        captain_index: 0,
        valid: 1,
        eliminated: 0,
        time_of_elimination: 0,
    };
    score.teams[1] = GameScoreTeam {
        place: 1,
        captain_index: 1,
        valid: 1,
        eliminated: 1,
        time_of_elimination: 0,
    };
    score.players = player_ids
        .iter()
        .enumerate()
        .map(|(i, &uid)| GameScorePlayer {
            team_index: if i == 0 { 0 } else { 1 },
            finished: 1,
            time_played: 6_000,
            units_killed: 10,
            units_lost: 2,
            damage_given: 300,
            damage_taken: 100,
            metaserver_id: uid as i32,
        })
        .collect();
    score
}

fn query_games_played(client: &mut TcpMetaClient, target_id: u32) -> u16 {
    client.client.query_player_info(target_id, client.now_ms);
    client.flush_outgoing();
    let evs = client.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(i) if i.user_id == target_id))
    });
    evs.iter()
        .find_map(|e| match e {
            MetaserverEvent::PlayerInfoReply(i) if i.user_id == target_id => {
                Some(i.scores[0].games_played)
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn game_score_rejects_guests_non_hosts_unstarted_out_of_roster_and_replays() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    alric.enter_room(1);

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver.complete_login();
    shiver.enter_room(1);

    let mut guest = TcpMetaClient::connect_login(addr, login_cfg(addr, "Guest", "", true));
    guest.complete_login();
    guest.enter_room(1);

    let desc = sample_game_description(b"Auth Score Match", b"Gimbl");
    let blob = MetaserverGameBlob::from_game_description(&desc, 1);
    alric.client.add_game(3453, 0, &blob, alric.now_ms);
    alric.flush_outgoing();
    alric.wait_for(|_, c| !c.games().is_empty());
    let game_id = *alric.client.games().keys().next().unwrap();

    let pre_start = make_two_player_score(game_id, 101, &[101, 303]);
    assert!(
        alric
            .client
            .send_game_score(pre_start.clone(), alric.now_ms)
    );
    alric.flush_outgoing();
    assert_eq!(query_games_played(&mut alric, 101), 0);

    assert!(
        alric
            .client
            .send_game_player_list(game_id, &[101, 303], alric.now_ms)
    );
    assert!(alric.client.send_start_game(600, alric.now_ms));
    alric.flush_outgoing();
    alric.wait_for(|_, c| {
        c.games()
            .get(&game_id)
            .is_some_and(|g| g.aux.seconds_remaining > 0)
    });

    assert!(
        guest
            .client
            .send_game_score(pre_start.clone(), guest.now_ms)
    );
    guest.flush_outgoing();
    assert_eq!(query_games_played(&mut guest, 101), 0);

    assert!(
        shiver
            .client
            .send_game_score(pre_start.clone(), shiver.now_ms)
    );
    shiver.flush_outgoing();
    assert_eq!(query_games_played(&mut shiver, 101), 0);

    let with_outsider =
        make_two_player_score(game_id, 101, &[101, 303, 202, FIRST_GUEST_USER_ID + 1]);
    assert!(
        alric
            .client
            .send_game_score(with_outsider.clone(), alric.now_ms)
    );
    alric.flush_outgoing();
    assert_eq!(query_games_played(&mut alric, 101), 1);
    assert_eq!(query_games_played(&mut alric, 303), 1);
    assert_eq!(query_games_played(&mut alric, 202), 0);

    assert!(alric.client.send_game_score(with_outsider, alric.now_ms));
    alric.flush_outgoing();
    assert_eq!(query_games_played(&mut alric, 101), 1);
    assert_eq!(query_games_played(&mut alric, 303), 1);

    server.shutdown();
}

#[test]
fn room_login_reserves_seat_atomically_before_set_player_data() {
    let mut cfg = test_config(sample_accounts(), None);
    cfg.rooms[1].max_players = 1;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    let alric_token = *alric.client.room_token().unwrap();

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver.complete_login();

    let room1_addr = server.room_addr(1).unwrap();
    let mut raw_alric = TcpStream::connect(room1_addr).unwrap();
    raw_alric
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut splitter = FrameSplitter::new();
    raw_alric
        .write_all(
            &MetaserverPacket::RoomLogin {
                token: alric_token,
                login: b"Alric".to_vec(),
            }
            .encode(None)
            .unwrap(),
        )
        .unwrap();

    let mut buf = [0u8; 4096];
    let mut got_ok = false;
    while !got_ok {
        while let Some(raw) = splitter.next_frame().unwrap() {
            if let MetaserverPacket::Message {
                code: message_code::ROOM_LOGIN_OK,
                ..
            } = MetaserverPacket::decode_raw(&raw).unwrap()
            {
                got_ok = true;
            }
        }
        if !got_ok {
            let n = raw_alric.read(&mut buf).unwrap();
            assert!(n > 0);
            splitter.push(&buf[..n]);
        }
    }

    let mut dup_alric =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    dup_alric.complete_login();
    let dup_target = dup_alric.client.connect_room(1, 0).unwrap();
    let dup_stream =
        TcpStream::connect(format!("{}:{}", dup_target.host, dup_target.port)).unwrap();
    dup_stream.set_nonblocking(true).unwrap();
    dup_alric.stream = dup_stream;
    dup_alric.flush_outgoing();
    let dup_evs = dup_alric.wait_for(|evs, _| {
        evs.iter().any(|e| {
            matches!(
                e,
                MetaserverEvent::ServerMessage {
                    code: message_code::ALREADY_LOGGED_IN,
                    ..
                }
            )
        })
    });
    assert!(dup_evs.iter().any(|e| {
        matches!(
            e,
            MetaserverEvent::ServerMessage {
                code: message_code::ALREADY_LOGGED_IN,
                ..
            }
        )
    }));

    let full_target = shiver.client.connect_room(1, 0).unwrap();
    let full_stream =
        TcpStream::connect(format!("{}:{}", full_target.host, full_target.port)).unwrap();
    full_stream.set_nonblocking(true).unwrap();
    shiver.stream = full_stream;
    shiver.flush_outgoing();
    let full_evs = shiver.wait_for(|evs, _| {
        evs.iter().any(|e| {
            matches!(
                e,
                MetaserverEvent::ServerMessage {
                    code: message_code::ROOM_FULL,
                    ..
                }
            )
        })
    });
    assert!(full_evs.iter().any(|e| {
        matches!(
            e,
            MetaserverEvent::ServerMessage {
                code: message_code::ROOM_FULL,
                ..
            }
        )
    }));

    drop(raw_alric);
    let mut shiver2 = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver2.complete_login();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if server.active_connections() <= 2 {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    shiver2.enter_room(1);
    assert_eq!(shiver2.client.phase(), ClientPhase::InRoom { room_id: 1 });

    server.shutdown();
}

#[test]
fn pre_login_room_idle_timeout_and_broadcast_sanitization() {
    let mut cfg = test_config(sample_accounts(), None);
    cfg.login_idle_timeout_secs = 1;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();
    let room0_addr = server.room_addr(0).unwrap();

    let mut idle_sock = TcpStream::connect(room0_addr).unwrap();
    idle_sock
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut byte = [0u8; 1];
    assert_eq!(
        idle_sock.read(&mut byte).unwrap(),
        0,
        "pre-login idle room connection must be closed after timeout"
    );
    drop(idle_sock);

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    alric.enter_room(0);

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    shiver.complete_login();
    shiver.enter_room(0);
    alric.wait_for(|_, c| c.players().contains_key(&202));

    let spoofed_chat = ChatPacket::new(
        [0; 4],
        0,
        202,
        0,
        b"FakeAdmin".to_vec(),
        b"Hello everyone".to_vec(),
    );
    assert!(alric.client.send_room_chat(&spoofed_chat, alric.now_ms));
    alric.flush_outgoing();
    let evs = shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomChat(c) if c.message == b"Hello everyone"))
    });
    let received = evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::RoomChat(c) if c.message == b"Hello everyone" => Some(c),
            _ => None,
        })
        .unwrap();
    assert_eq!(received.sender_id, 101);
    assert_eq!(received.sender_name, b"Alric");

    let mut raw_room = TcpStream::connect(room0_addr).unwrap();
    raw_room
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut balor = TcpMetaClient::connect_login(addr, login_cfg(addr, "Balor", "crown", false));
    balor.complete_login();
    let balor_token = *balor.client.room_token().unwrap();
    raw_room
        .write_all(
            &MetaserverPacket::RoomLogin {
                token: balor_token,
                login: b"Balor".to_vec(),
            }
            .encode(None)
            .unwrap(),
        )
        .unwrap();
    raw_room
        .write_all(
            &MetaserverPacket::SetPlayerData(player_data(b"Balor", b"Fallen").to_bytes())
                .encode(None)
                .unwrap(),
        )
        .unwrap();
    shiver.wait_for(|_, c| c.players().contains_key(&303));
    raw_room
        .write_all(
            &MetaserverPacket::RoomBroadcast(vec![0xff, 0xfe, 0xfd])
                .encode(None)
                .unwrap(),
        )
        .unwrap();
    let follow_up = ChatPacket::new(
        [0; 4],
        0,
        303,
        0,
        b"Spoofed".to_vec(),
        b"AfterMalformed".to_vec(),
    );
    raw_room
        .write_all(
            &MetaserverPacket::RoomBroadcast(follow_up.to_bytes())
                .encode(None)
                .unwrap(),
        )
        .unwrap();
    let after_evs = shiver.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomChat(c) if c.message == b"AfterMalformed"))
    });
    assert!(
        !after_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::RoomBroadcastRaw(_))),
        "unparseable RoomBroadcast must be dropped by server"
    );

    server.shutdown();
}

#[test]
fn full_room_server_message_keeps_session_in_current_room() {
    use mandrake_session::metaserver::{
        ErrorReturn, MetaserverConfig as SessionMetaConfig, MetaserverScreen,
    };
    use mandrake_session::{Action, MetaserverAction, Progress, Session, Text};

    let mut cfg = test_config(sample_accounts(), None);
    cfg.rooms[1].max_players = 1;
    let server = MetaserverHandle::start(cfg).unwrap();
    let addr = server.login_addr();

    let mut alric = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    alric.complete_login();
    alric.enter_room(1);

    let mut shiver = TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    let login_evs = shiver.complete_login();
    let enter_evs = shiver.enter_room(0);

    let mut session = Session::new(mandrake_session::Catalog::default(), Progress::default());
    session.set_metaserver_config(SessionMetaConfig {
        default_host: addr.ip().to_string(),
        default_port: addr.port(),
        ..SessionMetaConfig::default()
    });
    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Shiver".to_vec()),
        password: Text(b"frost".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    let _ = session.drain_metaserver_requests();
    for ev in login_evs.into_iter().chain(enter_evs) {
        session.metaserver_wire_event(ev);
    }
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(0)
    ));

    let full_target = shiver.client.connect_room(1, shiver.now_ms).unwrap();
    let full_stream =
        TcpStream::connect(format!("{}:{}", full_target.host, full_target.port)).unwrap();
    full_stream.set_nonblocking(true).unwrap();
    shiver.stream = full_stream;
    shiver.flush_outgoing();
    let full_evs = shiver.wait_for(|evs, _| {
        evs.iter().any(|e| {
            matches!(
                e,
                MetaserverEvent::ServerMessage {
                    code: message_code::ROOM_FULL,
                    ..
                }
            )
        })
    });
    for ev in full_evs {
        if matches!(ev, MetaserverEvent::ServerMessage { .. }) {
            session.metaserver_wire_event(ev);
        }
    }
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.code == Some(message_code::ROOM_FULL) && e.return_to == ErrorReturn::Room
    ));

    server.shutdown();
}

#[test]
fn tfl_metaserver_login_room_game_list_no_greeting_join_and_reverse_connect() {
    use mandrake_net::game_kind::TFL_GAMEPLAY_VERSION;
    use mandrake_net::player_data::{APPEARANCE_SIZE, Appearance, TFL_PLAYER_VERSION};
    use mandrake_net::tfl::{NO_PLUGIN, TflWireMode};

    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let tfl_login_cfg = |user: &str, pass: &str| {
        let mut appearance = Appearance::read(&[0u8; APPEARANCE_SIZE]);
        appearance.name[..user.len()].copy_from_slice(user.as_bytes());
        appearance.team_name[..6].copy_from_slice(b"Legion");
        LoginConfig {
            login_host: addr.ip().to_string(),
            login_port: addr.port(),
            login: user.as_bytes().to_vec(),
            password: pass.as_bytes().to_vec(),
            guest: false,
            update_appearance: true,
            player_data: MetaserverPlayerData::from_appearance_for_kind(
                &appearance,
                false,
                GameKind::Tfl,
            ),
            language: 0,
            game_kind: GameKind::Tfl,
        }
    };

    let mut host_meta = TcpMetaClient::connect_login(addr, tfl_login_cfg("Alric", "sword"));
    host_meta.complete_login();
    assert_eq!(host_meta.client.user_id(), Some(101));
    host_meta.enter_room(0);

    let mut joiner_meta = TcpMetaClient::connect_login(addr, tfl_login_cfg("Shiver", "frost"));
    joiner_meta.complete_login();
    assert_eq!(joiner_meta.client.user_id(), Some(202));
    joiner_meta.enter_room(0);

    host_meta.wait_for(|_, c| c.players().contains_key(&202));
    joiner_meta.wait_for(|_, c| c.players().contains_key(&101));
    let seen_host = joiner_meta.client.players().get(&101).unwrap();
    let seen_host_pd = seen_host.player_data().unwrap();
    assert_eq!(seen_host_pd.version, TFL_PLAYER_VERSION);
    assert_eq!(seen_host_pd.build, 0);

    let checksums = [0x1234_5678, NO_PLUGIN];
    let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
    params.mesh = *b"01br";
    params.game_type = 0;
    params.time_limit = 18_000;
    params.max_players = 8;
    params.difficulty = 2;

    let stock_desc = mandrake_net::tfl::description_with_mode(
        &params,
        checksums,
        b"TFL Stock15",
        b"Crow's Bridge",
        false,
        TflWireMode::Stock15,
    );
    assert_eq!(stock_desc.parameters.version, 0);
    let stock_blob =
        MetaserverGameBlob::from_game_description_for_kind(&stock_desc, 0, GameKind::Tfl);
    assert_eq!(stock_blob.parameters.version, u32::from(TFL_PLAYER_VERSION));

    let desc =
        mandrake_net::tfl::description(&params, checksums, b"TFL Brawl", b"Crow's Bridge", false);
    let mut host_player = PlayerData::new(b"Alric", b"The Nine", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 101;
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        HostOptions {
            player: JoinRequest {
                name: b"Alric".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::tfl_metaserver(TflWireMode::Mandrake),
        0,
    )
    .unwrap();
    let game_port = host_ep.listen_addr().unwrap().port();
    host_ep.poll(0);

    let blob = MetaserverGameBlob::from_game_description(&desc, 0);
    assert!(
        host_meta
            .client
            .add_game(game_port, 0, &blob, host_meta.now_ms)
    );
    host_meta.flush_outgoing();

    joiner_meta.wait_for(|_, c| !c.games().is_empty());
    let (game_id, game_aux, listed_blob) = {
        let (&gid, entry) = joiner_meta.client.games().iter().next().unwrap();
        (gid, entry.aux, entry.game_blob().unwrap())
    };
    assert!(game_id > 0);
    assert_eq!(game_aux.host_ip, u32::from(Ipv4Addr::LOCALHOST));
    assert_eq!(game_aux.port, game_port);
    assert_eq!(listed_blob.foundation_checksum, !checksums[0]);
    assert_eq!(listed_blob.private_checksum, NO_PLUGIN);
    assert_eq!(listed_blob.parameters.version, TFL_GAMEPLAY_VERSION);

    let game_addr = SocketAddr::from((Ipv4Addr::from(game_aux.host_ip), game_aux.port));
    let mut join_player = PlayerData::new(b"Shiver", b"The Nine", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_as_with_greeting(
        GameKind::Tfl,
        game_addr,
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        false,
    )
    .unwrap();

    let mut joined_ok = false;
    let mut host_saw_join = false;
    for step in 1..=200 {
        let now = step * 10;
        host_ep.poll(now);
        for ev in host_ep.as_host_mut().unwrap().take_events() {
            if matches!(ev, HostEvent::Joined { name, .. } if name == b"Shiver") {
                host_saw_join = true;
            }
        }
        for ev in joiner_ep.poll(now) {
            if matches!(ev, Event::Joined { .. }) {
                joined_ok = true;
            }
        }
        if joined_ok && host_saw_join {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        joined_ok,
        "TFL metaserver joiner did not complete handshake"
    );
    assert!(host_saw_join, "TFL metaserver host did not accept joiner");

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    assert!(server.trigger_proxy_connect(game_id, "127.0.0.1", proxy_port));

    let proxy_evs = host_meta.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::HostProxyConnect(_)))
    });
    let proxy = proxy_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::HostProxyConnect(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(proxy.port, proxy_port);

    let target_addr: SocketAddr =
        format!("{}:{}", String::from_utf8_lossy(&proxy.host), proxy.port)
            .parse()
            .unwrap();
    let outbound = Connection::connect_outbound_host_peer(target_addr, Duration::from_secs(2))
        .expect("TFL outbound proxy connect");
    let peer_id = host_ep.accept_outbound_peer(outbound).expect("peer slot");
    let (nat_stream, _) = proxy_listener.accept().unwrap();
    let mut nat_conn = Connection::accepted_with_greeting(nat_stream, 0, false).unwrap();

    let mut nat_player = PlayerData::new(b"Balor", b"Fallen", [0; 8]);
    nat_player.metaserver = 1;
    nat_player.metaserver_id = 303;
    let mut nat_joiner = Joiner::new_with_greeting(
        GameKind::Tfl,
        JoinRequest {
            name: b"Balor".to_vec(),
            password: Vec::new(),
            player: nat_player,
        },
        0,
        0,
        false,
    );
    nat_conn.queue(&nat_joiner.take_outgoing());
    nat_conn.flush();

    let mut nat_joined = false;
    let mut host_saw_nat = false;
    for step in 1..=200 {
        let now = 2500 + step * 10;
        host_ep.poll(now);
        for ev in host_ep.as_host_mut().unwrap().take_events() {
            if matches!(ev, HostEvent::Joined { id, name } if id == peer_id && name == b"Balor") {
                host_saw_nat = true;
            }
        }
        let mut incoming = Vec::new();
        nat_conn.read(&mut incoming);
        if !incoming.is_empty() {
            nat_joiner.receive(&incoming);
        }
        for ev in nat_joiner.poll(now) {
            if matches!(ev, Event::Joined { id } if id == peer_id) {
                nat_joined = true;
            }
        }
        let out = nat_joiner.take_outgoing();
        if !out.is_empty() {
            nat_conn.queue(&out);
            nat_conn.flush();
        }
        if nat_joined && host_saw_nat {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(nat_joined, "TFL reverse-connect joiner did not join");
    assert!(
        host_saw_nat,
        "TFL metaserver host did not accept reverse-connect peer"
    );

    assert!(host_meta.client.remove_game(host_meta.now_ms));
    host_meta.flush_outgoing();
    joiner_meta.wait_for(|_, c| c.games().is_empty());

    server.shutdown();
}

#[test]
fn myth3_metaserver_login_chat_gameinfo_join_reverse_connect_scoring_and_isolation() {
    use mandrake_net::game_kind::{M3_GAMEPLAY_VERSION, TFL_GAMEPLAY_VERSION};
    use mandrake_net::player_data::{
        APPEARANCE_SIZE, Appearance, M3_BUILD_NUMBER, M3_PLAYER_VERSION,
    };
    use mandrake_net::tfl::NO_PLUGIN;
    use mandrake_session::metaserver::{GameIncompatibility, check_game_compatibility};

    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let m3_login_cfg = |user: &str, pass: &str| {
        let mut appearance = Appearance::read(&[0u8; APPEARANCE_SIZE]);
        appearance.name[..user.len()].copy_from_slice(user.as_bytes());
        appearance.team_name[..4].copy_from_slice(b"Wolf");
        LoginConfig {
            login_host: addr.ip().to_string(),
            login_port: addr.port(),
            login: user.as_bytes().to_vec(),
            password: pass.as_bytes().to_vec(),
            guest: false,
            update_appearance: true,
            player_data: MetaserverPlayerData::from_appearance_for_kind(
                &appearance,
                false,
                GameKind::Myth3,
            ),
            language: 0,
            ..LoginConfig::default()
        }
        .with_game_kind(GameKind::Myth3)
    };

    let mut host_meta = TcpMetaClient::connect_login(addr, m3_login_cfg("Alric", "sword"));
    host_meta.complete_login();
    assert_eq!(host_meta.client.user_id(), Some(101));
    host_meta.enter_room(1);

    let mut joiner_meta = TcpMetaClient::connect_login(addr, m3_login_cfg("Shiver", "frost"));
    joiner_meta.complete_login();
    assert_eq!(joiner_meta.client.user_id(), Some(202));
    joiner_meta.enter_room(1);

    host_meta.wait_for(|_, c| c.players().contains_key(&202));
    joiner_meta.wait_for(|_, c| c.players().contains_key(&101));
    let seen_host = joiner_meta.client.players().get(&101).unwrap();
    let seen_host_pd = seen_host.player_data().unwrap();
    assert_eq!(seen_host_pd.version, M3_PLAYER_VERSION);
    assert_eq!(seen_host_pd.build, M3_BUILD_NUMBER);

    let chat = ChatPacket::new(
        [0; 4],
        0,
        101,
        0,
        b"Alric".to_vec(),
        b"Wolf Age ready!".to_vec(),
    );
    assert!(host_meta.client.send_room_chat(&chat, host_meta.now_ms));
    host_meta.flush_outgoing();
    joiner_meta.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::RoomChat(c) if c.message == b"Wolf Age ready!"))
    });

    let m3_foundation = 0x8dd8_5b9c;
    let mut params = GameParameters::read(&[0; PARAMETERS_SIZE]);
    params.mesh = *b"20ca";
    params.game_type = 13;
    params.time_limit = 18_000;
    params.max_players = 8;
    params.difficulty = 2;
    let desc = mandrake_net::m3::description(
        &params,
        m3_foundation,
        PluginList::default(),
        b"Myth III Arena",
        b"Trow Arena",
        false,
    );
    let mut host_player = PlayerData::new(b"Alric", b"Wolf", [0; 8]);
    host_player.version = M3_PLAYER_VERSION;
    host_player.build = M3_BUILD_NUMBER;
    host_player.metaserver = 1;
    host_player.metaserver_id = 101;
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        HostOptions {
            player: JoinRequest {
                name: b"Alric".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::METASERVER.with_kind(GameKind::Myth3),
        0,
    )
    .unwrap();
    let game_port = host_ep.listen_addr().unwrap().port();
    host_ep.poll(0);

    let blob = MetaserverGameBlob::from_game_description_for_kind(&desc, 1, GameKind::Myth3);
    assert_eq!(blob.game_kind(), GameKind::Myth3);
    assert_eq!(blob.parameters.version, M3_GAMEPLAY_VERSION);
    assert!(
        host_meta
            .client
            .add_game(game_port, 0, &blob, host_meta.now_ms)
    );
    host_meta.flush_outgoing();

    joiner_meta.wait_for(|_, c| !c.games().is_empty());
    let (game_id, game_aux, listed_blob) = {
        let (&gid, entry) = joiner_meta.client.games().iter().next().unwrap();
        (gid, entry.aux, entry.game_blob().unwrap())
    };
    assert!(game_id > 0);
    assert_eq!(game_aux.host_ip, u32::from(Ipv4Addr::LOCALHOST));
    assert_eq!(game_aux.port, game_port);
    assert_eq!(listed_blob.game_kind(), GameKind::Myth3);
    assert_eq!(listed_blob.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(listed_blob.foundation_checksum, m3_foundation);
    assert_eq!(listed_blob.game_name, b"Myth III Arena");
    assert_eq!(listed_blob.map_name, b"Trow Arena");

    let gameinfo_cmd =
        ChatPacket::new([0; 4], 0, 202, 0, b"Shiver".to_vec(), b".gameinfo".to_vec());
    assert!(
        joiner_meta
            .client
            .send_room_chat(&gameinfo_cmd, joiner_meta.now_ms)
    );
    joiner_meta.flush_outgoing();
    joiner_meta.wait_for(|evs, _| {
        evs.iter().any(|e| match e {
            MetaserverEvent::Motd(m) => {
                let s = String::from_utf8_lossy(m);
                s.contains("Myth III Arena") && s.contains("Trow Arena")
            }
            _ => false,
        })
    });

    let game_addr = SocketAddr::from((Ipv4Addr::from(game_aux.host_ip), game_aux.port));
    let mut join_player = PlayerData::new(b"Shiver", b"Wolf", [0; 8]);
    join_player.version = M3_PLAYER_VERSION;
    join_player.build = M3_BUILD_NUMBER;
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_as_with_greeting(
        GameKind::Myth3,
        game_addr,
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        false,
    )
    .unwrap();

    let mut joined_ok = false;
    let mut host_saw_join = false;
    for step in 1..=200 {
        let now = step * 10;
        host_ep.poll(now);
        for ev in host_ep.as_host_mut().unwrap().take_events() {
            if matches!(ev, HostEvent::Joined { name, .. } if name == b"Shiver") {
                host_saw_join = true;
            }
        }
        for ev in joiner_ep.poll(now) {
            if matches!(ev, Event::Joined { .. }) {
                joined_ok = true;
            }
        }
        if joined_ok && host_saw_join {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        joined_ok,
        "Myth III metaserver joiner did not complete no-greeting handshake"
    );
    assert!(
        host_saw_join,
        "Myth III metaserver host did not accept joiner"
    );

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    assert!(server.trigger_proxy_connect(game_id, "127.0.0.1", proxy_port));

    let proxy_evs = host_meta.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::HostProxyConnect(_)))
    });
    let proxy = proxy_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::HostProxyConnect(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(proxy.port, proxy_port);

    let target_addr: SocketAddr =
        format!("{}:{}", String::from_utf8_lossy(&proxy.host), proxy.port)
            .parse()
            .unwrap();
    let outbound = Connection::connect_outbound_host_peer(target_addr, Duration::from_secs(2))
        .expect("Myth III outbound proxy connect");
    let peer_id = host_ep.accept_outbound_peer(outbound).expect("peer slot");
    let (nat_stream, _) = proxy_listener.accept().unwrap();
    let mut nat_conn = Connection::accepted_with_greeting(nat_stream, 0, false).unwrap();

    let mut nat_player = PlayerData::new(b"Balor", b"Fallen", [0; 8]);
    nat_player.version = M3_PLAYER_VERSION;
    nat_player.build = M3_BUILD_NUMBER;
    nat_player.metaserver = 1;
    nat_player.metaserver_id = 303;
    let mut nat_joiner = Joiner::new_with_greeting(
        GameKind::Myth3,
        JoinRequest {
            name: b"Balor".to_vec(),
            password: Vec::new(),
            player: nat_player,
        },
        0,
        0,
        false,
    );
    nat_conn.queue(&nat_joiner.take_outgoing());
    nat_conn.flush();

    let mut nat_joined = false;
    let mut host_saw_nat = false;
    for step in 1..=200 {
        let now = 2500 + step * 10;
        host_ep.poll(now);
        for ev in host_ep.as_host_mut().unwrap().take_events() {
            if matches!(ev, HostEvent::Joined { id, name } if id == peer_id && name == b"Balor") {
                host_saw_nat = true;
            }
        }
        let mut incoming = Vec::new();
        nat_conn.read(&mut incoming);
        if !incoming.is_empty() {
            nat_joiner.receive(&incoming);
        }
        for ev in nat_joiner.poll(now) {
            if matches!(ev, Event::Joined { id } if id == peer_id) {
                nat_joined = true;
            }
        }
        let out = nat_joiner.take_outgoing();
        if !out.is_empty() {
            nat_conn.queue(&out);
            nat_conn.flush();
        }
        if nat_joined && host_saw_nat {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(nat_joined, "Myth III reverse-connect joiner did not join");
    assert!(
        host_saw_nat,
        "Myth III metaserver host did not accept reverse-connect peer"
    );

    assert!(
        host_meta
            .client
            .send_game_player_list(game_id, &[101, 202], host_meta.now_ms)
    );
    assert!(host_meta.client.send_game_player_teams(
        GamePlayerTeams {
            game_id,
            flags: 0,
            teams: vec![
                GamePlayerTeamEntry {
                    player_id: 101,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 202,
                    team_index: 1,
                    unused: 0,
                },
            ],
        },
        host_meta.now_ms,
    ));
    assert!(host_meta.client.send_start_game(600, host_meta.now_ms));
    host_meta.flush_outgoing();
    joiner_meta.wait_for(|_, c| {
        c.games()
            .get(&game_id)
            .is_some_and(|g| g.aux.seconds_remaining > 0)
    });

    let mut score = GameScorePacket {
        game_id,
        game_type: 13,
        time_limit: 18_000,
        elapsed_time: 6_000,
        host_player_id: 101,
        team_count: 2,
        player_count: 2,
        players: vec![
            GameScorePlayer {
                team_index: 0,
                finished: 1,
                time_played: 6_000,
                units_killed: 8,
                units_lost: 2,
                damage_given: 1000,
                damage_taken: 300,
                metaserver_id: 101,
            },
            GameScorePlayer {
                team_index: 1,
                finished: 1,
                time_played: 6_000,
                units_killed: 2,
                units_lost: 8,
                damage_given: 300,
                damage_taken: 1000,
                metaserver_id: 202,
            },
        ],
        ..GameScorePacket::default()
    };
    score.teams[0] = GameScoreTeam {
        place: 0,
        captain_index: 0,
        valid: 1,
        eliminated: 0,
        time_of_elimination: 0,
    };
    score.teams[1] = GameScoreTeam {
        place: 1,
        captain_index: 1,
        valid: 1,
        eliminated: 1,
        time_of_elimination: 0,
    };
    assert!(host_meta.client.send_game_score(score, host_meta.now_ms));
    assert!(host_meta.client.query_player_info(101, host_meta.now_ms));
    host_meta.flush_outgoing();

    let info_evs = host_meta.wait_for(|evs, _| {
        evs.iter()
            .any(|e| matches!(e, MetaserverEvent::PlayerInfoReply(info) if info.user_id == 101))
    });
    let alric_info = info_evs
        .iter()
        .find_map(|e| match e {
            MetaserverEvent::PlayerInfoReply(info) if info.user_id == 101 => Some(info),
            _ => None,
        })
        .unwrap();
    assert_eq!(alric_info.scores[0].games_played, 1);
    assert_eq!(alric_info.scores[0].wins, 1);
    assert_eq!(alric_info.scores[1].wins, 1);
    assert_eq!(alric_info.scores[2 + 13].wins, 1);
    assert_eq!(alric_info.scores[2 + 13].damage_inflicted, 1000);

    let mut m2_host = TcpMetaClient::connect_login(addr, login_cfg(addr, "Balor", "crown", false));
    m2_host.complete_login();
    m2_host.enter_room(1);
    let m2_desc = sample_game_description(b"Myth II Brawl", b"Willow Creek");
    let m2_blob = MetaserverGameBlob::from_game_description(&m2_desc, 1);
    assert!(m2_host.client.add_game(3454, 0, &m2_blob, m2_host.now_ms));
    m2_host.flush_outgoing();
    joiner_meta.wait_for(|_, c| c.games().len() == 2);

    let mut kinds_seen = Vec::new();
    for entry in joiner_meta.client.games().values() {
        let b = entry.game_blob().unwrap();
        let (d, _) = b.to_game_description();
        kinds_seen.push(b.game_kind());
        match b.game_kind() {
            GameKind::Myth3 => {
                assert_eq!(
                    check_game_compatibility(&d, GameKind::Myth3, &[], m3_foundation),
                    None
                );
                assert_eq!(
                    check_game_compatibility(&d, GameKind::Myth2, &[], m3_foundation),
                    Some(GameIncompatibility::OtherGame(GameKind::Myth3))
                );
                assert_eq!(
                    check_game_compatibility(&d, GameKind::Tfl, &[], m3_foundation),
                    Some(GameIncompatibility::OtherGame(GameKind::Myth3))
                );
            }
            GameKind::Myth2 => {
                assert_eq!(
                    check_game_compatibility(&d, GameKind::Myth3, &[], m3_foundation),
                    Some(GameIncompatibility::OtherGame(GameKind::Myth2))
                );
            }
            GameKind::Tfl => panic!("unexpected TFL game"),
        }
    }
    assert!(kinds_seen.contains(&GameKind::Myth3));
    assert!(kinds_seen.contains(&GameKind::Myth2));

    let tfl_desc = mandrake_net::tfl::description(
        &params,
        [0x1234_5678, NO_PLUGIN],
        b"TFL Match",
        b"Crow's Bridge",
        false,
    );
    let tfl_blob = MetaserverGameBlob::from_game_description_for_kind(&tfl_desc, 1, GameKind::Tfl);
    assert_eq!(tfl_blob.parameters.version, TFL_GAMEPLAY_VERSION);
    let (tfl_roundtrip, _) = tfl_blob.to_game_description();
    assert_eq!(
        check_game_compatibility(&tfl_roundtrip, GameKind::Myth3, &[], m3_foundation),
        Some(GameIncompatibility::OtherGame(GameKind::Tfl))
    );

    assert!(host_meta.client.remove_game(host_meta.now_ms));
    host_meta.flush_outgoing();
    joiner_meta.wait_for(|_, c| c.games().len() == 1);

    server.shutdown();
}

#[test]
fn start_game_honors_time_limit_secs_and_negative_blob_time_limit_clamps_to_zero() {
    let server = MetaserverHandle::start(test_config(sample_accounts(), None)).unwrap();
    let addr = server.login_addr();

    let mut host = TcpMetaClient::connect_login(addr, login_cfg(addr, "Alric", "sword", false));
    host.complete_login();
    host.enter_room(1);

    let mut observer =
        TcpMetaClient::connect_login(addr, login_cfg(addr, "Shiver", "frost", false));
    observer.complete_login();
    observer.enter_room(1);

    let mut desc = sample_game_description(b"Timed Match", b"Willow Creek");
    desc.parameters.time_limit = -900;
    let blob = MetaserverGameBlob::from_game_description(&desc, 1);
    assert!(host.client.add_game(3453, 0, &blob, host.now_ms));
    host.flush_outgoing();
    observer.wait_for(|_, c| c.games().len() == 1);
    let initial = observer.client.games().values().next().unwrap();
    assert_eq!(initial.aux.seconds_remaining, 0);

    assert!(host.client.send_start_game(600, host.now_ms));
    host.flush_outgoing();
    observer.wait_for(|_, c| c.games().values().any(|g| g.aux.seconds_remaining > 0));
    let started = observer.client.games().values().next().unwrap();
    assert!(
        (595..=600).contains(&started.aux.seconds_remaining),
        "StartGame time_limit_secs must populate live seconds_remaining, got {}",
        started.aux.seconds_remaining
    );

    server.shutdown();
}
