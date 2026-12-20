use super::*;
use crate::config::Config;
use crate::game::RoomInviteInfo;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Barrier;
use std::sync::atomic::AtomicU16;

struct FakeTcpBackend {
    signals: Mutex<HashMap<String, Arc<RoomSignal>>>,
}

impl FakeTcpBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            signals: Mutex::new(HashMap::new()),
        })
    }

    fn signal_for(&self, room: &str) -> Option<Arc<RoomSignal>> {
        self.signals.lock().unwrap().get(room).cloned()
    }
}

impl RoomBackend for FakeTcpBackend {
    fn spawn_room(
        &self,
        room: &str,
        bind_addr: SocketAddr,
        signal: Arc<RoomSignal>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let listener = TcpListener::bind(bind_addr)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?.port();
        signal.bound_port.store(bound, Ordering::Release);
        signal.max_players.store(16, Ordering::Release);
        signal.ready.store(true, Ordering::Release);
        self.signals
            .lock()
            .unwrap()
            .insert(room.to_owned(), Arc::clone(&signal));
        let room_name = room.to_owned();
        let handle = std::thread::Builder::new()
            .name(format!("fake-room-{room_name}"))
            .spawn(move || {
                let mut conns = Vec::new();
                while !signal.stop.load(Ordering::Acquire) {
                    if let Ok((s, _)) = listener.accept() {
                        conns.push(s);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                drop(conns);
                drop(listener);
                signal.exited.store(true, Ordering::Release);
            })?;
        Ok(handle)
    }
}

fn free_port_pair() -> (u16, u16) {
    static NEXT_PORT_BASE: AtomicU16 = AtomicU16::new(22000);
    loop {
        let base = NEXT_PORT_BASE.fetch_add(8, Ordering::Relaxed);
        if let (Ok(a), Ok(b)) = (
            TcpListener::bind((Ipv4Addr::LOCALHOST, base)),
            TcpListener::bind((Ipv4Addr::LOCALHOST, base + 1)),
        ) {
            let p0 = a.local_addr().unwrap().port();
            let p1 = b.local_addr().unwrap().port();
            if p1 == p0 + 1 {
                return (p0, p1);
            }
        }
    }
}

fn test_config(max_rooms: usize, port_start: u16, port_end: u16) -> RoomsConfig {
    RoomsConfig {
        enabled: true,
        max_rooms,
        port_start,
        port_end,
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_bind: "127.0.0.1:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 2,
        public_host: None,
    }
}

#[test]
fn validate_room_code_enforces_rules_and_lowercases() {
    assert_eq!(validate_room_code("Dwarves_42").unwrap(), "dwarves_42");
    assert_eq!(validate_room_code("a-1").unwrap(), "a-1");
    assert_eq!(validate_room_code(&"X".repeat(24)).unwrap(), "x".repeat(24));
    for bad in [
        "",
        "ab",
        &"a".repeat(25),
        "../a",
        "a/b",
        "a.b",
        "a%20b",
        "a b",
    ] {
        assert!(matches!(
            validate_room_code(bad),
            Err(RoomError::InvalidCode(_))
        ));
    }
}

#[test]
fn get_or_create_reuses_ports_enforces_full_and_reaps_idle() {
    let (p0, p1) = free_port_pair();
    let backend = FakeTcpBackend::new();
    let mgr = RoomManager::new_without_background_reaper(test_config(2, p0, p1), backend).unwrap();
    let ip1 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1));
    let ip2 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 2));
    let t0 = Instant::now();

    let r1 = mgr.get_or_create_room_at("Alpha_Room", ip1, t0).unwrap();
    assert!(r1.created);
    assert_eq!(r1.room, "alpha_room");
    assert_eq!(r1.port, p0);

    let r1_again = mgr.get_or_create_room_at("alpha_room", ip1, t0).unwrap();
    assert!(!r1_again.created);
    assert_eq!(r1_again.port, p0);

    let r2 = mgr.get_or_create_room_at("bravo", ip1, t0).unwrap();
    assert!(r2.created);
    assert_eq!(r2.port, p1);

    assert!(matches!(
        mgr.get_or_create_room_at("charlie", ip2, t0),
        Err(RoomError::Full { max_rooms: 2 })
    ));

    let t_idle = t0 + Duration::from_secs(121);
    assert_eq!(mgr.reap_idle_rooms_at(t_idle), 2);
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    let r3 = mgr.get_or_create_room_at("charlie", ip2, t_idle).unwrap();
    assert!(r3.created);
    assert_eq!(r3.port, p0);
}

#[test]
fn empty_room_after_players_leave_reaps_at_empty_timeout() {
    let (p0, p1) = free_port_pair();
    let backend = FakeTcpBackend::new();
    let mgr = RoomManager::new_without_background_reaper(test_config(2, p0, p1), backend.clone())
        .unwrap();
    let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
    let t0 = Instant::now();
    let created = mgr.get_or_create_room_at("match1", ip, t0).unwrap();
    let sig = backend.signal_for("match1").unwrap();
    sig.active_players.store(2, Ordering::Release);

    let t1 = t0 + Duration::from_secs(200);
    assert_eq!(
        mgr.reap_idle_rooms_at(t1),
        0,
        "occupied room must stay alive"
    );

    sig.active_players.store(0, Ordering::Release);
    assert_eq!(mgr.reap_idle_rooms_at(t1), 0);
    assert_eq!(mgr.reap_idle_rooms_at(t1 + Duration::from_secs(10)), 0);
    assert_eq!(mgr.reap_idle_rooms_at(t1 + Duration::from_secs(31)), 1);
    let reused = mgr
        .get_or_create_room_at("match2", ip, t1 + Duration::from_secs(31))
        .unwrap();
    assert_eq!(reused.port, created.port);
}

#[test]
fn rate_limits_room_creation_per_ip_only_and_clears_after_window() {
    let (p0, p1) = free_port_pair();
    let mut cfg = test_config(2, p0, p1);
    cfg.create_rate_limit_per_ip = 1;
    let mgr = RoomManager::new_without_background_reaper(cfg, FakeTcpBackend::new()).unwrap();
    let ip1 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
    let ip2 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));
    let t0 = Instant::now();

    let _ = mgr.get_or_create_room_at("one", ip1, t0).unwrap();
    assert!(!mgr.get_or_create_room_at("one", ip1, t0).unwrap().created);
    assert!(matches!(
        mgr.get_or_create_room_at("two", ip1, t0 + Duration::from_secs(10)),
        Err(RoomError::RateLimited {
            retry_after_secs: 50
        })
    ));
    assert!(
        mgr.get_or_create_room_at("two", ip2, t0 + Duration::from_secs(10))
            .is_ok()
    );

    let t_later = t0 + Duration::from_secs(131);
    assert_eq!(mgr.reap_idle_rooms_at(t_later), 2);
    assert!(mgr.get_or_create_room_at("three", ip1, t_later).is_ok());
}

#[test]
fn exited_room_slot_reaps_cleanly_without_port_leak_on_race() {
    struct SelfExitingBackend {
        exit_trigger: Arc<AtomicBool>,
    }

    impl RoomBackend for SelfExitingBackend {
        fn spawn_room(
            &self,
            _room: &str,
            bind_addr: SocketAddr,
            signal: Arc<RoomSignal>,
        ) -> anyhow::Result<JoinHandle<()>> {
            let listener = TcpListener::bind(bind_addr)?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            signal.bound_port.store(port, Ordering::Release);
            signal.max_players.store(16, Ordering::Release);
            signal.ready.store(true, Ordering::Release);
            let trigger = Arc::clone(&self.exit_trigger);
            Ok(std::thread::spawn(move || {
                while !signal.stop.load(Ordering::Acquire) && !trigger.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                drop(listener);
                signal.exited.store(true, Ordering::Release);
            }))
        }
    }

    let (p0, _) = free_port_pair();
    let trigger = Arc::new(AtomicBool::new(false));
    let mut cfg = test_config(1, p0, p0);
    cfg.create_rate_limit_per_ip = 10;
    let mgr = RoomManager::new_without_background_reaper(
        cfg,
        Arc::new(SelfExitingBackend {
            exit_trigger: Arc::clone(&trigger),
        }),
    )
    .unwrap();
    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9));
    let t0 = Instant::now();

    let first = mgr.get_or_create_room_at("phoenix", ip, t0).unwrap();
    assert!(first.created);
    assert_eq!(first.port, p0);

    let hold_guard = mgr.state.lock().unwrap();
    trigger.store(true, Ordering::Release);
    let slot_sig = Arc::clone(&hold_guard.rooms.get("phoenix").unwrap().signal);
    while !slot_sig.exited.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(2));
    }
    trigger.store(false, Ordering::Release);
    drop(hold_guard);

    let mgr_clone = Arc::clone(&mgr);
    let waiter_ready = Arc::new(Barrier::new(2));
    let waiter_ready_bg = Arc::clone(&waiter_ready);
    let guard = mgr.state.lock().unwrap();
    let join_thread = std::thread::spawn(move || {
        waiter_ready_bg.wait();
        mgr_clone
            .get_or_create_room_at("phoenix", ip, t0 + Duration::from_secs(1))
            .unwrap()
    });
    waiter_ready.wait();
    std::thread::sleep(Duration::from_millis(15));
    drop(guard);

    let recreated = join_thread.join().unwrap();
    assert!(recreated.created);
    assert_eq!(recreated.port, p0);
    mgr.shutdown();
}

#[test]
fn concurrent_creations_enforce_per_ip_rate_limit_and_roll_back_on_spawn_error() {
    struct SlowOrFailingBackend {
        fail: AtomicBool,
    }

    impl RoomBackend for SlowOrFailingBackend {
        fn spawn_room(
            &self,
            _room: &str,
            bind_addr: SocketAddr,
            signal: Arc<RoomSignal>,
        ) -> anyhow::Result<JoinHandle<()>> {
            std::thread::sleep(Duration::from_millis(40));
            if self.fail.load(Ordering::Acquire) {
                anyhow::bail!("simulated spawn failure");
            }
            let listener = TcpListener::bind(bind_addr)?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            signal.bound_port.store(port, Ordering::Release);
            signal.max_players.store(16, Ordering::Release);
            signal.ready.store(true, Ordering::Release);
            Ok(std::thread::spawn(move || {
                while !signal.stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                drop(listener);
                signal.exited.store(true, Ordering::Release);
            }))
        }
    }

    let (p0, p1) = free_port_pair();
    let backend = Arc::new(SlowOrFailingBackend {
        fail: AtomicBool::new(true),
    });
    let mut cfg = test_config(2, p0, p1);
    cfg.create_rate_limit_per_ip = 1;
    let mgr = RoomManager::new_without_background_reaper(cfg, backend.clone()).unwrap();
    let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 55));
    let t0 = Instant::now();

    assert!(matches!(
        mgr.get_or_create_room_at("fail1", ip, t0),
        Err(RoomError::WorkerFailed(_))
    ));

    backend.fail.store(false, Ordering::Release);
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for code in ["burst1", "burst2"] {
        let m = Arc::clone(&mgr);
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            m.get_or_create_room_at(code, ip, t0)
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let rate_limited_count = results
        .iter()
        .filter(|r| matches!(r, Err(RoomError::RateLimited { .. })))
        .count();
    assert_eq!(ok_count, 1, "results={results:?}");
    assert_eq!(rate_limited_count, 1, "results={results:?}");
    mgr.shutdown();
}

#[test]
fn control_http_server_routes_create_readonly_head_list_healthz_and_errors() {
    let (p0, p1) = free_port_pair();
    let mut cfg = test_config(2, p0, p1);
    cfg.create_rate_limit_per_ip = 1;
    let mgr = RoomManager::new(cfg, FakeTcpBackend::new()).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_mgr = Arc::clone(&mgr);
    let server_thread = std::thread::spawn(move || {
        let _ = run_control_server(srv_mgr, listener);
    });

    let send = |raw_req: &str| -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(raw_req.as_bytes()).unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).unwrap();
        buf
    };

    let head_missing = send(
        "HEAD /api/rooms/Dwarves42 HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Client-IP: 203.0.113.5\r\n\r\n",
    );
    assert!(
        head_missing.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{head_missing}"
    );
    assert!(head_missing.ends_with("\r\n\r\n"), "{head_missing}");
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    let get_no_create = send(
        "GET /api/rooms/Dwarves42?create=0 HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Client-IP: 203.0.113.5\r\n\r\n",
    );
    assert!(
        get_no_create.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{get_no_create}"
    );
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    let r1 = send(
        "POST /api/rooms/Dwarves42 HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Client-IP: 203.0.113.5\r\n\r\n",
    );
    assert!(r1.starts_with("HTTP/1.1 201 Created\r\n"), "{r1}");
    assert!(r1.contains("X-Room-Loopback: 127.0.0.1\r\n"), "{r1}");
    assert!(r1.contains("\"room\":\"dwarves42\""), "{r1}");
    assert!(r1.contains(&format!("\"port\":{p0}")), "{r1}");
    assert!(r1.contains("\"created\":true"), "{r1}");

    let head_active = send("HEAD /api/rooms/dwarves42 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(
        head_active.starts_with("HTTP/1.1 200 OK\r\n"),
        "{head_active}"
    );
    assert!(head_active.ends_with("\r\n\r\n"), "{head_active}");

    let r1_join = send("GET /api/rooms/dwarves42 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(r1_join.starts_with("HTTP/1.1 200 OK\r\n"), "{r1_join}");
    assert!(r1_join.contains("\"created\":false"), "{r1_join}");

    let bad = send("GET /api/rooms/.. HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(bad.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{bad}");

    let list = send("GET /api/rooms HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(list.starts_with("HTTP/1.1 200 OK\r\n"), "{list}");
    assert!(list.contains("\"active_rooms\":1"), "{list}");

    let health = send("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(health.starts_with("HTTP/1.1 200 OK\r\n"), "{health}");

    mgr.shutdown();
    let _ = TcpStream::connect(addr);
    let _ = server_thread.join();
}

#[test]
fn control_connection_stalled_headers_return_408_request_timeout() {
    let (p0, p1) = free_port_pair();
    let mgr =
        RoomManager::new_without_background_reaper(test_config(2, p0, p1), FakeTcpBackend::new())
            .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_mgr = Arc::clone(&mgr);
    let srv = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        control::handle_control_connection_with_timeout(
            &srv_mgr,
            &mut stream,
            Duration::from_millis(50),
        );
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });

    let mut client = TcpStream::connect(addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(b"GET /api/rooms").unwrap();
    let mut resp = String::new();
    client.read_to_string(&mut resp).unwrap();
    assert!(
        resp.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "{resp}"
    );
    assert!(resp.contains("\"error\":\"timeout\""), "{resp}");
    srv.join().unwrap();
}

#[test]
fn server_room_backend_propagates_room_code_and_public_host_to_invite_info() {
    let base = std::env::temp_dir().join(format!("m2-rooms-invite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let films = base.join("films");

    let with_host = Config::parse(
        &format!(
            "data_dir = {:?}\nfilms_dir = {:?}\n[game]\nmap = \"85gi\"\n[rooms]\nenabled = true\npublic_host = \"play.example.com\"\n",
            base.display(),
            films.display(),
        ),
        std::path::Path::new("/"),
    )
    .unwrap();
    let backend_with_host = ServerRoomBackend::new(with_host, None).unwrap();
    assert_eq!(
        backend_with_host.room_invite_for("dwarves42"),
        RoomInviteInfo {
            room: "dwarves42".to_owned(),
            public_host: Some("play.example.com".to_owned()),
        }
    );

    let without_host = Config::parse(
        &format!(
            "data_dir = {:?}\nfilms_dir = {:?}\n[game]\nmap = \"85gi\"\n[rooms]\nenabled = true\n",
            base.display(),
            films.display(),
        ),
        std::path::Path::new("/"),
    )
    .unwrap();
    let backend_without_host = ServerRoomBackend::new(without_host, None).unwrap();
    assert_eq!(
        backend_without_host.room_invite_for("dwarves42"),
        RoomInviteInfo {
            room: "dwarves42".to_owned(),
            public_host: None,
        }
    );

    let win_base = std::path::Path::new(r"C:\Users\runner\AppData\Local\Temp\m2-rooms");
    let win_films = std::path::Path::new(r"C:\Users\runner\AppData\Local\Temp\m2-rooms\films");
    Config::parse(
        &format!(
            "data_dir = {:?}\nfilms_dir = {:?}\n[game]\nmap = \"85gi\"\n[rooms]\nenabled = true\n",
            win_base.display(),
            win_films.display(),
        ),
        std::path::Path::new("/"),
    )
    .unwrap();

    let _ = std::fs::remove_dir_all(&base);
}
