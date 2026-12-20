use super::session::{configure_session_sockets, connect_addrs, run_session_with_timeouts};
use super::*;
use crate::http::read_head_within;
use crate::ws::{self, Decoder, Frame};
use mandrake_net::wire::{Body, Message, TO_HOST};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn config(target: &str) -> ProxyConfig {
    ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"{target}\"\n[targets]\nother = \"10.1.2.3:3453\"\n"
    ))
    .unwrap()
}

#[test]
fn a_head_must_arrive_whole_within_the_limit() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = l.local_addr().unwrap();
    let trickle = std::thread::spawn(move || {
        let mut c = TcpStream::connect(a).unwrap();
        let head = format!("GET / HTTP/1.1\r\nHost: x\r\nX-Pad: {}\r\n", "p".repeat(75));
        for b in head.as_bytes() {
            if c.write_all(&[*b]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });
    let (mut s, _) = l.accept().unwrap();
    let t0 = Instant::now();
    let e = read_head_within(&mut s, Duration::from_millis(300)).unwrap_err();
    assert!(t0.elapsed() < Duration::from_millis(2500), "{e:#}");
    let e = format!("{e:#}");
    assert!(
        [
            "no whole head",
            "timed out",
            "temporarily unavailable",
            "period of time",
            "10060",
        ]
        .iter()
        .any(|w| e.contains(w)),
        "{e}"
    );
    drop(s);
    trickle.join().unwrap();
    let sender = std::thread::spawn(move || {
        let mut c = TcpStream::connect(a).unwrap();
        c.write_all(b"GET / HTTP/1.1\r\n\r\nrest").unwrap();
        std::thread::sleep(Duration::from_millis(100));
    });
    let (mut s, _) = l.accept().unwrap();
    let (head, rest) = read_head_within(&mut s, Duration::from_secs(5)).unwrap();
    assert_eq!(&head[..], b"GET / HTTP/1.1\r\n\r\n");
    assert!(b"rest".starts_with(&rest), "{rest:?}");
    sender.join().unwrap();
}

#[test]
fn targets_come_from_the_config_only() {
    let c = config("127.0.0.1:3453");
    assert_eq!(c.route("/myth2-ws"), Some("127.0.0.1:3453"));
    assert_eq!(c.route("/"), Some("127.0.0.1:3453"));
    assert_eq!(c.route("/myth2-ws/other"), Some("10.1.2.3:3453"));
    assert_eq!(c.route("/myth2-ws?game=other"), Some("10.1.2.3:3453"));
    assert_eq!(c.route("/?game=other&x=1"), Some("10.1.2.3:3453"));
    for bad in [
        "/myth2-ws/none",
        "/myth2-ws?game=8.8.8.8:3453",
        "/myth2-ws/other/x",
        "/myth2-wsx",
        "/x",
        "/myth2-ws/",
    ] {
        assert_eq!(c.route(bad), None, "{bad}");
    }
    assert!(ProxyConfig::parse("nope = 1").is_err());
}

#[test]
fn the_handshake_answers_with_the_accept_key() {
    let c = config("127.0.0.1:3453");
    let head = b"GET /myth2-ws HTTP/1.1\r\nHost: x\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: myth2, other\r\n\r\n";
    let req = parse_request(&head[..head.len() - 4]).unwrap();
    let Answer::Upgrade {
        target,
        mode,
        response,
    } = answer(&c, &req, 0)
    else {
        panic!("no upgrade");
    };
    assert_eq!(target, "127.0.0.1:3453");
    assert_eq!(mode, RouteMode::GameGreeting);
    let r = String::from_utf8(response).unwrap();
    assert!(r.starts_with("HTTP/1.1 101 "), "{r}");
    assert!(r.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
    assert!(r.contains("Sec-WebSocket-Protocol: myth2\r\n"));
    let status = |a: Answer| match a {
        Answer::Plain(r) => String::from_utf8(r[9..12].to_vec()).unwrap(),
        Answer::Upgrade { .. } => "101".into(),
        Answer::Site { reply, .. } => reply.status().to_string(),
        Answer::RoomPlugin { .. } => "room-plugin".into(),
    };
    assert_eq!(status(answer(&c, &req, 64)), "503");
    let mut no_key = req.clone();
    no_key.headers.retain(|(n, _)| n != "sec-websocket-key");
    assert_eq!(status(answer(&c, &no_key, 0)), "400");
    let mut elsewhere = req.clone();
    elsewhere.path = "/myth2-ws/8.8.8.8".into();
    assert_eq!(status(answer(&c, &elsewhere, 0)), "404");
    let plain_get = parse_request(b"GET /myth2-ws HTTP/1.1\r\nHost: x").unwrap();
    assert_eq!(status(answer(&c, &plain_get, 0)), "426");
    let health = parse_request(b"GET /healthz HTTP/1.1").unwrap();
    assert_eq!(status(answer(&c, &health, 3)), "200");
}

#[test]
fn the_site_and_the_websocket_share_the_port() {
    let base = std::env::temp_dir().join(format!("m2-proxy-site-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("web")).unwrap();
    std::fs::create_dir_all(base.join("game/tags")).unwrap();
    std::fs::write(base.join("web/index.html"), "<p>myth</p>").unwrap();
    std::fs::write(base.join("game/tags/small install"), "abc").unwrap();
    let mut c = config("127.0.0.1:3453");
    c.site = ProxyConfig::parse(&format!(
        "web_root = '{0}/web'\ngame_dir = '{0}/game'\n",
        base.display()
    ))
    .unwrap()
    .site;
    let get = |path: &str, extra: &str| {
        parse_request(format!("GET {path} HTTP/1.1\r\nHost: x{extra}").as_bytes()).unwrap()
    };
    assert!(matches!(answer(&c, &get("/", ""), 0), Answer::Site { .. }));
    let up = "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13";
    assert!(matches!(
        answer(&c, &get("/", up), 0),
        Answer::Upgrade { .. }
    ));
    assert!(matches!(
        answer(&c, &get("/myth2-ws", ""), 0),
        Answer::Plain(_)
    ));
    let mut head = get("/", "");
    head.method = "HEAD".into();
    assert!(matches!(
        answer(&c, &head, 0),
        Answer::Site {
            head_only: true,
            ..
        }
    ));

    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = l.local_addr().unwrap();
    std::thread::spawn(move || run(c, l));
    let fetch = |path: &str| {
        let mut s = TcpStream::connect(a).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };
    let page = fetch("/");
    assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
    assert!(page.ends_with("\r\n\r\n<p>myth</p>"), "{page}");
    let list = fetch("/game/list");
    assert!(
        list.contains("[{\"path\":\"tags/small install\",\"size\":3,"),
        "{list}"
    );
    let tags = fetch("/game/tags/small%20install");
    assert!(tags.ends_with("\r\n\r\nabc"), "{tags}");
    std::fs::remove_dir_all(base).unwrap();
}

fn proxy(target: SocketAddr) -> SocketAddr {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = l.local_addr().unwrap();
    std::thread::spawn(move || run(config(&target.to_string()), l));
    a
}

fn read_frame(s: &mut TcpStream, d: &mut Decoder) -> Frame {
    let mut b = [0u8; 4096];
    loop {
        if let Some(f) = d.next_frame().unwrap() {
            return f;
        }
        let n = s.read(&mut b).unwrap();
        assert!(n > 0, "EOF");
        d.push(&b[..n]);
    }
}

#[test]
fn bytes_pass_unchanged_but_the_greeting_ping_close_and_the_cap() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = proxy(up.local_addr().unwrap());
    let (mut ws, early) = connect_ws(&p.to_string(), "/myth2-ws").unwrap();
    assert!(early.is_empty());
    let (mut host, _) = up.accept().unwrap();
    host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let key = Some([0x11, 0x22, 0x33, 0x44]);
    ws.write_all(&ws::encode(ws::OP_BINARY, &[0xff], key))
        .unwrap();
    ws.write_all(&ws::encode(ws::OP_BINARY, &[0xee, 1, 2, 3], key))
        .unwrap();
    let mut got = [0u8; 5];
    host.read_exact(&mut got).unwrap();
    let port = u16::from_be_bytes([got[0], got[1]]);
    assert_ne!(port, 0xffee, "the greeting is replaced");
    assert_ne!(port, 0);
    assert_eq!(&got[2..], &[1, 2, 3]);
    assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_err());
    host.write_all(&[0xff, 0xee, 9, 9]).unwrap();
    let mut d = Decoder::new(false);
    assert_eq!(
        read_frame(&mut ws, &mut d),
        Frame::Data(vec![0xff, 0xee, 9, 9])
    );
    ws.write_all(&ws::encode(ws::OP_PING, b"x", key)).unwrap();
    assert_eq!(read_frame(&mut ws, &mut d), Frame::Pong);
    ws.write_all(&ws::encode(ws::OP_CLOSE, &ws::close_payload(1000), key))
        .unwrap();
    assert_eq!(read_frame(&mut ws, &mut d), Frame::Close(Some(1000)));
    let mut rest = Vec::new();
    host.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());

    let (mut ws, _) = connect_ws(&p.to_string(), "/").unwrap();
    let (host, _) = up.accept().unwrap();
    drop(host);
    let mut d = Decoder::new(false);
    assert_eq!(read_frame(&mut ws, &mut d), Frame::Close(Some(1000)));

    let (mut ws, _) = connect_ws(&p.to_string(), "/").unwrap();
    let (_host, _) = up.accept().unwrap();
    ws.write_all(&ws::encode(ws::OP_BINARY, b"ab", None))
        .unwrap();
    let mut d = Decoder::new(false);
    assert_eq!(read_frame(&mut ws, &mut d), Frame::Close(Some(1002)));

    let (ws, _) = connect_ws(&p.to_string(), "/").unwrap();
    let (mut host, _) = up.accept().unwrap();
    host.set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let chunk = vec![7u8; 65536];
    let mut sent = 0usize;
    while let Ok(n) = host.write(&chunk) {
        sent += n;
        assert!(sent < 64 << 20, "never closed");
    }
    assert!(sent > BUFFER_CAP, "{sent} bytes");
    let mut b = [0u8; 16];
    assert!(
        match host.read(&mut b) {
            Ok(0) => true,
            Err(e) => matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ),
            Ok(_) => false,
        },
        "the proxy closed the host's side"
    );
    drop(ws);
}

#[test]
fn the_proxy_answers_the_hosts_pings_for_the_page() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = proxy(up.local_addr().unwrap());
    let (mut ws, _) = connect_ws(&p.to_string(), "/myth2-ws").unwrap();
    let (mut host, _) = up.accept().unwrap();
    host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let key = Some([1, 2, 3, 4]);
    let enc = |to: u8, from: u8, body: Body| Message::new(to, from, body).encode().unwrap();
    let ping = |ticks: u32| {
        enc(
            0xff,
            0,
            Body::Ping {
                sdl_ticks: ticks,
                latencies: vec![0; 8],
            },
        )
    };
    let pong = |ticks: u32| enc(TO_HOST, 3, Body::Pong { sdl_ticks: ticks });
    let chat = enc(TO_HOST, 3, Body::ServerCommand(7));
    let mut ws2 = ws.try_clone().unwrap();
    let mut d = Decoder::new(false);
    let mut to_page = |host: &mut TcpStream, bytes: &[u8], seen: &[u8]| {
        host.write_all(bytes).unwrap();
        let mut got = Vec::new();
        while got.len() < seen.len() {
            match read_frame(&mut ws, &mut d) {
                Frame::Data(b) => got.extend(b),
                f => panic!("{f:?}"),
            }
        }
        assert_eq!(got, seen);
    };
    ws2.write_all(&ws::encode(ws::OP_BINARY, &[0, 0], key))
        .unwrap();
    let mut got = [0u8; 2];
    host.read_exact(&mut got).unwrap();
    to_page(&mut host, &[0x0d, 0x7d], &[0x0d, 0x7d]);
    to_page(&mut host, &ping(100), &ping(100));
    ws2.write_all(&ws::encode(ws::OP_BINARY, &pong(100), key))
        .unwrap();
    let mut got = vec![0u8; pong(100).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(100));
    to_page(&mut host, &ping(200), &ping(200));
    let mut got = vec![0u8; pong(200).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(200));
    let mut late = pong(200);
    late.extend_from_slice(&chat[..3]);
    ws2.write_all(&ws::encode(ws::OP_BINARY, &late, key))
        .unwrap();
    ws2.write_all(&ws::encode(ws::OP_BINARY, &chat[3..], key))
        .unwrap();
    let mut got = vec![0u8; chat.len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, chat);
    let third = ping(300);
    host.write_all(&third[..5]).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    to_page(&mut host, &third[5..], &third);
    let mut got = vec![0u8; pong(300).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(300));
    ws2.write_all(&ws::encode(ws::OP_BINARY, &pong(300), key))
        .unwrap();
    ws2.write_all(&ws::encode(ws::OP_CLOSE, &ws::close_payload(1000), key))
        .unwrap();
    let mut rest = Vec::new();
    host.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "{rest:?}");
}

#[test]
fn root_path_routes_named_targets_and_head_omits_plain_body() {
    let c = ProxyConfig::parse(
        "path = \"/\"\ntarget = \"127.0.0.1:3453\"\n[targets]\nother = \"10.1.2.3:3453\"\n",
    )
    .unwrap();
    assert_eq!(c.route("/"), Some("127.0.0.1:3453"));
    assert_eq!(c.route("/other"), Some("10.1.2.3:3453"));
    assert_eq!(c.route("/?game=other"), Some("10.1.2.3:3453"));
    for bad in ["/none", "/other/x", "//other", "/other?game=other"] {
        assert_eq!(c.route(bad), None, "{bad}");
    }

    for path in ["/healthz", "/none", "/"] {
        let req = parse_request(format!("HEAD {path} HTTP/1.1\r\nHost: x").as_bytes()).unwrap();
        let Answer::Plain(resp) = answer(&c, &req, 0) else {
            panic!("expected Plain for HEAD {path}");
        };
        let text = String::from_utf8(resp).unwrap();
        assert!(
            text.ends_with("\r\n\r\n"),
            "HEAD {path} sent body: {text:?}"
        );
        assert!(text.contains("Content-Length: "), "{text:?}");
    }
}

#[test]
fn session_cap_is_enforced_with_slot_and_released_on_close() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let target = up.local_addr().unwrap();
    let cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"{target}\"\nmax_sessions = 1\n"
    ))
    .unwrap();
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let (ws1, _) = connect_ws(&addr.to_string(), "/myth2-ws").unwrap();
    let (host1, _) = up.accept().unwrap();
    let err = connect_ws(&addr.to_string(), "/myth2-ws").unwrap_err();
    assert!(format!("{err:#}").contains("503"), "{err:#}");

    drop(ws1);
    drop(host1);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect_ws(&addr.to_string(), "/myth2-ws") {
            Ok((ws2, _)) => {
                drop(ws2);
                break;
            }
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("slot not released after close: {e:#}"),
        }
    }
}

#[test]
fn stalled_page_stops_proxy_pongs_and_resumes_when_page_pongs() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = proxy(up.local_addr().unwrap());
    let (mut ws, _) = connect_ws(&p.to_string(), "/myth2-ws").unwrap();
    let (mut host, _) = up.accept().unwrap();
    host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let key = Some([1, 2, 3, 4]);
    let enc = |to: u8, from: u8, body: Body| Message::new(to, from, body).encode().unwrap();
    let ping = |ticks: u32| {
        enc(
            0xff,
            0,
            Body::Ping {
                sdl_ticks: ticks,
                latencies: vec![0; 8],
            },
        )
    };
    let pong = |ticks: u32| enc(TO_HOST, 3, Body::Pong { sdl_ticks: ticks });
    let mut ws2 = ws.try_clone().unwrap();
    let mut d = Decoder::new(false);

    ws2.write_all(&ws::encode(ws::OP_BINARY, &[0, 0], key))
        .unwrap();
    let mut got = [0u8; 2];
    host.read_exact(&mut got).unwrap();
    host.write_all(&[0x0d, 0x7d]).unwrap();
    let _ = read_frame(&mut ws, &mut d);

    let p0 = ping(1);
    host.write_all(&p0).unwrap();
    let mut seen = Vec::new();
    while seen.len() < p0.len() {
        if let Frame::Data(b) = read_frame(&mut ws, &mut d) {
            seen.extend(b);
        }
    }
    ws2.write_all(&ws::encode(ws::OP_BINARY, &pong(1), key))
        .unwrap();
    let mut buf = vec![0u8; pong(1).len()];
    host.read_exact(&mut buf).unwrap();
    assert_eq!(buf, pong(1));

    for i in 0..ANSWERED_KEPT as u32 {
        let tick = 100 + i;
        host.write_all(&ping(tick)).unwrap();
        let mut got = vec![0u8; pong(tick).len()];
        host.read_exact(&mut got).unwrap();
        assert_eq!(got, pong(tick));
    }
    let stalled_tick = 100 + ANSWERED_KEPT as u32;
    host.write_all(&ping(stalled_tick)).unwrap();
    host.set_read_timeout(Some(Duration::from_millis(150)))
        .unwrap();
    let mut extra = [0u8; 32];
    assert!(
        host.read(&mut extra).is_err(),
        "proxy should stop answering pings once ANSWERED_KEPT go unanswered by the page"
    );

    host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ws2.write_all(&ws::encode(ws::OP_BINARY, &pong(100), key))
        .unwrap();
    let marker = enc(TO_HOST, 3, Body::ServerCommand(9));
    ws2.write_all(&ws::encode(ws::OP_BINARY, &marker, key))
        .unwrap();
    let mut got = vec![0u8; marker.len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, marker);

    let resumed_tick = stalled_tick + 1;
    host.write_all(&ping(resumed_tick)).unwrap();
    let mut got = vec![0u8; pong(resumed_tick).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(resumed_tick));
}

#[test]
fn connection_cap_rejects_excess_without_spawning_and_releases_on_close() {
    let cfg = ProxyConfig::parse(
        "listen = \"127.0.0.1:0\"\ntarget = \"127.0.0.1:3453\"\nmax_connections = 2\n",
    )
    .unwrap();
    assert_eq!(cfg.max_connections, 2);
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let c1 = TcpStream::connect(addr).unwrap();
    let c2 = TcpStream::connect(addr).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_503 = false;
    while Instant::now() < deadline {
        let mut c3 = TcpStream::connect(addr).unwrap();
        c3.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut resp = String::new();
        let _ = c3.read_to_string(&mut resp);
        if resp.starts_with("HTTP/1.1 503 ") {
            saw_503 = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        saw_503,
        "3rd connection must get 503 when max_connections=2"
    );

    drop(c1);
    let mut recovered = false;
    while Instant::now() < deadline {
        let mut c4 = TcpStream::connect(addr).unwrap();
        c4.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = c4.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n");
        let mut resp = String::new();
        let _ = c4.read_to_string(&mut resp);
        if resp.starts_with("HTTP/1.1 200 ") {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(recovered, "slot must be released when idle peer closes");
    drop(c2);
}

#[test]
fn file_transfer_cap_limits_concurrent_reply_file_and_allows_head() {
    let base = std::env::temp_dir().join(format!("m2-proxy-filecap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("game/tags")).unwrap();
    let file = std::fs::File::create(base.join("game/tags/big")).unwrap();
    file.set_len(64 * 1024 * 1024).unwrap();
    drop(file);

    let cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"127.0.0.1:3453\"\ngame_dir = '{}/game'\nmax_file_transfers = 1\n",
        base.display()
    ))
    .unwrap();
    assert_eq!(cfg.max_file_transfers, 1);
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let mut slow = TcpStream::connect(addr).unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    slow.write_all(b"GET /game/tags/big HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut slow_head = [0u8; 17];
    slow.read_exact(&mut slow_head).unwrap();
    assert_eq!(&slow_head, b"HTTP/1.1 200 OK\r\n");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_503 = false;
    while Instant::now() < deadline {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(b"GET /game/tags/big HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut head = [0u8; 256];
        let n = s.read(&mut head).unwrap_or(0);
        let text = String::from_utf8_lossy(&head[..n]);
        if text.starts_with("HTTP/1.1 503 ") {
            assert!(text.contains("Retry-After: 5"), "{text}");
            saw_503 = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        saw_503,
        "concurrent Reply::File beyond max_file_transfers=1 must return 503"
    );

    let mut head_req = TcpStream::connect(addr).unwrap();
    head_req
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    head_req
        .write_all(b"HEAD /game/tags/big HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut head_resp = String::new();
    head_req.read_to_string(&mut head_resp).unwrap();
    assert!(head_resp.starts_with("HTTP/1.1 200 OK\r\n"), "{head_resp}");

    drop(slow);
    let release_deadline = Instant::now() + Duration::from_secs(5);
    let mut got_200 = false;
    while Instant::now() < release_deadline {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(b"GET /game/tags/big HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut head = [0u8; 64];
        let n = s.read(&mut head).unwrap_or(0);
        if head[..n].starts_with(b"HTTP/1.1 200 OK\r\n") {
            got_200 = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(got_200, "Reply::File slot must release once transfer ends");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn user_agent_log_suffix_only_on_landing_and_beacon_paths() {
    let make_req = |method: &str, path: &str, ua: Option<&str>| Request {
        method: method.to_string(),
        path: path.to_string(),
        headers: ua
            .map(|v| vec![("user-agent".to_string(), v.to_string())])
            .unwrap_or_default(),
    };

    let sample = "Mozilla/5.0 (X11; Linux x86_64) Chrome/131.0.0.0";
    for path in [
        "/",
        "/?game=tfl",
        "/index.html",
        "/launch?preset=retro-modern&name=Alric",
        "/needs?reason=no-webgpu",
        "/launch-error?stage=start",
    ] {
        let suffix = user_agent_log_suffix(&make_req("GET", path, Some(sample)));
        assert_eq!(suffix, format!(" ua=\"{sample}\""), "path={path}");
    }

    for path in [
        "/client.js",
        "/game/tags/small%20install",
        "/favicon.ico",
        "/healthz",
    ] {
        let suffix = user_agent_log_suffix(&make_req("GET", path, Some(sample)));
        assert_eq!(suffix, "", "path={path}");
    }
}

#[test]
fn user_agent_log_suffix_sanitizes_and_truncates() {
    let make_req = |ua: Option<&str>| Request {
        method: "POST".to_string(),
        path: "/launch?preset=modernretro&name=Alric".to_string(),
        headers: ua
            .map(|v| vec![("user-agent".to_string(), v.to_string())])
            .unwrap_or_default(),
    };

    assert_eq!(user_agent_log_suffix(&make_req(None)), " ua=\"-\"");
    assert_eq!(user_agent_log_suffix(&make_req(Some(""))), " ua=\"-\"");
    assert_eq!(
        user_agent_log_suffix(&make_req(Some("  \r\n\t\x1b  "))),
        " ua=\"-\""
    );

    let dirty = "Mozilla/5.0\r\nInjected\x1b[31m\x00  \"Quoted\"   Browser\u{0085}End";
    assert_eq!(
        user_agent_log_suffix(&make_req(Some(dirty))),
        " ua=\"Mozilla/5.0Injected[31m 'Quoted' BrowserEnd\""
    );

    let long_ascii = "a".repeat(250);
    assert_eq!(
        user_agent_log_suffix(&make_req(Some(&long_ascii))),
        format!(" ua=\"{}\"", "a".repeat(200))
    );

    let long_unicode = "é".repeat(205);
    assert_eq!(
        user_agent_log_suffix(&make_req(Some(&long_unicode))),
        format!(" ua=\"{}\"", "é".repeat(200))
    );
}

fn ws_upgrade_request(path: &str) -> Request {
    parse_request(
        format!(
            "GET {path} HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13"
        )
        .as_bytes(),
    )
    .unwrap()
}

fn answer_status(a: Answer) -> String {
    match a {
        Answer::Plain(r) => String::from_utf8(r[9..12].to_vec()).unwrap(),
        Answer::Upgrade { .. } => "101".into(),
        Answer::Site { reply, .. } => reply.status().to_string(),
        Answer::RoomPlugin { .. } => "room-plugin".into(),
    }
}

#[test]
fn metaserver_disabled_by_default_returns_404() {
    let c = config("127.0.0.1:3453");
    assert!(c.metaserver.is_none());
    for path in [
        "/metaserver-ws",
        "/metaserver-ws/login",
        "/metaserver-ws/room/0",
        "/metaserver-ws/game/default",
        "/metaserver-ws/game?target=127.0.0.1:3453",
    ] {
        assert_eq!(c.route_with_mode(path), None, "{path}");
        assert_eq!(
            answer_status(answer(&c, &ws_upgrade_request(path), 0)),
            "404",
            "{path}"
        );
    }
}

#[test]
fn metaserver_routes_enforce_allowlist_and_reject_traversal_and_malformed_queries() {
    let c = ProxyConfig::parse(
        r#"
listen = "127.0.0.1:0"
target = "127.0.0.1:3453"

[metaserver]
login = "127.0.0.1:6321"

[metaserver.rooms]
0 = "127.0.0.1:6335"
1 = "127.0.0.1:6336"

[metaserver.games]
"127.0.0.1:3453" = "127.0.0.1:3453"
ffa = "127.0.0.1:3454"
"#,
    )
    .unwrap();

    assert_eq!(
        c.route_with_mode("/myth2-ws"),
        Some(("127.0.0.1:3453", RouteMode::GameGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/login"),
        Some(("127.0.0.1:6321", RouteMode::RawTcp))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/room/0"),
        Some(("127.0.0.1:6335", RouteMode::RawTcp))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/room/1"),
        Some(("127.0.0.1:6336", RouteMode::RawTcp))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game/ffa"),
        Some(("127.0.0.1:3454", RouteMode::GameNoGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game/127.0.0.1:3453"),
        Some(("127.0.0.1:3453", RouteMode::GameNoGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game/127.0.0.1%3A3453"),
        Some(("127.0.0.1:3453", RouteMode::GameNoGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game?target=127.0.0.1:3453"),
        Some(("127.0.0.1:3453", RouteMode::GameNoGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game?target=127.0.0.1%3A3453"),
        Some(("127.0.0.1:3453", RouteMode::GameNoGreeting))
    );
    assert_eq!(
        c.route_with_mode("/metaserver-ws/game?target=ffa"),
        Some(("127.0.0.1:3454", RouteMode::GameNoGreeting))
    );

    let Answer::Upgrade { target, mode, .. } =
        answer(&c, &ws_upgrade_request("/metaserver-ws/login"), 0)
    else {
        panic!("expected upgrade for login");
    };
    assert_eq!(target, "127.0.0.1:6321");
    assert_eq!(mode, RouteMode::RawTcp);

    let Answer::Upgrade { target, mode, .. } = answer(
        &c,
        &ws_upgrade_request("/metaserver-ws/game?target=127.0.0.1:3453"),
        0,
    ) else {
        panic!("expected upgrade for metaserver game");
    };
    assert_eq!(target, "127.0.0.1:3453");
    assert_eq!(mode, RouteMode::GameNoGreeting);

    for bad in [
        "/metaserver-ws",
        "/metaserver-ws/",
        "/metaserver-ws/login/",
        "/metaserver-ws/login/extra",
        "/metaserver-ws/login?target=127.0.0.1:6321",
        "/metaserver-ws/room",
        "/metaserver-ws/room/",
        "/metaserver-ws/room/99",
        "/metaserver-ws/room/0/extra",
        "/metaserver-ws/room/0?x=1",
        "/metaserver-ws/room/..",
        "/metaserver-ws/room/%2e%2e",
        "/metaserver-ws/room/..%2flogin",
        "/metaserver-ws/room/0/../1",
        "/metaserver-ws/game",
        "/metaserver-ws/game/",
        "/metaserver-ws/game?",
        "/metaserver-ws/game?target=",
        "/metaserver-ws/game?target",
        "/metaserver-ws/game?foo=bar",
        "/metaserver-ws/game?target=1.2.3.4:5678",
        "/metaserver-ws/game?target=127.0.0.1:3453&target=1.2.3.4:5678",
        "/metaserver-ws/game?target=127.0.0.1:3453&",
        "/metaserver-ws/game?target=127.0.0.1:3453&bare",
        "/metaserver-ws/game?target=%ZZ",
        "/metaserver-ws/game?target=%2",
        "/metaserver-ws/game?target=..",
        "/metaserver-ws/game?target=..%2Fetc",
        "/metaserver-ws/game/1.2.3.4:5678",
        "/metaserver-ws/game/..",
        "/metaserver-ws/game/%2e%2e",
        "/metaserver-ws/game/ffa/extra",
        "/metaserver-ws/game/ffa?target=127.0.0.1:3453",
        "/metaserver-ws/../myth2-ws",
        "/metaserver-ws/unknown",
    ] {
        assert_eq!(c.route_with_mode(bad), None, "{bad}");
        assert_eq!(
            answer_status(answer(&c, &ws_upgrade_request(bad), 0)),
            "404",
            "{bad}"
        );
    }

    let custom = ProxyConfig::parse(
        r#"
path = "/"
target = "127.0.0.1:3453"
[targets]
ms = "10.0.0.1:3453"
[metaserver]
path = "/ms"
[metaserver.rooms]
0 = "127.0.0.1:6335"
"#,
    )
    .unwrap();
    assert_eq!(custom.route_with_mode("/ms"), None);
    assert_eq!(custom.route_with_mode("/ms/login"), None);
    assert_eq!(
        custom.route_with_mode("/ms/room/0"),
        Some(("127.0.0.1:6335", RouteMode::RawTcp))
    );
    assert_eq!(custom.route_with_mode("/metaserver-ws/room/0"), None);
    assert_eq!(
        custom.route_with_mode("/"),
        Some(("127.0.0.1:3453", RouteMode::GameGreeting))
    );

    for invalid_toml in [
        "metaserver = 42",
        "[metaserver]\nunknown = \"x\"",
        "[metaserver]\npath = \"/\"",
        "[metaserver]\npath = \"/myth2-ws\"",
        "[metaserver]\npath = \"/healthz\"",
        "[metaserver]\npath = \"/metaserver-ws/\"",
        "[metaserver]\npath = \"/metaserver-ws/../x\"",
        "[metaserver]\nlogin = \"\"",
        "[metaserver.rooms]\n\"..\" = \"127.0.0.1:6335\"",
        "[metaserver.rooms]\n\"0/1\" = \"127.0.0.1:6335\"",
        "[metaserver.rooms]\n0 = \"\"",
        "[metaserver.games]\n\"..\" = \"127.0.0.1:3453\"",
        "[metaserver.games]\n\"a/b\" = \"127.0.0.1:3453\"",
        "[metaserver.games]\n\"a\" = \"\"",
    ] {
        assert!(
            ProxyConfig::parse(invalid_toml).is_err(),
            "should reject: {invalid_toml}"
        );
    }
}

#[test]
fn raw_tcp_mode_passes_bytes_unchanged_without_greeting_rewrite() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let up_addr = up.local_addr().unwrap();
    let cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"127.0.0.1:3453\"\n[metaserver]\nlogin = \"{up_addr}\"\n"
    ))
    .unwrap();
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let (mut ws, early) = connect_ws(&p.to_string(), "/metaserver-ws/login").unwrap();
    assert!(early.is_empty());
    let (mut server, _) = up.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    let key = Some([0x55, 0x66, 0x77, 0x88]);
    let client_payload = [0xDE, 0xAD, 0x00, 0xCB, 0x01, 0x02, 0x03, 0x04];
    ws.write_all(&ws::encode(ws::OP_BINARY, &client_payload[..1], key))
        .unwrap();
    ws.write_all(&ws::encode(ws::OP_BINARY, &client_payload[1..], key))
        .unwrap();
    let mut got = [0u8; 8];
    server.read_exact(&mut got).unwrap();
    assert_eq!(got, client_payload);

    let server_payload = [0xDE, 0xAD, 0xFF, 0xFF, 0xAA, 0xBB];
    server.write_all(&server_payload).unwrap();
    let mut d = Decoder::new(false);
    assert_eq!(
        read_frame(&mut ws, &mut d),
        Frame::Data(server_payload.to_vec())
    );

    ws.write_all(&ws::encode(ws::OP_CLOSE, &ws::close_payload(1000), key))
        .unwrap();
    assert_eq!(read_frame(&mut ws, &mut d), Frame::Close(Some(1000)));
    let mut rest = Vec::new();
    server.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}

#[test]
fn game_no_greeting_mode_answers_pings_without_greeting_rewrite() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let up_addr = up.local_addr().unwrap();
    let cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"127.0.0.1:3453\"\n[metaserver.games]\n\"meta\" = \"{up_addr}\"\n"
    ))
    .unwrap();
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let (mut ws, _) = connect_ws(&p.to_string(), "/metaserver-ws/game?target=meta").unwrap();
    let (mut host, _) = up.accept().unwrap();
    host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let key = Some([1, 2, 3, 4]);
    let enc = |to: u8, from: u8, body: Body| Message::new(to, from, body).encode().unwrap();
    let ping = |ticks: u32| {
        enc(
            0xff,
            0,
            Body::Ping {
                sdl_ticks: ticks,
                latencies: vec![0; 8],
            },
        )
    };
    let pong = |ticks: u32| enc(TO_HOST, 4, Body::Pong { sdl_ticks: ticks });
    let cmd = enc(TO_HOST, 4, Body::ServerCommand(11));
    let mut ws2 = ws.try_clone().unwrap();
    let mut d = Decoder::new(false);

    let mut to_page = |host: &mut TcpStream, bytes: &[u8]| {
        host.write_all(bytes).unwrap();
        let mut got = Vec::new();
        while got.len() < bytes.len() {
            match read_frame(&mut ws, &mut d) {
                Frame::Data(b) => got.extend(b),
                f => panic!("{f:?}"),
            }
        }
        assert_eq!(got, bytes);
    };

    ws2.write_all(&ws::encode(ws::OP_BINARY, &cmd, key))
        .unwrap();
    let mut first = vec![0u8; cmd.len()];
    host.read_exact(&mut first).unwrap();
    assert_eq!(first, cmd);

    to_page(&mut host, &ping(100));
    ws2.write_all(&ws::encode(ws::OP_BINARY, &pong(100), key))
        .unwrap();
    let mut got = vec![0u8; pong(100).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(100));

    to_page(&mut host, &ping(200));
    let mut got = vec![0u8; pong(200).len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, pong(200));

    let mut late = pong(200);
    late.extend_from_slice(&cmd[..3]);
    ws2.write_all(&ws::encode(ws::OP_BINARY, &late, key))
        .unwrap();
    ws2.write_all(&ws::encode(ws::OP_BINARY, &cmd[3..], key))
        .unwrap();
    let mut got = vec![0u8; cmd.len()];
    host.read_exact(&mut got).unwrap();
    assert_eq!(got, cmd);

    ws2.write_all(&ws::encode(ws::OP_CLOSE, &ws::close_payload(1000), key))
        .unwrap();
    let mut rest = Vec::new();
    host.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "{rest:?}");
}

#[test]
fn metaserver_sessions_share_proxy_session_cap() {
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let target = up.local_addr().unwrap();
    let cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"{target}\"\nmax_sessions = 1\n[metaserver]\nlogin = \"{target}\"\n"
    ))
    .unwrap();
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || run(cfg, l));

    let (ws1, _) = connect_ws(&addr.to_string(), "/metaserver-ws/login").unwrap();
    let (host1, _) = up.accept().unwrap();

    let err_meta = connect_ws(&addr.to_string(), "/metaserver-ws/login").unwrap_err();
    assert!(format!("{err_meta:#}").contains("503"), "{err_meta:#}");
    let err_game = connect_ws(&addr.to_string(), "/myth2-ws").unwrap_err();
    assert!(format!("{err_game:#}").contains("503"), "{err_game:#}");

    drop(ws1);
    drop(host1);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect_ws(&addr.to_string(), "/metaserver-ws/login") {
            Ok((ws2, _)) => {
                drop(ws2);
                break;
            }
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("slot not released after metaserver close: {e:#}"),
        }
    }
}

#[test]
fn parse_request_rejects_bare_cr_lf_nul_and_invalid_request_lines() {
    let bad_heads: &[&[u8]] = &[
        b"GET / HTTP/1.1\nHost: x\r\n\r\n",
        b"GET / HTTP/1.1\r\nX-Forwarded-For: 1.2.3.4\nFAKE LOG\r\n\r\n",
        b"GET / HTTP/1.1\r\nX-Forwarded-For: 1.2.3.4\rFAKE\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: a\0b\r\n\r\n",
        b"GET /a\0b HTTP/1.1\r\nHost: x\r\n\r\n",
        b"GET / HTTP/1.1 EXTRA\r\nHost: x\r\n\r\n",
        b"GET  HTTP/1.1\r\nHost: x\r\n\r\n",
        b"GET / HTTP/1.1bad\r\nHost: x\r\n\r\n",
        b"BAD METHOD / HTTP/1.1\r\nHost: x\r\n\r\n",
        b"GET / HTTP/1.1\r\nBad Header: val\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: x\r\n\r\nSmuggled: y\r\n\r\n",
    ];
    for raw in bad_heads {
        assert!(
            parse_request(raw).is_err(),
            "expected parse_request error for {:?}",
            String::from_utf8_lossy(raw)
        );
    }

    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = proxy(up.local_addr().unwrap());
    let mut s = TcpStream::connect(p).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nX-Forwarded-For: 1.2.3.4\nInjected\r\n\r\n")
        .unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    assert!(resp.starts_with("HTTP/1.1 400 "), "{resp:?}");
}

#[test]
fn answer_rejects_head_websocket_upgrade_and_invalid_subprotocols() {
    let c = config("127.0.0.1:3453");
    let mut head_upgrade = ws_upgrade_request("/myth2-ws");
    head_upgrade.method = "HEAD".to_string();
    assert_eq!(answer_status(answer(&c, &head_upgrade, 0)), "405");

    for bad_proto in [
        "",
        "   ",
        "myth2, ",
        "myth2\r\nSet-Cookie: a=1",
        "bad proto",
        "myth2;evil=1",
        "myth2/1",
        "myth2:1",
        "caf\u{00e9}",
    ] {
        let mut req = ws_upgrade_request("/myth2-ws");
        req.headers
            .push(("sec-websocket-protocol".to_string(), bad_proto.to_string()));
        assert_eq!(
            answer_status(answer(&c, &req, 0)),
            "400",
            "bad_proto={bad_proto:?}"
        );
    }

    let mut good = ws_upgrade_request("/myth2-ws");
    good.headers.push((
        "sec-websocket-protocol".to_string(),
        "myth2-v1.0, binary_proto".to_string(),
    ));
    let Answer::Upgrade { response, .. } = answer(&c, &good, 0) else {
        panic!("expected 101 for valid RFC 7230 tchar protocol");
    };
    let text = String::from_utf8(response).unwrap();
    assert!(text.contains("Sec-WebSocket-Protocol: myth2-v1.0\r\n"));
}

#[test]
fn log_sanitization_strips_control_chars_parens_and_caps_length() {
    assert_eq!(sanitize_forwarded_for(None), "-");
    assert_eq!(
        sanitize_forwarded_for(Some("203.0.113.5, 198.51.100.1")),
        "203.0.113.5, 198.51.100.1"
    );
    let spoof = "1.2.3.4): POST /launch?name=evil -> \nINFO mandrake_session::net_game: player 1 \"x\" joined";
    let cleaned = sanitize_forwarded_for(Some(spoof));
    assert!(!cleaned.contains('\n'));
    assert!(!cleaned.contains('\r'));
    assert!(!cleaned.contains(')'));
    assert!(!cleaned.contains('('));

    let dirty_path = "/launch?a=1\r\n\x1b[31m\x00\u{2028}injected";
    let cleaned_path = sanitize_log_field(dirty_path, MAX_PATH_LOG_CHARS);
    assert!(!cleaned_path.contains(['\r', '\n', '\x1b', '\0', '\u{2028}']));

    let long_path = format!("/{}", "x".repeat(400));
    assert_eq!(
        sanitize_log_field(&long_path, MAX_PATH_LOG_CHARS)
            .chars()
            .count(),
        MAX_PATH_LOG_CHARS
    );
}

#[test]
fn connect_addrs_tries_subsequent_addresses_within_shared_deadline() {
    let dead = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);

    let live = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let live_addr = live.local_addr().unwrap();

    let stream = connect_addrs(&[dead_addr, live_addr], Duration::from_secs(10)).unwrap();
    assert_eq!(stream.peer_addr().unwrap(), live_addr);
}

#[test]
fn raw_tcp_session_sets_timeouts_and_closes_when_idle() {
    let ws_l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let tcp_l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();

    let _ws_peer = TcpStream::connect(ws_l.local_addr().unwrap()).unwrap();
    let (ws_srv, _) = ws_l.accept().unwrap();
    let _tcp_peer = TcpStream::connect(tcp_l.local_addr().unwrap()).unwrap();
    let (tcp_srv, _) = tcp_l.accept().unwrap();

    configure_session_sockets(
        &ws_srv,
        &tcp_srv,
        Some(Duration::from_millis(120)),
        SESSION_WRITE_TIMEOUT,
    );
    assert_eq!(ws_srv.write_timeout().unwrap(), Some(SESSION_WRITE_TIMEOUT));
    assert_eq!(
        tcp_srv.write_timeout().unwrap(),
        Some(SESSION_WRITE_TIMEOUT)
    );
    assert_eq!(
        ws_srv.read_timeout().unwrap(),
        Some(Duration::from_millis(120))
    );
    assert_eq!(
        tcp_srv.read_timeout().unwrap(),
        Some(Duration::from_millis(120))
    );
    ws_srv.set_read_timeout(None).unwrap();
    ws_srv.set_write_timeout(None).unwrap();
    tcp_srv.set_read_timeout(None).unwrap();
    tcp_srv.set_write_timeout(None).unwrap();

    let t0 = Instant::now();
    let stats = run_session_with_timeouts(
        ws_srv,
        tcp_srv,
        Side::Server(ServerMode::RawTcp),
        Vec::new(),
        Some(Duration::from_millis(120)),
        SESSION_WRITE_TIMEOUT,
    );
    assert!(t0.elapsed() < Duration::from_secs(3));
    let why = stats.why.lock().unwrap();
    let why = why
        .as_deref()
        .expect("idle session should record a close reason");
    assert!(
        why.contains("read:"),
        "expected idle read timeout reason, got: {why}"
    );
}

#[test]
fn proxy_config_serve_m3_maps_defaults_false_and_parses_bool() {
    let def = ProxyConfig::parse("").expect("default proxy config");
    assert!(!def.site.serve_m3_maps);

    let on = ProxyConfig::parse(
        "experimental_m3_maps = true\nm3_maps_dir = \"/data/m3_maps\"\nserve_m3_maps = true\n",
    )
    .expect("opt-in proxy config");
    assert!(on.site.experimental_m3_maps);
    assert!(on.site.serve_m3_maps);
    assert_eq!(
        on.site.m3_maps_dir.as_deref(),
        Some(Path::new("/data/m3_maps"))
    );

    assert!(ProxyConfig::parse("serve_m3_maps = \"yes\"\n").is_err());
}

#[test]
fn rooms_control_url_enforces_loopback_and_parses_public_host() {
    let cfg = ProxyConfig::parse(
        "rooms_control_url = \"http://127.0.0.1:3452\"\npublic_host = \"Play.Example.COM:8443\"\n",
    )
    .unwrap();
    assert_eq!(
        cfg.rooms_control_url.as_deref(),
        Some("http://127.0.0.1:3452")
    );
    assert_eq!(cfg.public_host.as_deref(), Some("play.example.com:8443"));

    for bad in [
        "https://127.0.0.1:3452",
        "http://10.0.0.5:3452",
        "http://example.com:3452",
        "http://127.0.0.1:3452/extra",
        "http://user@127.0.0.1:3452",
    ] {
        assert!(
            ProxyConfig::parse(&format!("rooms_control_url = {bad:?}\n")).is_err(),
            "{bad}"
        );
    }
}

struct TestEchoBackend(&'static [u8]);

impl crate::rooms::RoomBackend for TestEchoBackend {
    fn spawn_room(
        &self,
        _room: &str,
        bind_addr: SocketAddr,
        signal: Arc<crate::game::RoomSignal>,
    ) -> anyhow::Result<std::thread::JoinHandle<()>> {
        let listener = TcpListener::bind(bind_addr)?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        signal.bound_port.store(port, Ordering::Release);
        signal.max_players.store(16, Ordering::Release);
        signal.ready.store(true, Ordering::Release);
        let payload = self.0;
        Ok(std::thread::spawn(move || {
            while !signal.stop.load(Ordering::Acquire) {
                if let Ok((mut s, _)) = listener.accept() {
                    let _ = s.write_all(payload);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            signal.exited.store(true, Ordering::Release);
        }))
    }
}

fn read_first_ws_payload(proxy_addr: SocketAddr, path: &str) -> Vec<u8> {
    let (mut ws, early) = connect_ws(&proxy_addr.to_string(), path).unwrap();
    let mut dec = Decoder::new(false);
    dec.push(&early);
    let mut frame_buf = [0u8; 256];
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(Some(Frame::Data(d))) = dec.next_frame() {
            return d;
        }
        if let Ok(n) = ws.read(&mut frame_buf)
            && n > 0
        {
            dec.push(&frame_buf[..n]);
        }
    }
    panic!("timed out waiting for WebSocket payload on {path}");
}

#[test]
fn room_api_join_page_and_ws_upgrade_route_strictly_to_loopback() {
    use crate::config::RoomsConfig;
    use crate::rooms::{RoomManager, run_control_server};
    use std::sync::atomic::AtomicU16;

    static BASE: AtomicU16 = AtomicU16::new(26000);
    let p0 = BASE.fetch_add(4, Ordering::Relaxed);
    let rooms_cfg = RoomsConfig {
        enabled: true,
        max_rooms: 1,
        port_start: p0,
        port_end: p0,
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_bind: "127.0.0.1:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 5,
        public_host: None,
    };
    let mgr = RoomManager::new(rooms_cfg, Arc::new(TestEchoBackend(b"ROOM_OK"))).unwrap();
    let ctrl_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ctrl_addr = ctrl_listener.local_addr().unwrap();
    let ctrl_mgr = Arc::clone(&mgr);
    let _ctrl = std::thread::spawn(move || {
        let _ = run_control_server(ctrl_mgr, ctrl_listener);
    });

    let mut proxy_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\nrooms_control_url = \"http://{ctrl_addr}\"\npublic_host = \"play.example.com\"\n"
    ))
    .unwrap();
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let cfg_clone = proxy_cfg.clone();
    std::thread::spawn(move || {
        let _ = run(cfg_clone, proxy_listener);
    });

    let mut head_conn = TcpStream::connect(proxy_addr).unwrap();
    head_conn
        .write_all(b"HEAD /join/Dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut head_resp = String::new();
    head_conn.read_to_string(&mut head_resp).unwrap();
    assert!(
        head_resp.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{head_resp}"
    );
    assert!(head_resp.ends_with("\r\n\r\n"), "{head_resp}");
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    let mut head_api_missing = TcpStream::connect(proxy_addr).unwrap();
    head_api_missing
        .write_all(b"HEAD /api/rooms/Dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut head_api_missing_resp = String::new();
    head_api_missing
        .read_to_string(&mut head_api_missing_resp)
        .unwrap();
    assert!(
        head_api_missing_resp.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{head_api_missing_resp}"
    );
    assert!(
        head_api_missing_resp.ends_with("\r\n\r\n"),
        "{head_api_missing_resp}"
    );
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    // 1. Public API GET /api/rooms/Dwarves42 creates room and returns ws_path + deep_link.
    let mut api = TcpStream::connect(proxy_addr).unwrap();
    api.write_all(b"GET /api/rooms/Dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut api_resp = String::new();
    api.read_to_string(&mut api_resp).unwrap();
    assert!(
        api_resp.starts_with("HTTP/1.1 201 Created\r\n"),
        "{api_resp}"
    );
    assert!(api_resp.contains("\"room\":\"dwarves42\""), "{api_resp}");
    assert!(
        api_resp.contains("\"ws_path\":\"/myth2-ws?room=dwarves42\""),
        "{api_resp}"
    );
    assert!(
        api_resp.contains("\"deep_link\":\"mandrake://join/play.example.com/dwarves42\""),
        "{api_resp}"
    );

    // 2. /join/dwarves42 renders landing page with noindex, browser & desktop buttons + TCP fallback.
    let mut join = TcpStream::connect(proxy_addr).unwrap();
    join.write_all(b"GET /join/dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut join_resp = String::new();
    join.read_to_string(&mut join_resp).unwrap();
    assert!(join_resp.starts_with("HTTP/1.1 200 OK\r\n"), "{join_resp}");
    assert!(
        join_resp.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"),
        "{join_resp}"
    );
    assert!(
        join_resp.contains("Play in Browser (WebGPU)"),
        "{join_resp}"
    );
    assert!(join_resp.contains("/?room=dwarves42"), "{join_resp}");
    assert!(
        join_resp.contains("mandrake://join/play.example.com/dwarves42"),
        "{join_resp}"
    );
    assert!(
        join_resp.contains(&format!("play.example.com:{p0}")),
        "{join_resp}"
    );

    // HEAD on active room returns 200 OK without body.
    let mut head_ok = TcpStream::connect(proxy_addr).unwrap();
    head_ok
        .write_all(b"HEAD /join/dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut head_ok_resp = String::new();
    head_ok.read_to_string(&mut head_ok_resp).unwrap();
    assert!(
        head_ok_resp.starts_with("HTTP/1.1 200 OK\r\n"),
        "{head_ok_resp}"
    );
    assert!(head_ok_resp.ends_with("\r\n\r\n"), "{head_ok_resp}");

    let mut head_api_ok = TcpStream::connect(proxy_addr).unwrap();
    head_api_ok
        .write_all(b"HEAD /api/rooms/dwarves42 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut head_api_ok_resp = String::new();
    head_api_ok.read_to_string(&mut head_api_ok_resp).unwrap();
    assert!(
        head_api_ok_resp.starts_with("HTTP/1.1 200 OK\r\n"),
        "{head_api_ok_resp}"
    );
    assert!(head_api_ok_resp.ends_with("\r\n\r\n"), "{head_api_ok_resp}");

    // 3. Another room when full -> 503 Server Full HTML on /join/other99.
    let mut full = TcpStream::connect(proxy_addr).unwrap();
    full.write_all(b"GET /join/other99 HTTP/1.1\r\nHost: play.example.com\r\n\r\n")
        .unwrap();
    let mut full_resp = String::new();
    full.read_to_string(&mut full_resp).unwrap();
    assert!(
        full_resp.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{full_resp}"
    );
    assert!(full_resp.contains("Server Full"), "{full_resp}");

    // 4. WebSocket /myth2-ws?room=dwarves42 routes strictly to 127.0.0.1:<assigned_port>.
    let req = parse_request(
        b"GET /myth2-ws?room=dwarves42 HTTP/1.1\r\nHost: play.example.com\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13",
    )
    .unwrap();
    match answer_with_client(&proxy_cfg, &req, 0, IpAddr::V4(Ipv4Addr::LOCALHOST)) {
        Answer::Upgrade { target, .. } => assert_eq!(target, format!("127.0.0.1:{p0}")),
        other => panic!("expected upgrade, got {other:?}"),
    }

    assert_eq!(
        read_first_ws_payload(proxy_addr, "/myth2-ws?room=dwarves42"),
        b"ROOM_OK"
    );
    assert_eq!(
        read_first_ws_payload(proxy_addr, "/?room=dwarves42"),
        b"ROOM_OK"
    );

    let custom_path_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\npath = \"/ws\"\nrooms_control_url = \"http://{ctrl_addr}\"\n"
    ))
    .unwrap();
    for ws_path in [
        "/ws?room=dwarves42",
        "/?room=dwarves42",
        "/myth2-ws?room=dwarves42",
    ] {
        match answer_with_client(
            &custom_path_cfg,
            &ws_upgrade_request(ws_path),
            0,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ) {
            Answer::Upgrade { target, .. } => {
                assert_eq!(target, format!("127.0.0.1:{p0}"), "{ws_path}");
            }
            other => panic!("expected upgrade for {ws_path}, got {other:?}"),
        }
    }

    // 5. Public listing /api/rooms is disabled (404) so active slugs are not enumerable.
    proxy_cfg.public_host = None;
    let list_req = parse_request(b"GET /api/rooms HTTP/1.1\r\nHost: x").unwrap();
    assert_eq!(answer_status(answer(&proxy_cfg, &list_req, 0)), "404");

    mgr.shutdown();
}

#[test]
fn multi_room_proxy_serves_active_custom_plugins_and_refuses_unlisted_or_disabled() {
    use crate::config::RoomsConfig;
    use crate::game::{RoomPluginRef, RoomSignal};
    use crate::rooms::{RoomBackend, RoomManager, RoomPluginsConfig, run_control_server};
    use crate::site::SiteConfig;
    use std::sync::atomic::AtomicU16;

    struct PluginRoomBackend {
        active_checksum: u32,
        active_name: String,
    }

    impl RoomBackend for PluginRoomBackend {
        fn spawn_room(
            &self,
            _room: &str,
            bind_addr: SocketAddr,
            signal: Arc<RoomSignal>,
        ) -> anyhow::Result<std::thread::JoinHandle<()>> {
            let listener = TcpListener::bind(bind_addr)?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            signal.bound_port.store(port, Ordering::Release);
            signal.max_players.store(16, Ordering::Release);
            *signal.active_plugins.lock().unwrap() = vec![RoomPluginRef {
                name: self.active_name.clone(),
                checksum: self.active_checksum,
            }];
            signal.ready.store(true, Ordering::Release);
            Ok(std::thread::spawn(move || {
                while !signal.stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                signal.exited.store(true, Ordering::Release);
            }))
        }
    }

    let dir = std::env::temp_dir().join(format!("m2-room-plugins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let write_plug = |name: &str, cksum: u32, body: &[u8]| {
        let mut buf = vec![0u8; 128];
        buf[0..2].copy_from_slice(&1i16.to_be_bytes());
        buf[0x68..0x6c].copy_from_slice(&cksum.to_be_bytes());
        buf[124..128].copy_from_slice(b"mth2");
        buf.extend_from_slice(body);
        std::fs::write(dir.join(name), buf).unwrap();
    };
    write_plug("Active Arena", 0xabcd_1234, b"active-plugin-bytes");
    write_plug("Unlisted Plug", 0x9876_5432, b"unlisted-bytes");
    write_plug("Patch 1.5", 0xa45c_5dba, b"stock-patch");

    static BASE: AtomicU16 = AtomicU16::new(27000);
    let p0 = BASE.fetch_add(4, Ordering::Relaxed);
    let rooms_cfg = RoomsConfig {
        enabled: true,
        max_rooms: 1,
        port_start: p0,
        port_end: p0,
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_bind: "127.0.0.1:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 5,
        public_host: None,
    };
    let plugins_cfg = RoomPluginsConfig {
        allow_downloads: true,
        max_download_bytes: 1 << 20,
        site: SiteConfig {
            downloads_dir: Some(dir.clone()),
            allow_downloads: Some(true),
            max_download_bytes: Some(1 << 20),
            ..SiteConfig::default()
        },
    };
    let mgr = RoomManager::new_with_plugins(
        rooms_cfg,
        Arc::new(PluginRoomBackend {
            active_checksum: 0xabcd_1234,
            active_name: "Active Arena".to_owned(),
        }),
        plugins_cfg,
    )
    .unwrap();
    let ctrl_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ctrl_addr = ctrl_listener.local_addr().unwrap();
    let ctrl_mgr = Arc::clone(&mgr);
    std::thread::spawn(move || {
        let _ = run_control_server(ctrl_mgr, ctrl_listener);
    });

    // Setting downloads_dir on the proxy itself must NOT bypass RoomManager::active_third_party_plugin.
    let proxy_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\nrooms_control_url = \"http://{ctrl_addr}\"\ndownloads_dir = {:?}\n[plugins]\nallow_downloads = true\n",
        dir.display()
    ))
    .unwrap();
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let cfg_clone = proxy_cfg.clone();
    std::thread::spawn(move || {
        let _ = run(cfg_clone, proxy_listener);
    });

    let http_get = |path: &str, range: Option<&str>| -> Vec<u8> {
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        let rng = range.map_or_else(String::new, |r| format!("Range: {r}\r\n"));
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{rng}\r\n").as_bytes())
            .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        out
    };

    // Before room exists, even a plugin sitting in downloads_dir isn't served.
    let before = String::from_utf8_lossy(&http_get("/api/plugins/abcd1234", None)).into_owned();
    assert!(before.starts_with("HTTP/1.1 404 "), "{before}");
    let inactive_before =
        String::from_utf8_lossy(&http_get("/plugins/98765432", None)).into_owned();
    assert!(
        inactive_before.starts_with("HTTP/1.1 404 "),
        "{inactive_before}"
    );

    // Create room so Active Arena is active.
    let create = String::from_utf8_lossy(&http_get("/api/rooms/arena1", None)).into_owned();
    assert!(create.starts_with("HTTP/1.1 201 "), "{create}");

    // Both /plugins/<hex> and /api/plugins/<hex> serve the active custom plugin cleanly.
    let got_a = http_get("/plugins/abcd1234", None);
    let got_b = http_get("/api/plugins/abcd1234", None);
    assert!(got_a.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(got_b.starts_with(b"HTTP/1.1 200 OK\r\n"));
    let split_a = got_a.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert!(got_a[split_a..].ends_with(b"active-plugin-bytes"));

    let ranged = http_get("/api/plugins/abcd1234", Some("bytes=128-133"));
    assert!(ranged.starts_with(b"HTTP/1.1 206 Partial Content\r\n"));
    let split_r = ranged.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert_eq!(&ranged[split_r..], b"active");

    // Unlisted plugin (even though present in downloads_dir!) and stock/patch archive are blocked (404).
    let unlisted = String::from_utf8_lossy(&http_get("/api/plugins/98765432", None)).into_owned();
    assert!(unlisted.starts_with("HTTP/1.1 404 "), "{unlisted}");
    let unlisted_direct =
        String::from_utf8_lossy(&http_get("/plugins/98765432", None)).into_owned();
    assert!(
        unlisted_direct.starts_with("HTTP/1.1 404 "),
        "{unlisted_direct}"
    );
    let stock = String::from_utf8_lossy(&http_get("/plugins/a45c5dba", None)).into_owned();
    assert!(stock.starts_with("HTTP/1.1 404 "), "{stock}");
    let malformed = String::from_utf8_lossy(&http_get("/api/plugins/..%2fbad", None)).into_owned();
    assert!(malformed.starts_with("HTTP/1.1 404 "), "{malformed}");

    // Proxy default (allow_downloads omitted -> None) AND allow_downloads = false both block serving cleanly.
    let default_disabled_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\nrooms_control_url = \"http://{ctrl_addr}\"\ndownloads_dir = {:?}\n",
        dir.display()
    ))
    .unwrap();
    let req = parse_request(b"GET /api/plugins/abcd1234 HTTP/1.1\r\nHost: 127.0.0.1").unwrap();
    assert_eq!(answer_status(answer(&default_disabled_cfg, &req, 0)), "404");

    let disabled_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\nrooms_control_url = \"http://{ctrl_addr}\"\n[plugins]\nallow_downloads = false\n"
    ))
    .unwrap();
    assert_eq!(answer_status(answer(&disabled_cfg, &req, 0)), "404");

    mgr.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trusted_proxies_parse_rightmost_xff_and_preserve_forwarded_host_for_external_clients() {
    use crate::config::RoomsConfig;
    use crate::rooms::{RoomManager, run_control_server};
    use std::sync::atomic::AtomicU16;

    let cfg = ProxyConfig::parse(
        "trusted_proxies = [\"loopback\", \"172.16.0.0/12\", \"2001:db8::/32\"]\n",
    )
    .unwrap();

    // Untrusted direct peer ignores spoofed X-Forwarded-For and X-Real-IP.
    let untrusted_peer = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99));
    assert_eq!(
        cfg.resolve_client_ip(
            Some(untrusted_peer),
            Some("1.2.3.4, 203.0.113.5"),
            Some("1.2.3.4"),
        ),
        untrusted_peer
    );

    // Trusted Docker bridge gateway (172.17.0.1) takes rightmost non-trusted IP, ignoring leftmost spoof.
    let docker_gw = IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1));
    assert_eq!(
        cfg.resolve_client_ip(
            Some(docker_gw),
            Some("1.2.3.4, 203.0.113.42, 172.18.0.2"),
            Some("1.2.3.4"),
        ),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42))
    );

    // Malformed rightmost token stops scan rather than falling back to spoofed leftmost token.
    assert_eq!(
        cfg.resolve_client_ip(Some(docker_gw), Some("1.2.3.4, not-an-ip"), None),
        docker_gw
    );

    // External user arriving via trusted proxy gets X-Forwarded-Host and X-Forwarded-Proto honored.
    static BASE: AtomicU16 = AtomicU16::new(27500);
    let p0 = BASE.fetch_add(4, Ordering::Relaxed);
    let rooms_cfg = RoomsConfig {
        enabled: true,
        max_rooms: 2,
        port_start: p0,
        port_end: p0 + 1,
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_bind: "127.0.0.1:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 1,
        public_host: None,
    };
    let mgr = RoomManager::new(rooms_cfg, Arc::new(TestEchoBackend(b"OK"))).unwrap();
    let ctrl_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ctrl_addr = ctrl_listener.local_addr().unwrap();
    let ctrl_mgr = Arc::clone(&mgr);
    std::thread::spawn(move || {
        let _ = run_control_server(ctrl_mgr, ctrl_listener);
    });

    let proxy_cfg = ProxyConfig::parse(&format!(
        "rooms_control_url = \"http://{ctrl_addr}\"\ntrusted_proxies = [\"loopback\", \"172.16.0.0/12\"]\n"
    ))
    .unwrap();

    let req = parse_request(
        b"POST /api/rooms/fwdroom HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nX-Forwarded-For: 1.1.1.1, 203.0.113.77\r\nX-Forwarded-Host: myth.example.org\r\nX-Forwarded-Proto: https",
    )
    .unwrap();
    let Answer::Plain(resp) = answer_with_peer(&proxy_cfg, &req, 0, Some(docker_gw)) else {
        panic!("expected plain JSON response");
    };
    let body = String::from_utf8(resp).unwrap();
    assert!(body.starts_with("HTTP/1.1 201 Created\r\n"), "{body}");
    assert!(
        body.contains("\"invite_url\":\"https://myth.example.org/join/fwdroom\""),
        "{body}"
    );
    assert!(
        body.contains("\"deep_link\":\"mandrake://join/myth.example.org/fwdroom\""),
        "{body}"
    );

    // Spoofing a different leftmost X-Forwarded-For from the SAME real client IP (203.0.113.77)
    // still hits the 1-per-IP rate limit because the rightmost non-trusted IP is used!
    let spoofed_second = parse_request(
        b"POST /api/rooms/fwdroom2 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nX-Forwarded-For: 8.8.8.8, 203.0.113.77\r\nX-Forwarded-Host: myth.example.org\r\nX-Forwarded-Proto: https",
    )
    .unwrap();
    let Answer::Plain(rate_resp) =
        answer_with_peer(&proxy_cfg, &spoofed_second, 0, Some(docker_gw))
    else {
        panic!("expected 429 response");
    };
    let rate_text = String::from_utf8(rate_resp).unwrap();
    assert!(
        rate_text.starts_with("HTTP/1.1 429 Too Many Requests\r\n"),
        "{rate_text}"
    );

    // Direct untrusted external peer spoofing X-Forwarded-For: 127.0.0.1 and X-Forwarded-Host: evil.example
    // is NOT trusted!
    let untrusted_req = parse_request(
        b"GET /join/fwdroom HTTP/1.1\r\nHost: real.example.org\r\nX-Forwarded-For: 127.0.0.1\r\nX-Forwarded-Host: evil.example.org\r\nX-Forwarded-Proto: http",
    )
    .unwrap();
    let Answer::Plain(join_resp) =
        answer_with_peer(&proxy_cfg, &untrusted_req, 0, Some(untrusted_peer))
    else {
        panic!("expected join HTML");
    };
    let join_text = String::from_utf8(join_resp).unwrap();
    assert!(!join_text.contains("evil.example.org"), "{join_text}");
    assert!(
        join_text.contains("https://real.example.org/join/fwdroom"),
        "{join_text}"
    );

    mgr.shutdown();
}

#[test]
fn ipv6_room_bind_derives_ipv6_loopback_ws_target() {
    use crate::config::RoomsConfig;
    use crate::rooms::{RoomManager, run_control_server};
    use std::sync::atomic::AtomicU16;

    let Ok(check_v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) else {
        return;
    };
    drop(check_v6);

    static BASE: AtomicU16 = AtomicU16::new(27800);
    let p0 = BASE.fetch_add(4, Ordering::Relaxed);
    let rooms_cfg = RoomsConfig {
        enabled: true,
        max_rooms: 1,
        port_start: p0,
        port_end: p0,
        bind_addr: IpAddr::V6(Ipv6Addr::LOCALHOST),
        control_bind: "[::1]:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 5,
        public_host: None,
    };
    let mgr = RoomManager::new(rooms_cfg, Arc::new(TestEchoBackend(b"V6_ROOM_OK"))).unwrap();
    let ctrl_listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
    let ctrl_addr = ctrl_listener.local_addr().unwrap();
    let ctrl_mgr = Arc::clone(&mgr);
    std::thread::spawn(move || {
        let _ = run_control_server(ctrl_mgr, ctrl_listener);
    });

    let proxy_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\nrooms_control_url = \"http://{ctrl_addr}\"\n"
    ))
    .unwrap();
    match answer_with_client(
        &proxy_cfg,
        &ws_upgrade_request("/myth2-ws?room=v6test"),
        0,
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ) {
        Answer::Upgrade { target, .. } => assert_eq!(target, format!("[::1]:{p0}")),
        other => panic!("expected IPv6 loopback upgrade target, got {other:?}"),
    }

    mgr.shutdown();
}

#[test]
fn bare_ws_path_routes_to_lobby_room_while_named_targets_bypass_rooms() {
    use crate::config::RoomsConfig;
    use crate::rooms::{RoomManager, run_control_server};
    use std::sync::atomic::{AtomicBool, AtomicU16};

    let dir = std::env::temp_dir().join(format!("m2-lobby-fallback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("web/index.html"), "<p>home</p>").unwrap();

    static BASE: AtomicU16 = AtomicU16::new(28000);
    let p0 = BASE.fetch_add(4, Ordering::Relaxed);
    let rooms_cfg = RoomsConfig {
        enabled: true,
        max_rooms: 2,
        port_start: p0,
        port_end: p0 + 1,
        bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_bind: "127.0.0.1:0".to_owned(),
        allow_non_loopback_control: false,
        idle_timeout_secs: 120,
        empty_reap_secs: 30,
        create_rate_limit_per_ip: 5,
        public_host: None,
    };
    let mgr = RoomManager::new(rooms_cfg, Arc::new(TestEchoBackend(b"LOBBY_OK"))).unwrap();
    let ctrl_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ctrl_addr = ctrl_listener.local_addr().unwrap();
    let ctrl_mgr = Arc::clone(&mgr);
    std::thread::spawn(move || {
        let _ = run_control_server(ctrl_mgr, ctrl_listener);
    });

    let tfl_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let tfl_addr = tfl_listener.local_addr().unwrap();
    tfl_listener.set_nonblocking(true).unwrap();
    let tfl_stop = Arc::new(AtomicBool::new(false));
    let tfl_stop_thread = Arc::clone(&tfl_stop);
    let tfl_thread = std::thread::spawn(move || {
        while !tfl_stop_thread.load(Ordering::Acquire) {
            if let Ok((mut s, _)) = tfl_listener.accept() {
                let _ = s.write_all(b"TFL_OK");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let proxy_cfg = ProxyConfig::parse(&format!(
        "listen = \"127.0.0.1:0\"\ntarget = \"127.0.0.1:9\"\nrooms_control_url = \"http://{ctrl_addr}\"\nweb_root = {:?}\n[targets]\ntfl = \"{tfl_addr}\"\n",
        dir.join("web").display()
    ))
    .unwrap();
    let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let cfg_clone = proxy_cfg.clone();
    std::thread::spawn(move || {
        let _ = run(cfg_clone, proxy_listener);
    });

    let home_req = parse_request(b"GET / HTTP/1.1\r\nHost: play.example.com").unwrap();
    assert!(matches!(
        answer_with_client(&proxy_cfg, &home_req, 0, IpAddr::V4(Ipv4Addr::LOCALHOST)),
        Answer::Site { .. }
    ));
    let plain_ws = parse_request(b"GET /myth2-ws HTTP/1.1\r\nHost: play.example.com").unwrap();
    assert_eq!(
        answer_status(answer_with_client(
            &proxy_cfg,
            &plain_ws,
            0,
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        )),
        "426"
    );
    assert_eq!(mgr.list_rooms().active_rooms, 0);

    match answer_with_client(
        &proxy_cfg,
        &ws_upgrade_request("/myth2-ws"),
        0,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ) {
        Answer::Upgrade { target, mode, .. } => {
            assert_eq!(target, format!("127.0.0.1:{p0}"));
            assert_eq!(mode, RouteMode::GameGreeting);
        }
        other => panic!("expected lobby upgrade, got {other:?}"),
    }
    let snap = mgr.list_rooms();
    assert_eq!(snap.active_rooms, 1);
    assert_eq!(snap.rooms[0].room, "lobby");
    assert_eq!(snap.rooms[0].port, p0);

    match answer_with_client(
        &proxy_cfg,
        &ws_upgrade_request("/"),
        0,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ) {
        Answer::Upgrade { target, .. } => assert_eq!(target, format!("127.0.0.1:{p0}")),
        other => panic!("expected root lobby upgrade, got {other:?}"),
    }

    for tfl_path in ["/myth2-ws/tfl", "/myth2-ws?game=tfl"] {
        match answer_with_client(
            &proxy_cfg,
            &ws_upgrade_request(tfl_path),
            0,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ) {
            Answer::Upgrade { target, mode, .. } => {
                assert_eq!(target, tfl_addr.to_string(), "{tfl_path}");
                assert_eq!(mode, RouteMode::GameGreeting);
            }
            other => panic!("expected TFL upgrade for {tfl_path}, got {other:?}"),
        }
    }

    assert_eq!(read_first_ws_payload(proxy_addr, "/myth2-ws"), b"LOBBY_OK");
    assert_eq!(
        read_first_ws_payload(proxy_addr, "/myth2-ws/tfl"),
        b"TFL_OK"
    );

    tfl_stop.store(true, Ordering::Release);
    let _ = tfl_thread.join();
    mgr.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn healthz_reports_rooms_flag_based_on_rooms_control_url() {
    let req = parse_request(b"GET /healthz HTTP/1.1\r\nHost: x").unwrap();

    let single = config("127.0.0.1:3453");
    let Answer::Plain(single_resp) = answer(&single, &req, 2) else {
        panic!("expected Plain response for /healthz");
    };
    let single_text = String::from_utf8(single_resp).unwrap();
    assert!(
        single_text.starts_with("HTTP/1.1 200 OK\r\n"),
        "{single_text}"
    );
    assert!(
        single_text.contains("\"sessions\":2,\"max_sessions\":64,\"rooms\":false"),
        "{single_text}"
    );

    let multi = ProxyConfig::parse("rooms_control_url = \"http://127.0.0.1:3452\"\n").unwrap();
    let Answer::Plain(multi_resp) = answer(&multi, &req, 3) else {
        panic!("expected Plain response for /healthz");
    };
    let multi_text = String::from_utf8(multi_resp).unwrap();
    assert!(
        multi_text.starts_with("HTTP/1.1 200 OK\r\n"),
        "{multi_text}"
    );
    assert!(
        multi_text.contains("\"sessions\":3,\"max_sessions\":64,\"rooms\":true"),
        "{multi_text}"
    );
}

#[test]
fn docker_configs_parse_with_strict_opt_in_plugin_policy() {
    let server = crate::config::Config::parse(
        include_str!("../../../../docker/server.toml"),
        Path::new("/etc/myth2"),
    )
    .unwrap();
    assert!(!server.plugins.allow_downloads);
    assert_eq!(server.effective_download_url(), None);

    let tfl_server = crate::config::Config::parse(
        include_str!("../../../../docker/tfl-server.toml"),
        Path::new("/etc/myth2"),
    )
    .unwrap();
    assert!(!tfl_server.plugins.allow_downloads);

    let proxy = ProxyConfig::parse(include_str!("../../../../docker/proxy.toml")).unwrap();
    assert!(!proxy.site.allows_plugin_downloads());

    let proxy_site =
        ProxyConfig::parse(include_str!("../../../../docker/proxy-site.toml")).unwrap();
    assert!(proxy_site.site.allows_plugin_downloads());
}
