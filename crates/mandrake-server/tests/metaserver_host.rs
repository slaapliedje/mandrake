mod support;

use std::path::Path;

use mandrake_net::metaserver::wire::DEFAULT_LOGIN_PORT;
use mandrake_server::config::Config;

#[test]
fn config_parsing_validation_and_password_redaction() {
    let base = Path::new(".");

    let plain = Config::parse("data_dir = \"d\"\n", base).unwrap();
    assert!(plain.metaserver.is_none());

    let defaults = Config::parse(
        "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\n",
        base,
    )
    .unwrap();
    let meta = defaults.metaserver.as_ref().unwrap();
    assert_eq!(meta.host, "127.0.0.1");
    assert_eq!(meta.port, DEFAULT_LOGIN_PORT);
    assert_eq!(meta.login, "");
    assert_eq!(meta.password, "");
    assert_eq!(meta.room_id, 0);
    assert_eq!(meta.advertised_port, None);
    assert!(!meta.allow_private_proxy_connect);

    let host_port = Config::parse(
        "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1:7777\"\n\
         login = \"bot\"\npassword = \"super-secret-password\"\nroom_id = 3\n\
         advertised_port = 4000\nallow_private_proxy_connect = true\n",
        base,
    )
    .unwrap();
    let meta = host_port.metaserver.as_ref().unwrap();
    assert_eq!(meta.host, "127.0.0.1");
    assert_eq!(meta.port, 7777);
    assert_eq!(meta.login, "bot");
    assert_eq!(meta.password, "super-secret-password");
    assert_eq!(meta.room_id, 3);
    assert_eq!(meta.advertised_port, Some(4000));
    assert!(meta.allow_private_proxy_connect);

    let dbg_cfg = format!("{host_port:?}");
    let dbg_meta = format!("{meta:?}");
    assert!(!dbg_cfg.contains("super-secret-password"));
    assert!(!dbg_meta.contains("super-secret-password"));
    assert!(dbg_meta.contains("<redacted>"));

    let port_override = Config::parse(
        "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\nport = 8888\n",
        base,
    )
    .unwrap();
    assert_eq!(port_override.metaserver.as_ref().unwrap().port, 8888);

    assert!(
        Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\n",
            base
        )
        .is_err(),
        "TFL must reject [metaserver]"
    );
    let m3_meta = Config::parse(
        "game_kind = \"myth3\"\ndata_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1:6321\"\n\
         login = \"m3host\"\npassword = \"secret\"\nroom_id = 1\nadvertised_port = 3454\n\
         allow_private_proxy_connect = true\n",
        base,
    )
    .expect("Myth III must accept [metaserver]");
    assert_eq!(m3_meta.kind, mandrake_net::game_kind::GameKind::Myth3);
    let m3_meta_cfg = m3_meta.metaserver.as_ref().unwrap();
    assert_eq!(m3_meta_cfg.host, "127.0.0.1");
    assert_eq!(m3_meta_cfg.port, 6321);
    assert_eq!(m3_meta_cfg.login, "m3host");
    assert_eq!(m3_meta_cfg.room_id, 1);
    assert_eq!(m3_meta_cfg.advertised_port, Some(3454));
    assert!(m3_meta_cfg.allow_private_proxy_connect);
    assert!(
        Config::parse("data_dir = \"d\"\n[metaserver]\nhost = \"\"\n", base).is_err(),
        "empty host must be rejected"
    );
    assert!(
        Config::parse("data_dir = \"d\"\n[metaserver]\nhost = \"   \"\n", base).is_err(),
        "whitespace host must be rejected"
    );
    assert!(
        Config::parse("data_dir = \"d\"\n[metaserver]\nroom_id = 0\n", base).is_err(),
        "missing host must be rejected"
    );
    assert!(
        Config::parse(
            "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\nport = 0\n",
            base
        )
        .is_err()
    );
    assert!(
        Config::parse(
            "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\nadvertised_port = 0\n",
            base
        )
        .is_err()
    );
    assert!(
        Config::parse(
            "data_dir = \"d\"\n[metaserver]\nhost = \"127.0.0.1\"\nunknown_key = 1\n",
            base
        )
        .is_err()
    );
}

#[test]
fn myth3_dedicated_server_registers_on_metaserver_and_accepts_direct_and_proxy_joiners() {
    use std::io::{self, Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use mandrake_common::FourCC;
    use mandrake_net::endpoint::{Endpoint, Event, Joiner};
    use mandrake_net::game_kind::{GameKind, M3_GAMEPLAY_VERSION};
    use mandrake_net::metaserver::client::{
        ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent,
    };
    use mandrake_net::metaserver::wire::MetaserverPlayerData;
    use mandrake_net::player_data::{
        APPEARANCE_SIZE, Appearance, JoinRequest, M3_BUILD_NUMBER, M3_PLAYER_VERSION, PlayerData,
    };
    use mandrake_net::transport::Connection;
    use mandrake_server::game::Server;
    use mandrake_server::metaserver::{
        AccountConfig, MetaserverConfig, MetaserverHandle, RoomConfig,
    };
    use mandrake_session::m3::{LEVEL_LISTED, m3_dir_foundation_checksum};
    use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
    use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
    use mandrake_tag::m3::M3MeshHeader;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(1);
    let tmp = std::env::temp_dir().join(format!(
        "mandrake_m3_meta_srv_{}_{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("tags")).unwrap();
    std::fs::create_dir_all(tmp.join("plugins")).unwrap();
    let films_dir: PathBuf = tmp.join("films");

    let mut mesh_raw = vec![0u8; M3MeshHeader::HEADER_SIZE + 32 * 32 * 32];
    mesh_raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    mesh_raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    mesh_raw[0x18..0x1c].copy_from_slice(&(M3MeshHeader::HEADER_SIZE as u32).to_be_bytes());
    mesh_raw[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
    mesh_raw[0x4c..0x50].copy_from_slice(&LEVEL_LISTED.to_be_bytes());
    mesh_raw[0x8c..0x90].copy_from_slice(b"s20c");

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
            make_tag(b"mesh", b"20ca", "20ca synthetic", mesh_raw),
            make_tag(
                b"stli",
                b"s20c",
                "synthetic name",
                b"Synthetic M3 Arena\r\n".to_vec(),
            ),
        ],
    )
    .unwrap();
    std::fs::write(tmp.join("tags/small.tag"), mono_bytes).unwrap();
    let expected_checksum = m3_dir_foundation_checksum(&tmp);

    let meta_cfg = MetaserverConfig {
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        login_port: 0,
        advertised_host: 0,
        allow_guests: true,
        rooms: vec![RoomConfig {
            room_id: 0,
            port: 0,
            room_type: 0,
            flags: 0,
            max_players: 16,
            motd: "Myth III Lobby".to_owned(),
        }],
        accounts: vec![
            AccountConfig {
                username: "M3Server".to_owned(),
                password: "hostpass".to_owned(),
                user_id: 101,
                ..AccountConfig::default()
            },
            AccountConfig {
                username: "Shiver".to_owned(),
                password: "frost".to_owned(),
                user_id: 202,
                ..AccountConfig::default()
            },
        ],
        ..MetaserverConfig::default()
    };
    let metaserver = MetaserverHandle::start(meta_cfg).unwrap();
    let meta_addr = metaserver.login_addr();

    let srv_cfg_text = format!(
        "game_kind = \"myth3\"\n\
         data_dir = {:?}\n\
         films_dir = {:?}\n\
         name = \"M3 Dedicated Test\"\n\
         [game]\n\
         map = \"20ca\"\n\
         time_limit_minutes = 5\n\
         max_players = 8\n\
         [metaserver]\n\
         host = \"127.0.0.1:{}\"\n\
         login = \"M3Server\"\n\
         password = \"hostpass\"\n\
         room_id = 0\n\
         allow_private_proxy_connect = true\n",
        tmp.to_str().unwrap(),
        films_dir.to_str().unwrap(),
        meta_addr.port()
    );
    let srv_cfg = Config::parse(&srv_cfg_text, Path::new(".")).unwrap();
    let game_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, support::free_port()));
    let mut server = Server::new(srv_cfg).unwrap();
    let server_thread = thread::spawn(move || {
        server
            .host_one(game_addr, Some(Duration::from_secs(15)))
            .expect("Myth III dedicated server host_one")
    });

    let mut appearance = Appearance::read(&[0u8; APPEARANCE_SIZE]);
    appearance.name[..6].copy_from_slice(b"Shiver");
    appearance.team_name[..4].copy_from_slice(b"Wolf");
    let login_cfg = LoginConfig {
        login_host: meta_addr.ip().to_string(),
        login_port: meta_addr.port(),
        login: b"Shiver".to_vec(),
        password: b"frost".to_vec(),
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
    .with_game_kind(GameKind::Myth3);

    let mut stream = TcpStream::connect(meta_addr).unwrap();
    stream.set_nodelay(true).unwrap();
    stream.set_nonblocking(true).unwrap();
    let mut client = MetaserverClient::new(login_cfg, 0);
    let mut now_ms = 0u64;

    let flush_client = |stream: &mut TcpStream, client: &mut MetaserverClient| {
        let out = client.take_outgoing();
        if out.is_empty() {
            return;
        }
        let mut written = 0;
        let deadline = Instant::now() + Duration::from_secs(3);
        while written < out.len() {
            match stream.write(&out[written..]) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => panic!("write failed: {e}"),
            }
        }
    };
    let step_client = |stream: &mut TcpStream,
                       client: &mut MetaserverClient,
                       now_ms: &mut u64|
     -> Vec<MetaserverEvent> {
        let mut buf = [0u8; 8192];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => client.receive(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => panic!("read failed: {e}"),
            }
        }
        *now_ms += 5;
        let evs = client.poll(*now_ms);
        flush_client(stream, client);
        evs
    };

    flush_client(&mut stream, &mut client);
    let deadline = Instant::now() + Duration::from_secs(5);
    while client.phase() != ClientPhase::LoginReady {
        assert!(Instant::now() < deadline, "login timed out");
        step_client(&mut stream, &mut client, &mut now_ms);
        thread::sleep(Duration::from_millis(2));
    }

    let room_target = client.connect_room(0, now_ms).unwrap();
    let room_addr: SocketAddr = format!("{}:{}", room_target.host, room_target.port)
        .parse()
        .unwrap();
    stream = TcpStream::connect(room_addr).unwrap();
    stream.set_nodelay(true).unwrap();
    stream.set_nonblocking(true).unwrap();
    flush_client(&mut stream, &mut client);

    let deadline = Instant::now() + Duration::from_secs(5);
    while client.phase() != (ClientPhase::InRoom { room_id: 0 }) || client.games().is_empty() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Myth III dedicated server game listing"
        );
        step_client(&mut stream, &mut client, &mut now_ms);
        thread::sleep(Duration::from_millis(5));
    }

    let host_pd = client
        .players()
        .get(&101)
        .expect("dedicated server present in room")
        .player_data()
        .unwrap();
    assert_eq!(host_pd.version, M3_PLAYER_VERSION);
    assert_eq!(host_pd.build, M3_BUILD_NUMBER);

    let (game_id, game_aux, listed_blob) = {
        let (&gid, entry) = client.games().iter().next().unwrap();
        (gid, entry.aux, entry.game_blob().unwrap())
    };
    assert_eq!(game_aux.port, game_addr.port());
    assert_eq!(listed_blob.game_kind(), GameKind::Myth3);
    assert_eq!(listed_blob.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(listed_blob.foundation_checksum, expected_checksum);
    assert_eq!(listed_blob.game_name, b"M3 Dedicated Test");
    assert_eq!(listed_blob.map_name, b"Synthetic M3 Arena");
    assert_eq!(listed_blob.player_count, 1);

    let mut join_player = PlayerData::new(b"Shiver", b"Wolf", [0; 8]);
    join_player.version = M3_PLAYER_VERSION;
    join_player.build = M3_BUILD_NUMBER;
    join_player.metaserver = 1;
    join_player.metaserver_id = 202;
    let mut joiner_ep = Endpoint::join_as_with_greeting(
        GameKind::Myth3,
        SocketAddr::from((Ipv4Addr::from(game_aux.host_ip), game_aux.port)),
        JoinRequest {
            name: b"Shiver".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        false,
    )
    .unwrap();

    let mut direct_joined = false;
    let mut got_owner = false;
    let join_clock = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(direct_joined && got_owner) {
        assert!(
            Instant::now() < deadline,
            "direct Myth III metaserver joiner timed out"
        );
        let t = join_clock.elapsed().as_millis() as u64;
        for ev in joiner_ep.poll(t) {
            match ev {
                Event::Joined { .. } => direct_joined = true,
                Event::Owner => got_owner = true,
                _ => {}
            }
        }
        step_client(&mut stream, &mut client, &mut now_ms);
        thread::sleep(Duration::from_millis(5));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        step_client(&mut stream, &mut client, &mut now_ms);
        let count = client
            .games()
            .get(&game_id)
            .and_then(|g| g.game_blob().ok())
            .map(|b| b.player_count);
        if count == Some(2) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "metaserver player_count did not update to 2 (got {count:?})"
        );
        thread::sleep(Duration::from_millis(5));
    }

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy_listener.set_nonblocking(true).unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    assert!(metaserver.trigger_proxy_connect(game_id, "127.0.0.1", proxy_port));

    let deadline = Instant::now() + Duration::from_secs(5);
    let nat_stream = loop {
        match proxy_listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "Myth III dedicated server did not dial reverse-connect proxy"
                );
                let t = join_clock.elapsed().as_millis() as u64;
                let _ = joiner_ep.poll(t);
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("proxy accept failed: {e}"),
        }
    };
    let mut nat_conn = Connection::accepted_with_greeting(nat_stream, 0, false).unwrap();
    let mut nat_player = PlayerData::new(b"ProxyPeer", b"Wolf", [0; 8]);
    nat_player.version = M3_PLAYER_VERSION;
    nat_player.build = M3_BUILD_NUMBER;
    nat_player.metaserver = 1;
    nat_player.metaserver_id = 303;
    let mut nat_joiner = Joiner::new_with_greeting(
        GameKind::Myth3,
        JoinRequest {
            name: b"ProxyPeer".to_vec(),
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
    let deadline = Instant::now() + Duration::from_secs(5);
    while !nat_joined {
        assert!(
            Instant::now() < deadline,
            "Myth III reverse-connect peer did not join dedicated server"
        );
        let t = join_clock.elapsed().as_millis() as u64;
        let _ = joiner_ep.poll(t);
        let mut incoming = Vec::new();
        nat_conn.read(&mut incoming);
        if !incoming.is_empty() {
            nat_joiner.receive(&incoming);
        }
        for ev in nat_joiner.poll(t) {
            if matches!(ev, Event::Joined { .. }) {
                nat_joined = true;
            }
        }
        let out = nat_joiner.take_outgoing();
        if !out.is_empty() {
            nat_conn.queue(&out);
            nat_conn.flush();
        }
        step_client(&mut stream, &mut client, &mut now_ms);
        thread::sleep(Duration::from_millis(5));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        step_client(&mut stream, &mut client, &mut now_ms);
        let count = client
            .games()
            .get(&game_id)
            .and_then(|g| g.game_blob().ok())
            .map(|b| b.player_count);
        if count == Some(3) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "metaserver player_count did not update to 3 after reverse-connect (got {count:?})"
        );
        thread::sleep(Duration::from_millis(5));
    }

    joiner_ep.leave();
    drop(nat_conn);

    let hosted = server_thread.join().unwrap();
    assert!(!hosted.timed_out);
    assert!(hosted.refused.is_empty());

    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.games().is_empty() {
        assert!(
            Instant::now() < deadline,
            "Myth III dedicated server did not remove game on close"
        );
        step_client(&mut stream, &mut client, &mut now_ms);
        thread::sleep(Duration::from_millis(5));
    }

    metaserver.shutdown();
    let _ = std::fs::remove_dir_all(&tmp);
}
