mod support;

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use mandrake_net::endpoint::{Endpoint, Event, HostMode, HostOptions, Joiner};
use mandrake_net::game_description::{
    GameDescription, GameParameters, PARAMETERS_SIZE, PluginList,
};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::BarrierKind;
use mandrake_net::metaserver::client::{
    ClientPhase, LoginConfig, MetaserverClient, MetaserverEvent,
};
use mandrake_net::metaserver::wire::{ChatPacket, MetaserverGameBlob, MetaserverPlayerData};
use mandrake_server::metaserver::{AccountConfig, MetaserverConfig, MetaserverHandle, RoomConfig};
use mandrake_server::proxy::{self, ProxyConfig};
use mandrake_server::ws::{self, Decoder, Frame};

struct WsMetaClient {
    client: MetaserverClient,
    ws: TcpStream,
    decoder: Decoder,
    proxy_addr: SocketAddr,
    now_ms: u64,
}

impl WsMetaClient {
    fn connect_login(proxy_addr: SocketAddr, login_path: &str, cfg: LoginConfig) -> Self {
        let (ws, early) = proxy::connect_ws(&proxy_addr.to_string(), login_path)
            .expect("connect metaserver login over ws");
        ws.set_nodelay(true).unwrap();
        ws.set_nonblocking(true).unwrap();
        let mut decoder = Decoder::new(false);
        decoder.push(&early);
        let client = MetaserverClient::new(cfg, 0);
        let mut this = Self {
            client,
            ws,
            decoder,
            proxy_addr,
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
        let mid = out.len() / 2;
        for part in [&out[..mid], &out[mid..]] {
            if part.is_empty() {
                continue;
            }
            let frame = ws::encode(ws::OP_BINARY, part, Some([0x13, 0x37, 0x42, 0x99]));
            let mut written = 0;
            let deadline = Instant::now() + Duration::from_secs(3);
            while written < frame.len() {
                match self.ws.write(&frame[written..]) {
                    Ok(0) => break,
                    Ok(n) => written += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "timed out writing ws frame");
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
    }

    fn step(&mut self) -> Vec<MetaserverEvent> {
        let mut buf = [0u8; 8192];
        let mut eof = false;
        loop {
            match self.ws.read(&mut buf) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => self.decoder.push(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    eof = true;
                    break;
                }
            }
        }
        while let Some(frame) = self.decoder.next_frame().unwrap() {
            match frame {
                Frame::Data(data) => self.client.receive(&data),
                Frame::Close(_) => eof = true,
                Frame::Ping(_) | Frame::Pong => {}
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
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let evs = self.step();
            all.extend(evs);
            if pred(&all, &self.client) {
                return all;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for ws metaserver condition; phase={:?}, events={all:?}",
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
        let _target = self
            .client
            .connect_room(room_id, self.now_ms)
            .expect("room_id present in room list");
        let room_path = format!("/metaserver-ws/room/{room_id}");
        let (ws, early) = proxy::connect_ws(&self.proxy_addr.to_string(), &room_path)
            .expect("connect metaserver room over ws");
        ws.set_nodelay(true).unwrap();
        ws.set_nonblocking(true).unwrap();
        let mut decoder = Decoder::new(false);
        decoder.push(&early);
        self.ws = ws;
        self.decoder = decoder;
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

struct TunnelJoiner {
    stream: TcpStream,
    joiner: Joiner,
    eof: bool,
}

impl TunnelJoiner {
    fn connect(tunnel_addr: SocketAddr, name: &[u8]) -> Self {
        let stream = TcpStream::connect(tunnel_addr).expect("connect to local ws tunnel");
        stream.set_nodelay(true).unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut req = support::request(name, b"Team");
        req.player.metaserver = 1;
        req.player.metaserver_id = 202;
        Self {
            stream,
            joiner: Joiner::new_with_greeting(GameKind::Myth2, req, 0, 0, false),
            eof: false,
        }
    }

    fn pump(&mut self, now_ms: u64) -> Vec<Event> {
        let out = self.joiner.take_outgoing();
        if !out.is_empty() {
            let mut written = 0;
            let deadline = Instant::now() + Duration::from_secs(3);
            while written < out.len() {
                match self.stream.write(&out[written..]) {
                    Ok(0) => break,
                    Ok(n) => written += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "timed out writing to tunnel");
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
        let mut buf = [0u8; 16384];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.eof = true;
                    break;
                }
                Ok(n) => self.joiner.receive(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.eof = true;
                    break;
                }
            }
        }
        self.joiner.poll(now_ms)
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

fn login_cfg(addr: SocketAddr, user: &str, pass: &str) -> LoginConfig {
    LoginConfig {
        game_kind: mandrake_net::game_kind::GameKind::Myth2,
        login_host: addr.ip().to_string(),
        login_port: addr.port(),
        login: user.as_bytes().to_vec(),
        password: pass.as_bytes().to_vec(),
        guest: false,
        update_appearance: false,
        player_data: player_data(user.as_bytes(), b"Legion"),
        language: 0,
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

fn assert_ws_status(proxy_addr: SocketAddr, path: &str, expected_status: &str) {
    let err = proxy::connect_ws(&proxy_addr.to_string(), path).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains(expected_status),
        "expected {expected_status} for {path}, got: {msg}"
    );
}

#[test]
fn ws_raw_tcp_metaserver_login_room_chat_and_game_list() {
    let meta = MetaserverHandle::start(MetaserverConfig {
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
                motd: "WS Lobby MOTD".to_string(),
            },
            RoomConfig {
                room_id: 1,
                port: 0,
                room_type: 1,
                flags: 0,
                max_players: 16,
                motd: "WS Ranked MOTD".to_string(),
            },
        ],
        accounts: vec![
            AccountConfig {
                username: "Alric".to_string(),
                password: "sword".to_string(),
                user_id: 101,
                order_id: 7,
                order_name: "The Nine".to_string(),
                caste: 12,
                flags: 1,
                ..AccountConfig::default()
            },
            AccountConfig {
                username: "Shiver".to_string(),
                password: "frost".to_string(),
                user_id: 202,
                order_id: 7,
                order_name: "The Nine".to_string(),
                caste: 8,
                flags: 0,
                ..AccountConfig::default()
            },
        ],
        ..MetaserverConfig::default()
    })
    .expect("start local metaserver");

    let login_addr = meta.login_addr();
    let room0_addr = meta.room_addr(0).expect("room 0 bound");
    let room1_addr = meta.room_addr(1).expect("room 1 bound");

    let proxy_cfg = ProxyConfig::parse(&format!(
        r#"
listen = "127.0.0.1:0"
target = "127.0.0.1:3453"

[metaserver]
login = "{login_addr}"

[metaserver.rooms]
0 = "{room0_addr}"
1 = "{room1_addr}"
"#
    ))
    .unwrap();
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    thread::spawn(move || proxy::run(proxy_cfg, proxy_listener));

    assert_ws_status(proxy_addr, "/metaserver-ws/room/99", "404");
    assert_ws_status(proxy_addr, "/metaserver-ws/game?target=1.2.3.4:5678", "404");

    let mut alric = WsMetaClient::connect_login(
        proxy_addr,
        "/metaserver-ws/login",
        login_cfg(login_addr, "Alric", "sword"),
    );
    let alric_login_evs = alric.complete_login();
    assert_eq!(alric.client.user_id(), Some(101));
    assert!(
        alric_login_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::RoomList(rooms) if rooms.len() == 2))
    );

    let alric_room_evs = alric.enter_room(0);
    assert!(
        alric_room_evs
            .iter()
            .any(|e| matches!(e, MetaserverEvent::Motd(m) if m == b"WS Lobby MOTD"))
    );

    let mut shiver = WsMetaClient::connect_login(
        proxy_addr,
        "/metaserver-ws/login",
        login_cfg(login_addr, "Shiver", "frost"),
    );
    shiver.complete_login();
    assert_eq!(shiver.client.user_id(), Some(202));
    shiver.enter_room(0);

    let chat = ChatPacket::new(
        [0; 4],
        0,
        101,
        0,
        b"Alric".to_vec(),
        b"Hello over WebSocket!".to_vec(),
    );
    assert!(alric.client.send_room_chat(&chat, alric.now_ms));
    alric.flush_outgoing();

    let shiver_chat_evs = shiver.wait_for(|evs, _| {
        evs.iter().any(
            |e| matches!(e, MetaserverEvent::RoomChat(c) if c.message == b"Hello over WebSocket!"),
        )
    });
    assert!(shiver_chat_evs.iter().any(|e| matches!(
        e,
        MetaserverEvent::RoomChat(c) if c.sender_id == 101 && c.message == b"Hello over WebSocket!"
    )));

    let desc = sample_game_description(b"WS Bridge Match", b"Willow Creek");
    let blob = MetaserverGameBlob::from_game_description(&desc, 0);
    assert!(alric.client.add_game(3453, 0, &blob, alric.now_ms));
    alric.flush_outgoing();

    shiver.wait_for(|_, c| !c.games().is_empty());
    let game_entry = shiver.client.games().values().next().unwrap();
    let game_blob = game_entry.game_blob().unwrap();
    assert_eq!(game_entry.aux.port, 3453);
    assert_eq!(game_blob.game_name, b"WS Bridge Match");
    assert_eq!(game_blob.map_name, b"Willow Creek");

    meta.shutdown();
}

#[test]
fn ws_game_no_greeting_join_host_mode_metaserver_over_tunnel() {
    let description = mandrake_session::net::host_description(
        &mandrake_session::Text(b"MetaHost".to_vec()),
        &mandrake_session::Text(Vec::new()),
        0,
    );
    let options = HostOptions {
        player: support::request(b"MetaHost", b"Team"),
        password: Vec::new(),
        description,
    };
    let mut host = Endpoint::host_at_with_mode(
        (Ipv4Addr::LOCALHOST, 0).into(),
        options,
        HostMode::METASERVER,
        0,
    )
    .expect("start HostMode::METASERVER");
    let game_target = host.listen_addr().unwrap();

    let proxy_cfg = ProxyConfig::parse(&format!(
        r#"
listen = "127.0.0.1:0"
target = "127.0.0.1:3453"

[metaserver.games]
"{game_target}" = "{game_target}"
"meta-lobby" = "{game_target}"
"#
    ))
    .unwrap();
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    thread::spawn(move || proxy::run(proxy_cfg, proxy_listener));

    assert_ws_status(proxy_addr, "/metaserver-ws/game?target=1.2.3.4:5678", "404");
    assert_ws_status(proxy_addr, "/metaserver-ws/game/unlisted", "404");

    let tunnel_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let tunnel_addr = tunnel_listener.local_addr().unwrap();
    let ws_url = format!("ws://{proxy_addr}/metaserver-ws/game?target={game_target}");
    thread::spawn(move || {
        let _ = proxy::tunnel(tunnel_listener, &ws_url, true);
    });

    let mut client = TunnelJoiner::connect(tunnel_addr, b"WebMeta");
    let mut now_ms = 0u64;
    let step = |host: &mut Endpoint,
                client: &mut TunnelJoiner,
                now_ms: &mut u64,
                until: &dyn Fn(&Event) -> bool| {
        for _ in 0..1000 {
            *now_ms += 5;
            host.poll(*now_ms);
            if client.pump(*now_ms).iter().any(until) {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    };

    assert!(step(&mut host, &mut client, &mut now_ms, &|e| {
        matches!(e, Event::Description(_))
    }));
    assert_eq!(client.joiner.local_id(), Some(1));
    assert_eq!(client.joiner.host_udp_port(), None);

    let mut learned_pong = false;
    for _ in 0..400 {
        now_ms += 50;
        host.poll(now_ms);
        client.pump(now_ms);
        if host
            .as_host_mut()
            .unwrap()
            .take_round_trips()
            .iter()
            .any(|(id, _, _, _)| *id == 1)
        {
            learned_pong = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(learned_pong, "joiner should answer initial ping");

    let mut proxy_answered_ping = false;
    for _ in 0..400 {
        now_ms += 50;
        host.poll(now_ms);
        if host
            .as_host_mut()
            .unwrap()
            .take_round_trips()
            .iter()
            .any(|(id, _, _, _)| *id == 1)
        {
            proxy_answered_ping = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        proxy_answered_ping,
        "proxy must answer GameNoGreeting pings while joiner is paused"
    );

    assert!(client.joiner.set_ready(true));
    let h = host.as_host_mut().unwrap();
    h.start(42);
    h.begin_barrier(BarrierKind::Start);
    assert!(step(&mut host, &mut client, &mut now_ms, &|e| {
        matches!(e, Event::BeginSync { .. })
    }));
    assert!(client.joiner.loaded());
    assert!(host.joiner_mut().loaded());
    assert!(step(&mut host, &mut client, &mut now_ms, &|e| {
        matches!(e, Event::AllSynced { .. })
    }));
    assert!(client.joiner.send_command(16, vec![1, 2, 3]));
    assert!(step(&mut host, &mut client, &mut now_ms, &|e| {
        matches!(
            e,
            Event::Commands { commands, .. } if commands.iter().any(|c| c.kind == 16 && c.player == 1)
        )
    }));

    let (mut named_ws, _) =
        proxy::connect_ws(&proxy_addr.to_string(), "/metaserver-ws/game/meta-lobby").unwrap();
    let _ = named_ws.write_all(&ws::encode(
        ws::OP_CLOSE,
        &ws::close_payload(ws::CLOSE_NORMAL),
        Some([9, 8, 7, 6]),
    ));
    drop(named_ws);

    host.leave();
    let t0 = Instant::now();
    while !client.eof && t0.elapsed() < Duration::from_secs(5) {
        now_ms += 10;
        client.pump(now_ms);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        client.eof,
        "host leaving should close the tunneled GameNoGreeting session"
    );
}
