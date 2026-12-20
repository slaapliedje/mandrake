#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use clap::Parser;
use mandrake_client::args::Args;
use mandrake_client::m3::metaserver::{
    discover_m3_metaserver_config, m3_game_player_teams_from_parts, m3_game_score_from_parts,
};
use mandrake_client::m3_menu::M3Menus;
use mandrake_client::metaserver::MetaserverConnection;
use mandrake_client::settings::{
    load_m3_metaserver_settings, load_metaserver_settings, load_tfl_metaserver_settings,
    parse_m3_metaserver_settings, save_m3_metaserver_settings, save_metaserver_settings,
    save_tfl_metaserver_settings, with_m3_metaserver_settings,
};
use mandrake_common::FourCC;
use mandrake_m3_sim::scoring::{M3PlayerRuntime, M3TeamScoreSnapshot};
use mandrake_net::endpoint::{Endpoint, Event, HostEvent, HostMode, HostOptions, Joiner};
use mandrake_net::game_description::{
    GameDescription, GameParameters, PARAMETERS_SIZE, PluginList,
};
use mandrake_net::game_kind::{GameKind, M3_GAMEPLAY_VERSION};
use mandrake_net::metaserver::client::{
    ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent,
};
use mandrake_net::metaserver::crypto::{
    AuthType, CHALLENGE_SALT_LEN, DhKeyPair, SESSION_KEY_LEN, password_challenge_response,
};
use mandrake_net::metaserver::wire::{
    FrameSplitter, GameAuxData, GameListEntry, GamePlayerTeams, GameScorePacket,
    MetaserverGameBlob, MetaserverPacket, MetaserverPlayerData, PlayerAuxData, PlayerListEntry,
    ROOM_TOKEN_LEN, RoomInfo, message_code, verb,
};
use mandrake_net::player_data::{
    APPEARANCE_SIZE, Appearance, JoinRequest, M3_BUILD_NUMBER, M3_PLAYER_VERSION, PlayerData,
    until_nul,
};
use mandrake_net::transport::Connection;
use mandrake_server::metaserver::{
    AccountConfig, MetaserverConfig as ServerMetaserverConfig, MetaserverHandle, RoomConfig,
};
use mandrake_session::m3::{LEVEL_LISTED, M3Game, M3Prefs, m3_dir_foundation_checksum};
use mandrake_session::metaserver::{
    MetaserverAction, MetaserverRequest, MetaserverScreen, MetaserverSessionEvent,
    MetaserverSettings,
};
use mandrake_session::net::{NetEvent, NetRequest, NetScreen, Networking};
use mandrake_session::{Action, GameEvent, Request, Screen, Session, Text};
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::{M3MeshHeader, open_m3_tags};

fn temp_dir(label: &str) -> PathBuf {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "mandrake_m3_meta_{label}_{}_{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn create_synthetic_m3_dir(label: &str, host_line: &str, rooms: &[&str]) -> PathBuf {
    let dir = temp_dir(label);
    std::fs::create_dir_all(dir.join("tags")).unwrap();
    std::fs::create_dir_all(dir.join("plugins")).unwrap();

    let mut mesh_raw = vec![0u8; M3MeshHeader::HEADER_SIZE + 32 * 32 * 32];
    mesh_raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    mesh_raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    mesh_raw[0x18..0x1c].copy_from_slice(&(M3MeshHeader::HEADER_SIZE as u32).to_be_bytes());
    mesh_raw[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
    mesh_raw[0x4c..0x50].copy_from_slice(&LEVEL_LISTED.to_be_bytes());
    mesh_raw[0x8c..0x90].copy_from_slice(b"s20c");

    let mut inms_lines: Vec<String> = (0..39).map(|i| format!("inms-{i}")).collect();
    inms_lines[11] = host_line.to_owned();
    for room in rooms {
        inms_lines.push((*room).to_owned());
    }
    let mut inms_raw = Vec::new();
    for line in inms_lines {
        inms_raw.extend_from_slice(line.as_bytes());
        inms_raw.push(b'\r');
    }
    inms_raw.push(0);

    let make_tag = |group: &[u8; 4], id: &[u8; 4], name: &str, data: Vec<u8>| MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC::new(*group),
            tag_id: FourCC::new(*id),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data,
    };

    let mono_header = SBMonoHeader {
        r#type: 3,
        version: 0,
        name: encode_c_string("small"),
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
    let mono_bytes = write_monolith(
        &mono_header,
        &[],
        &[
            make_tag(b"mesh", b"20ca", "20ca arena", mesh_raw),
            make_tag(
                b"stli",
                b"s20c",
                "arena name",
                b"Synthetic Wolf Arena\r\n".to_vec(),
            ),
            make_tag(b"stli", b"inms", "metaserver strings", inms_raw),
        ],
    )
    .unwrap();
    std::fs::write(dir.join("tags/small.tag"), mono_bytes).unwrap();
    dir
}

fn m3_args(metaserver_host: Option<&str>) -> Args {
    let mut argv = vec!["mandrake".to_owned(), "--mute".to_owned()];
    if let Some(host) = metaserver_host {
        argv.push("--metaserver-host".to_owned());
        argv.push(host.to_owned());
    }
    Args::parse_from(argv)
}

#[test]
fn m3_metaserver_settings_round_trip_isolation_and_cli_host_preservation() {
    let dir = create_synthetic_m3_dir("cli-override", "balor.playmyth.net", &["Ash"]);
    let cfg_dir = temp_dir("cli-override-cfg");
    let path = cfg_dir.join("net_profile.toml");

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
    let tfl_ms = MetaserverSettings {
        login: Text(b"TflUser".to_vec()),
        encoded_password: vec![0x11, 0x22],
        save_password: true,
        host_override: Some("tfl.example.test:6321".to_owned()),
        ..MetaserverSettings::default()
    };
    save_metaserver_settings(&path, &myth2_ms).unwrap();
    save_tfl_metaserver_settings(&path, &tfl_ms).unwrap();

    assert_eq!(
        load_m3_metaserver_settings(&path).unwrap(),
        MetaserverSettings::default(),
        "Myth III metaserver settings must stay isolated from Myth II and TFL"
    );

    let m3_ms = MetaserverSettings {
        login: Text(b"Connacht".to_vec()),
        encoded_password: vec![0x10, 0x20, 0xfe, 0x01],
        save_password: true,
        update_appearance: true,
        last_room: Some(1),
        host_override: Some("disk.m3.test:6329".to_owned()),
        ..MetaserverSettings::default()
    };
    save_m3_metaserver_settings(&path, &m3_ms).unwrap();
    assert_eq!(load_m3_metaserver_settings(&path).unwrap(), m3_ms);
    assert_eq!(load_metaserver_settings(&path).unwrap(), myth2_ms);
    assert_eq!(load_tfl_metaserver_settings(&path).unwrap(), tfl_ms);

    let raw = std::fs::read_to_string(&path).unwrap();
    let cleared = MetaserverSettings {
        save_password: false,
        ..m3_ms.clone()
    };
    let cleared_text = with_m3_metaserver_settings(&raw, &cleared).unwrap();
    let parsed_cleared = parse_m3_metaserver_settings(&cleared_text).unwrap();
    assert!(!parsed_cleared.save_password);
    assert!(parsed_cleared.encoded_password.is_empty());

    let mut menus =
        M3Menus::new_headless(&dir, &m3_args(Some("127.0.0.1:6450")), Some(path.clone()))
            .expect("create headless M3Menus with CLI override");
    assert_eq!(
        menus.metaserver_settings().host_override.as_deref(),
        Some("127.0.0.1:6450")
    );
    menus.step_headless((1600, 1200));
    menus.act(Action::Multiplayer);
    menus.metaserver_action(MetaserverAction::UpdateLogin {
        login: Text(b"Damas".to_vec()),
        password: Some(Text(b"pass".to_vec())),
        save_password: true,
        update_appearance: false,
    });
    let on_disk = load_m3_metaserver_settings(&path).unwrap();
    assert_eq!(on_disk.login.0, b"Damas");
    assert_eq!(
        on_disk.host_override.as_deref(),
        Some("disk.m3.test:6329"),
        "CLI --metaserver-host must not clobber disk host_override on unrelated saves"
    );

    menus.metaserver_action(MetaserverAction::SetHostOverride(Some(
        "ui-chosen.m3.test:6355".to_owned(),
    )));
    let on_disk_after_ui = load_m3_metaserver_settings(&path).unwrap();
    assert_eq!(
        on_disk_after_ui.host_override.as_deref(),
        Some("ui-chosen.m3.test:6355"),
        "Explicit UI host_override edit must persist to disk"
    );

    let _ = std::fs::remove_dir_all(&cfg_dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m3_client_end_to_end_against_local_metaserver_login_rooms_chat_host_join_proxy_score_and_return()
{
    let dir = create_synthetic_m3_dir("e2e", "balor.playmyth.net", &["Ash", "Bagrada"]);
    let expected_checksum = m3_dir_foundation_checksum(&dir);

    let meta_cfg = ServerMetaserverConfig {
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
                motd: "Welcome to Ash".to_owned(),
            },
            RoomConfig {
                room_id: 1,
                port: 0,
                room_type: 0,
                flags: 0,
                max_players: 16,
                motd: "Welcome to Bagrada".to_owned(),
            },
        ],
        accounts: vec![
            AccountConfig {
                username: "Connacht".to_owned(),
                password: "wolfpass".to_owned(),
                user_id: 101,
                ..AccountConfig::default()
            },
            AccountConfig {
                username: "Shiver".to_owned(),
                password: "frostpass".to_owned(),
                user_id: 202,
                ..AccountConfig::default()
            },
            AccountConfig {
                username: "M2Host".to_owned(),
                password: "m2pass".to_owned(),
                user_id: 303,
                ..AccountConfig::default()
            },
        ],
        ..ServerMetaserverConfig::default()
    };
    let server = MetaserverHandle::start(meta_cfg).expect("start local mandrake-metaserver");
    let host_spec = format!(
        "{}:{}",
        server.login_addr().ip(),
        server.login_addr().port()
    );

    let mut guest = M3Menus::new_headless(&dir, &m3_args(Some(&host_spec)), None).unwrap();
    guest.step_headless((1600, 1200));
    guest.act(Action::Multiplayer);
    guest.metaserver_action(MetaserverAction::Connect {
        login: Text(b"GuestWolf".to_vec()),
        password: Text::default(),
        guest: true,
        save_password: false,
        update_appearance: false,
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(
        guest.session().metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ) {
        assert!(Instant::now() < deadline, "guest timed out entering room");
        guest.step_headless((1600, 1200));
        thread::sleep(Duration::from_millis(5));
    }
    guest.metaserver_action(MetaserverAction::Disconnect);
    guest.step_headless((1600, 1200));

    let mut host = M3Menus::new_headless(&dir, &m3_args(Some(&host_spec)), None).unwrap();
    let mut joiner = M3Menus::new_headless(&dir, &m3_args(Some(&host_spec)), None).unwrap();
    host.step_headless((1600, 1200));
    joiner.step_headless((1600, 1200));
    host.act(Action::Multiplayer);
    joiner.act(Action::Multiplayer);
    host.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Connacht".to_vec()),
        password: Text(b"wolfpass".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    joiner.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Shiver".to_vec()),
        password: Text(b"frostpass".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "host/joiner timed out entering room 0"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        if matches!(
            host.session().metaserver_screen(),
            Some(MetaserverScreen::Room(r))
                if r.active_room_id == Some(0) && r.pending_room_id.is_none() && r.rooms.len() >= 2
        ) && matches!(
            joiner.session().metaserver_screen(),
            Some(MetaserverScreen::Room(r))
                if r.active_room_id == Some(0) && r.pending_room_id.is_none()
        ) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.metaserver_user_id(), 101);
    assert_eq!(joiner.metaserver_user_id(), 202);
    if let Some(MetaserverScreen::Room(room)) = host.session().metaserver_screen() {
        assert_eq!(
            room.rooms
                .iter()
                .find(|r| r.info.room_id == 0)
                .map(|r| r.name.0.as_slice()),
            Some(b"Ash".as_slice())
        );
        assert_eq!(
            room.rooms
                .iter()
                .find(|r| r.info.room_id == 1)
                .map(|r| r.name.0.as_slice()),
            Some(b"Bagrada".as_slice())
        );
    }

    host.metaserver_action(MetaserverAction::SwitchRoom(1));
    joiner.metaserver_action(MetaserverAction::SwitchRoom(1));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "host/joiner timed out switching to room 1"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        if matches!(
            host.session().metaserver_screen(),
            Some(MetaserverScreen::Room(r))
                if r.active_room_id == Some(1)
                    && r.pending_room_id.is_none()
                    && r.players.len() >= 2
        ) && matches!(
            joiner.session().metaserver_screen(),
            Some(MetaserverScreen::Room(r))
                if r.active_room_id == Some(1)
                    && r.pending_room_id.is_none()
                    && r.players.len() >= 2
        ) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    host.metaserver_action(MetaserverAction::SendChat(Text(
        b"Hail from Wolf Age".to_vec(),
    )));
    host.metaserver_action(MetaserverAction::SendWhisper {
        target_id: 202,
        text: Text(b"Secret wolf whisper".to_vec()),
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(
            Instant::now() < deadline,
            "joiner timed out receiving chat and whisper"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        if let Some(MetaserverScreen::Room(room)) = joiner.session().metaserver_screen() {
            let saw_chat = room
                .chat
                .iter()
                .any(|c| c.text.0.windows(18).any(|w| w == b"Hail from Wolf Age"));
            let saw_whisper = room
                .chat
                .iter()
                .any(|c| c.text.0.windows(19).any(|w| w == b"Secret wolf whisper"));
            if saw_chat && saw_whisper {
                break;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    // Advertise a Myth II game in the same room and verify GameKind isolation.
    let mut m2_client =
        connect_raw_client(server.login_addr(), GameKind::Myth2, "M2Host", "m2pass", 1);
    let m2_desc = GameDescription {
        parameters: GameParameters::read(&[0u8; PARAMETERS_SIZE]),
        plugins: PluginList::default(),
        foundation_checksum: 0,
        field_230: 0,
        flags: 0,
        player_count: 1,
        game_name: b"Myth II Only".to_vec(),
        map_name: b"Willow Creek".to_vec(),
    };
    let m2_blob = MetaserverGameBlob::from_game_description_for_kind(&m2_desc, 1, GameKind::Myth2);
    m2_client.add_game(3459, 0, &m2_blob, 0);
    m2_client.flush();

    let free_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    host.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Wolf Age Match".to_vec()),
        password: Text::default(),
        port: free_port,
        autohost: false,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let m3_game_id;
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out advertising Myth III game"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        m2_client.poll();
        if matches!(host.session().screen(), Screen::Net(NetScreen::Lobby(_)))
            && let Some(MetaserverScreen::Room(room)) = joiner.session().metaserver_screen()
            && let Some(m3_game) = room
                .games
                .iter()
                .find(|g| g.description.game_name == b"Wolf Age Match")
        {
            assert!(
                m3_game.incompatible.is_none(),
                "matching Myth III game must be compatible, got {:?}",
                m3_game.incompatible
            );
            if let Some(m2_game) = room
                .games
                .iter()
                .find(|g| g.description.game_name == b"Myth II Only")
            {
                assert!(
                    m2_game.incompatible.is_some(),
                    "Myth II game must be marked incompatible for Myth III client"
                );
            }
            m3_game_id = m3_game.game_id;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(host.session().active_game_is_metaserver());
    assert!(!host.session().active_game_uses_greeting());
    assert_eq!(host.net().foundation_checksum(), expected_checksum);

    joiner.metaserver_action(MetaserverAction::JoinGame(m3_game_id));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "joiner timed out entering Myth III lobby"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        let host_in_lobby = matches!(
            host.session().screen(),
            Screen::Net(NetScreen::Lobby(l)) if l.players.len() >= 2
        );
        let joiner_in_lobby = matches!(
            joiner.session().screen(),
            Screen::Net(NetScreen::Lobby(l)) if l.players.len() >= 2
        );
        if host_in_lobby && joiner_in_lobby {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    // Verify 0x0016 reverse-connect proxy peer through MetaserverHandle -> M3Menus -> M3MenuNet.
    let proxy_listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy listener");
    proxy_listener.set_nonblocking(true).unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    // SSRF guard must block loopback when allow_private = false.
    host.net_mut()
        .start_proxy_peer("127.0.0.1".to_owned(), proxy_port, false);
    thread::sleep(Duration::from_millis(40));
    assert!(
        matches!(proxy_listener.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "SSRF guard must block loopback reverse-connect when allow_private = false"
    );

    assert!(
        server.trigger_proxy_connect(m3_game_id, "127.0.0.1", proxy_port),
        "server should deliver 0x0016 HostProxyConnect to host"
    );
    let mut proxy_joiner: Option<Joiner> = None;
    let mut proxy_conn: Option<Connection> = None;
    let mut proxy_joined = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut now_ms = 0u64;
    while Instant::now() < deadline && !proxy_joined {
        now_ms += 10;
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        if proxy_conn.is_none()
            && let Ok((stream, _)) = proxy_listener.accept()
        {
            let mut pd = PlayerData::new(b"ProxyWolf", b"Proxy", [0; 8]);
            pd.version = M3_PLAYER_VERSION;
            pd.build = M3_BUILD_NUMBER;
            pd.metaserver = 1;
            pd.metaserver_id = 404;
            let req = JoinRequest {
                name: b"ProxyWolf".to_vec(),
                password: Vec::new(),
                player: pd,
            };
            let mut j = Joiner::new_with_greeting(GameKind::Myth3, req, 0, now_ms, false);
            let mut conn =
                Connection::accepted_with_greeting(stream, 0, false).expect("wrap proxy stream");
            let out = j.take_outgoing();
            if !out.is_empty() {
                conn.queue(&out);
                conn.flush();
            }
            proxy_joiner = Some(j);
            proxy_conn = Some(conn);
        }
        if let (Some(j), Some(conn)) = (proxy_joiner.as_mut(), proxy_conn.as_mut()) {
            let mut incoming = Vec::new();
            conn.read(&mut incoming);
            if !incoming.is_empty() {
                j.receive(&incoming);
            }
            for ev in j.poll(now_ms) {
                if matches!(ev, Event::Joined { .. }) {
                    proxy_joined = true;
                }
            }
            let out = j.take_outgoing();
            if !out.is_empty() {
                conn.queue(&out);
                conn.flush();
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        proxy_joined,
        "0x0016 reverse-connect proxy peer must join Myth III lobby"
    );
    drop(proxy_conn);

    // Return both host and joiner cleanly to the metaserver room.
    joiner.act(Action::Leave);
    host.act(Action::Leave);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "host/joiner timed out returning to room"
        );
        host.step_headless((1600, 1200));
        joiner.step_headless((1600, 1200));
        if matches!(host.session().metaserver_screen(), Some(MetaserverScreen::Room(r)) if r.games.iter().all(|g| g.game_id != m3_game_id))
            && matches!(
                joiner.session().metaserver_screen(),
                Some(MetaserverScreen::Room(_))
            )
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    host.metaserver_action(MetaserverAction::Disconnect);
    joiner.metaserver_action(MetaserverAction::Disconnect);
    host.step_headless((1600, 1200));
    joiner.step_headless((1600, 1200));
    drop(m2_client);
    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

struct RawMetaserverPeer {
    client: MetaserverClient,
    stream: TcpStream,
    now_ms: u64,
}

impl RawMetaserverPeer {
    fn flush(&mut self) {
        let out = self.client.take_outgoing();
        if !out.is_empty() {
            let _ = self.stream.write_all(&out);
        }
    }

    fn poll(&mut self) -> Vec<MetaserverEvent> {
        let mut tmp = [0u8; 4096];
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => self.client.receive(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        self.now_ms += 5;
        let events = self.client.poll(self.now_ms);
        self.flush();
        events
    }

    fn add_game(&mut self, port: u16, order: u16, blob: &MetaserverGameBlob, now_ms: u64) {
        self.client.add_game(port, order, blob, now_ms);
    }
}

fn connect_raw_client(
    login_addr: SocketAddr,
    kind: GameKind,
    user: &str,
    pass: &str,
    target_room: i16,
) -> RawMetaserverPeer {
    let mut appearance = Appearance::read(&[0u8; APPEARANCE_SIZE]);
    let n = user.len().min(appearance.name.len() - 1);
    appearance.name[..n].copy_from_slice(&user.as_bytes()[..n]);
    appearance.team_name[..4].copy_from_slice(b"Team");
    let player_data = MetaserverPlayerData::from_appearance_for_kind(&appearance, false, kind);
    let login_cfg = LoginConfig {
        login_host: login_addr.ip().to_string(),
        login_port: login_addr.port(),
        login: user.as_bytes().to_vec(),
        password: pass.as_bytes().to_vec(),
        guest: false,
        update_appearance: false,
        player_data,
        language: 0,
        ..LoginConfig::default()
    }
    .with_game_kind(kind);
    let client = MetaserverClient::new(login_cfg, 0);
    let stream = TcpStream::connect(login_addr).expect("connect raw login");
    stream.set_nodelay(true).unwrap();
    stream.set_nonblocking(true).unwrap();
    let mut peer = RawMetaserverPeer {
        client,
        stream,
        now_ms: 0,
    };
    peer.flush();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && peer.client.phase() != ClientPhase::LoginReady {
        peer.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(peer.client.phase(), ClientPhase::LoginReady);

    let target = peer
        .client
        .connect_room(target_room, peer.now_ms)
        .expect("select target room");
    let room_addr: SocketAddr = format!("{}:{}", target.host, target.port)
        .parse()
        .expect("parse room addr");
    let room_stream = TcpStream::connect(room_addr).expect("connect raw room");
    room_stream.set_nodelay(true).unwrap();
    room_stream.set_nonblocking(true).unwrap();
    peer.stream = room_stream;
    peer.flush();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && peer.client.phase()
            != (ClientPhase::InRoom {
                room_id: target_room,
            })
    {
        peer.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        peer.client.phase(),
        ClientPhase::InRoom {
            room_id: target_room
        }
    );
    peer
}

#[derive(Default)]
struct M3LoopbackCaptured {
    login_apps: Vec<Vec<u8>>,
    login_player_versions: Vec<(u16, u16)>,
    version_controls: Vec<(u32, u32)>,
    games_added: Vec<MetaserverGameBlob>,
    player_teams: Vec<GamePlayerTeams>,
    scores: Vec<GameScorePacket>,
    logged_out: bool,
}

struct M3LoopbackMetaserver {
    login_addr: SocketAddr,
    captured: Arc<Mutex<M3LoopbackCaptured>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl M3LoopbackMetaserver {
    fn start(expected_user: &str, expected_password: &str) -> Self {
        let login_listener = TcpListener::bind("127.0.0.1:0").expect("bind login");
        let room_listener = TcpListener::bind("127.0.0.1:0").expect("bind room");
        login_listener.set_nonblocking(true).unwrap();
        room_listener.set_nonblocking(true).unwrap();
        let login_addr = login_listener.local_addr().unwrap();
        let room_port = room_listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(M3LoopbackCaptured::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = [0x5au8; ROOM_TOKEN_LEN];

        let login_stop = stop.clone();
        let login_cap = captured.clone();
        let user = expected_user.as_bytes().to_vec();
        let pass = expected_password.as_bytes().to_vec();
        let login_thread = thread::spawn(move || {
            while !login_stop.load(Ordering::Relaxed) {
                match login_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_m3_login(stream, &user, &pass, token, room_port, &login_cap);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let room_stop = stop.clone();
        let room_cap = captured.clone();
        let room_thread = thread::spawn(move || {
            while !room_stop.load(Ordering::Relaxed) {
                match room_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_m3_room(stream, token, room_port, &room_stop, &room_cap);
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

impl Drop for M3LoopbackMetaserver {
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
    pkt.encode(key)
        .ok()
        .is_some_and(|frame| stream.write_all(&frame).is_ok())
}

fn handle_m3_login(
    mut stream: TcpStream,
    expected_user: &[u8],
    expected_password: &[u8],
    token: [u8; ROOM_TOKEN_LEN],
    room_port: u16,
    captured: &Arc<Mutex<M3LoopbackCaptured>>,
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
        &MetaserverPacket::RoomList(vec![RoomInfo {
            room_id: 0,
            player_count: 1,
            host_ip: u32::from(Ipv4Addr::LOCALHOST),
            port: room_port,
            game_count: 0,
            room_type: 1,
            room_flags: 3,
            unused: [0; 4],
        }]),
        Some(&key),
    );
    Some(())
}

fn handle_m3_room(
    mut stream: TcpStream,
    expected_token: [u8; ROOM_TOKEN_LEN],
    room_port: u16,
    stop: &Arc<AtomicBool>,
    captured: &Arc<Mutex<M3LoopbackCaptured>>,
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
        &MetaserverPacket::RoomList(vec![RoomInfo {
            room_id: 0,
            player_count: 1,
            host_ip: u32::from(Ipv4Addr::LOCALHOST),
            port: room_port,
            game_count: 0,
            room_type: 1,
            room_flags: 3,
            unused: [0; 4],
        }]),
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
                MetaserverPacket::GamePlayerTeams(teams) => {
                    captured.lock().unwrap().player_teams.push(teams);
                }
                MetaserverPacket::GameScore(score) => {
                    captured.lock().unwrap().scores.push(*score);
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

#[test]
fn m3_wire_identity_game_blob_teams_and_score_verified_on_loopback() {
    let dir = create_synthetic_m3_dir("wire", "balor.playmyth.net", &["Ash"]);
    let expected_checksum = m3_dir_foundation_checksum(&dir);
    let archive = Arc::new(open_m3_tags(&dir).expect("open synthetic M3 tags"));
    let server = M3LoopbackMetaserver::start("Connacht", "wolf");

    let config = discover_m3_metaserver_config(
        &archive,
        MetaserverSettings::default(),
        Some(&format!(
            "{}:{}",
            server.login_addr.ip(),
            server.login_addr.port()
        )),
    );
    let game = M3Game::with_shared_archive(&dir, archive, M3Prefs::default(), None, None);
    let mut session = Session::new_m3(game, None);
    session.set_m3_net(expected_checksum);
    session.enable_metaserver(config);
    assert!(session.metaserver_available());

    let mut conn = MetaserverConnection::new();
    let mut active_user_id = 0u32;
    let mut host_ep: Option<Endpoint> = None;

    let pump = |session: &mut Session,
                conn: &mut MetaserverConnection,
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
                MetaserverRequest::SaveSettings(_)
                | MetaserverRequest::SwitchPlugin(_)
                | MetaserverRequest::ConfigureGameTransport { .. }
                | MetaserverRequest::OpenUrl(_)
                | MetaserverRequest::HostProxyConnect(_)
                | MetaserverRequest::SetRecordingStream(_)
                | MetaserverRequest::SendRecordingHeader(_)
                | MetaserverRequest::SendRecordingCommand(_)
                | MetaserverRequest::SendRecordingEnd { .. } => {}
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
                        HostMode::METASERVER.with_kind(GameKind::Myth3),
                        0,
                    )
                    .expect("host Myth III metaserver endpoint");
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
    net_settings.set_name(&Text(b"Connacht".to_vec()));
    net_settings.set_team(&Text(b"Wolf".to_vec()));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: net_settings,
        plugins: Vec::new(),
        foundation_checksum: expected_checksum,
        allow_downloads: false,
        server: None,
    }))));

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"Connacht".to_vec()),
        password: Text(b"wolf".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut now_ms = 0u64;
    while !matches!(session.metaserver_screen(), Some(MetaserverScreen::Room(_))) {
        assert!(
            Instant::now() < deadline,
            "timed out entering Myth III room"
        );
        now_ms += 10;
        session.metaserver_action(MetaserverAction::Tick { now_ms });
        pump(&mut session, &mut conn, &mut active_user_id, &mut host_ep);
        thread::sleep(Duration::from_millis(5));
    }

    {
        let cap = server.captured.lock().unwrap();
        assert_eq!(cap.login_apps, vec![b"MYTH3".to_vec()]);
        assert_eq!(
            cap.login_player_versions,
            vec![(M3_PLAYER_VERSION, M3_BUILD_NUMBER)]
        );
        assert_eq!(
            cap.version_controls,
            vec![(u32::from(M3_PLAYER_VERSION), u32::from(M3_BUILD_NUMBER))]
        );
    }

    let free_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Myth III Loopback".to_vec()),
        password: Text::default(),
        port: free_port,
        autohost: false,
    });

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out advertising Myth III game"
        );
        now_ms += 10;
        session.metaserver_action(MetaserverAction::Tick { now_ms });
        pump(&mut session, &mut conn, &mut active_user_id, &mut host_ep);
        if host_ep.is_some() && !server.captured.lock().unwrap().games_added.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    {
        let cap = server.captured.lock().unwrap();
        let advertised = &cap.games_added[0];
        assert_eq!(advertised.foundation_checksum, expected_checksum);
        assert_eq!(advertised.parameters.version, M3_GAMEPLAY_VERSION);
    }

    let host_addr = host_ep.as_ref().unwrap().listen_addr().unwrap();
    let mut join_player = PlayerData::new(b"Shiver", b"Dark", [0; 8]);
    join_player.version = M3_PLAYER_VERSION;
    join_player.build = M3_BUILD_NUMBER;
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_as_with_greeting(
        GameKind::Myth3,
        host_addr,
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player.clone(),
        },
        0,
        false,
    )
    .expect("Myth III no-greeting join");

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
        pump(&mut session, &mut conn, &mut active_user_id, &mut host_ep);
        if host_saw_shiver && shiver_joined {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(host_saw_shiver);
    assert!(shiver_joined);

    let mut host_pd = PlayerData::new(b"Connacht", b"Wolf", [0; 8]);
    host_pd.net_id = 0;
    host_pd.metaserver = 1;
    host_pd.metaserver_id = 101;
    join_player.net_id = 1;
    let lobby = vec![host_pd, join_player];
    let runtime = vec![
        M3PlayerRuntime {
            slot: 0,
            net_id: 0,
            captain: 0,
            team: 0,
            initial_team: 0,
            flags: 0,
            is_observer: false,
            is_computer: false,
            dropped: false,
            name: "Connacht".to_owned(),
            team_name: "Wolf".to_owned(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        },
        M3PlayerRuntime {
            slot: 1,
            net_id: 1,
            captain: 1,
            team: 1,
            initial_team: 1,
            flags: 0,
            is_observer: false,
            is_computer: false,
            dropped: false,
            name: "Shiver".to_owned(),
            team_name: "Dark".to_owned(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        },
    ];
    let rankings = vec![
        M3TeamScoreSnapshot {
            team: 0,
            rank: 1,
            score: 100,
            flags_held: 0,
            flag_time: 0,
            eliminated: false,
            occupied: true,
            active_players: 1,
            kills: 5,
            casualties: 1,
            damage_dealt: 400,
            damage_taken: 100,
            survivors: 4,
        },
        M3TeamScoreSnapshot {
            team: 1,
            rank: 2,
            score: 20,
            flags_held: 0,
            flag_time: 0,
            eliminated: true,
            occupied: true,
            active_players: 0,
            kills: 1,
            casualties: 5,
            damage_dealt: 100,
            damage_taken: 400,
            survivors: 0,
        },
    ];

    let teams = m3_game_player_teams_from_parts(700, &runtime, &[], &lobby);
    session.metaserver_event(MetaserverSessionEvent::GamePlayerTeamsReady(teams));
    let score = m3_game_score_from_parts(
        700,
        0,
        0,
        18_000,
        2400,
        active_user_id,
        &rankings,
        &[],
        &HashMap::new(),
        None,
        &runtime,
        &[],
        &lobby,
        &[],
    );
    session.metaserver_event(MetaserverSessionEvent::GameScoringReport(Box::new(score)));

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out delivering Myth III teams & score"
        );
        pump(&mut session, &mut conn, &mut active_user_id, &mut host_ep);
        let cap = server.captured.lock().unwrap();
        if !cap.player_teams.is_empty() && !cap.scores.is_empty() {
            assert_eq!(cap.player_teams[0].teams.len(), 2);
            assert_eq!(cap.scores[0].player_count, 2);
            assert_eq!(cap.scores[0].players[0].metaserver_id, 101);
            assert_eq!(cap.scores[0].players[1].metaserver_id, 202);
            assert_eq!(cap.scores[0].teams[0].place, 0);
            assert_eq!(cap.scores[0].teams[1].place, 1);
            break;
        }
        drop(cap);
        thread::sleep(Duration::from_millis(5));
    }

    joiner_ep.leave();
    session.act(Action::Leave);
    session.metaserver_action(MetaserverAction::Disconnect);
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "timed out logging out");
        pump(&mut session, &mut conn, &mut active_user_id, &mut host_ep);
        if server.captured.lock().unwrap().logged_out {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
