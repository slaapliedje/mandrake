use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure};
use mandrake_net::wire::{self as net_wire, Body, Message, Splitter, TO_HOST};
use tracing::{info, warn};

use crate::http::read_head_within;
use crate::ws::{self, Decoder, Frame};

use super::{
    ANSWERED_KEPT, BUFFER_CAP, CONNECT_TIMEOUT, HANDSHAKE_TIMEOUT, RAW_TCP_IDLE_TIMEOUT, READ_SIZE,
    SESSION_WRITE_TIMEOUT,
};

struct Pipe {
    state: Mutex<PipeState>,
    wake: Condvar,
}

#[derive(Default)]
struct PipeState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    finished: bool,
    aborted: bool,
}

impl Pipe {
    fn new() -> Pipe {
        Pipe {
            state: Mutex::new(PipeState::default()),
            wake: Condvar::new(),
        }
    }

    fn push(&self, chunk: Vec<u8>) -> Result<bool, ()> {
        let mut s = self.state.lock().unwrap();
        if s.finished || s.aborted {
            return Ok(false);
        }
        if chunk.is_empty() {
            return Ok(true);
        }
        if s.bytes + chunk.len() > BUFFER_CAP {
            return Err(());
        }
        s.bytes += chunk.len();
        s.chunks.push_back(chunk);
        self.wake.notify_all();
        Ok(true)
    }

    fn finish(&self) {
        self.state.lock().unwrap().finished = true;
        self.wake.notify_all();
    }

    fn abort(&self) {
        let mut s = self.state.lock().unwrap();
        s.aborted = true;
        s.chunks.clear();
        s.bytes = 0;
        self.wake.notify_all();
    }

    fn pop(&self) -> Option<Vec<u8>> {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.aborted {
                return None;
            }
            if let Some(chunk) = s.chunks.pop_front() {
                s.bytes -= chunk.len();
                return Some(chunk);
            }
            if s.finished {
                return None;
            }
            s = self.wake.wait(s).unwrap();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerMode {
    GameGreeting { udp_port: u16 },
    GameNoGreeting,
    RawTcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Server(ServerMode),
    Client,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub ws_to_tcp: AtomicU64,
    pub tcp_to_ws: AtomicU64,
    pub pongs_answered: AtomicU64,
    pub pongs_dropped: AtomicU64,
    pub why: Mutex<Option<String>>,
}

impl Stats {
    fn note(&self, why: impl Into<String>) {
        let mut w = self.why.lock().unwrap();
        if w.is_none() {
            *w = Some(why.into());
        }
    }
}

struct Session {
    ws: TcpStream,
    tcp: TcpStream,
    to_ws: Pipe,
    to_tcp: Pipe,
    side: Side,
    stats: Arc<Stats>,
    mask: Mutex<Masks>,
    pongs: Mutex<Pongs>,
}

#[derive(Default)]
struct Pongs {
    from: Option<u8>,
    answered: VecDeque<u32>,
}

struct Follow {
    splitter: Splitter,
    whole: bool,
    held: Vec<u8>,
    learned: Option<u8>,
}

impl Session {
    fn abort(&self, why: impl Into<String>) {
        self.stats.note(why);
        self.to_ws.abort();
        self.to_tcp.abort();
        let _ = self.ws.shutdown(Shutdown::Both);
        let _ = self.tcp.shutdown(Shutdown::Both);
    }

    fn finish(&self, why: impl Into<String>, last: Option<Vec<u8>>) {
        self.stats.note(why);
        if let Some(f) = last {
            self.push_ws(f);
        }
        self.to_ws.finish();
        self.to_tcp.finish();
    }

    fn push_ws(&self, frame: Vec<u8>) {
        if self.to_ws.push(frame).is_err() {
            self.abort("the WebSocket's buffer passed 1 MiB");
        }
    }

    fn frame(&self, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = match self.side {
            Side::Server(_) => None,
            Side::Client => Some(self.mask.lock().unwrap().next()),
        };
        ws::encode(opcode, payload, mask)
    }

    fn read_ws(&self, early: Vec<u8>) {
        let mut d = Decoder::new(matches!(self.side, Side::Server(_)));
        d.push(&early);
        let mut greeting = match self.side {
            Side::Server(ServerMode::GameGreeting { udp_port }) => udp_port.to_be_bytes().to_vec(),
            Side::Server(ServerMode::GameNoGreeting | ServerMode::RawTcp) | Side::Client => {
                Vec::new()
            }
        };
        let mut follow = match self.side {
            Side::Server(ServerMode::GameGreeting { .. }) => Some(Follow {
                splitter: Splitter::with_greeting(),
                whole: false,
                held: Vec::new(),
                learned: None,
            }),
            Side::Server(ServerMode::GameNoGreeting) => Some(Follow {
                splitter: Splitter::without_greeting(),
                whole: false,
                held: Vec::new(),
                learned: None,
            }),
            Side::Server(ServerMode::RawTcp) | Side::Client => None,
        };
        let mut buf = vec![0u8; READ_SIZE];
        let mut ws = &self.ws;
        loop {
            loop {
                match d.next_frame() {
                    Ok(None) => break,
                    Ok(Some(Frame::Data(mut p))) => {
                        let n = greeting.len().min(p.len());
                        p[..n].copy_from_slice(&greeting[..n]);
                        greeting.drain(..n);
                        self.stats
                            .ws_to_tcp
                            .fetch_add(p.len() as u64, Ordering::Relaxed);
                        if self.to_host(&mut follow, p).is_err() {
                            return self.abort("the TCP stream's buffer passed 1 MiB");
                        }
                    }
                    Ok(Some(Frame::Ping(p))) => self.push_ws(self.frame(ws::OP_PONG, &p)),
                    Ok(Some(Frame::Pong)) => {}
                    Ok(Some(Frame::Close(code))) => {
                        let reply = match self.side {
                            Side::Server(_) => Some(self.frame(
                                ws::OP_CLOSE,
                                &code.map(ws::close_payload).unwrap_or_default(),
                            )),
                            Side::Client => None,
                        };
                        return self.finish(format!("the WebSocket closed ({code:?})"), reply);
                    }
                    Err(e) => {
                        let f = self.frame(ws::OP_CLOSE, &ws::close_payload(e.code));
                        return self.finish(format!("{} ({})", e.why, e.code), Some(f));
                    }
                }
            }
            match ws.read(&mut buf) {
                Ok(0) => return self.finish("the WebSocket's EOF", None),
                Ok(n) => d.push(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return self.finish(format!("the WebSocket's read: {e}"), None),
            }
        }
    }

    fn to_host(&self, follow: &mut Option<Follow>, p: Vec<u8>) -> Result<(), ()> {
        let Some(f) = follow.as_mut() else {
            return self.to_tcp.push(p).map(drop);
        };
        let passing = !f.whole;
        if !passing {
            f.held.extend_from_slice(&p);
        }
        f.splitter.push(&p);
        loop {
            match f.splitter.next_frame() {
                Ok(None) => break,
                Ok(Some(net_wire::Frame::Greeting(_))) => {}
                Ok(Some(net_wire::Frame::Message(m))) => {
                    if !f.whole {
                        if let Ok(Message {
                            from,
                            body: Body::Pong { .. },
                            ..
                        }) = Message::decode(&m)
                        {
                            f.learned = Some(from);
                        }
                        continue;
                    }
                    let rest = f.held.split_off(m.len());
                    let m = std::mem::replace(&mut f.held, rest);
                    if !self.page_pong_answered(&m) {
                        self.to_tcp.push(m)?;
                    }
                }
                Err(e) => {
                    warn!("proxy: the browser's stream: {e:?}; its pings are its own");
                    self.pongs.lock().unwrap().from = None;
                    let held = std::mem::take(&mut f.held);
                    *follow = None;
                    let rest = if passing { p } else { held };
                    return self.to_tcp.push(rest).map(drop);
                }
            }
        }
        if passing {
            if f.splitter.pending() == 0 && f.learned.is_some() {
                f.whole = true;
                let mut pongs = self.pongs.lock().unwrap();
                pongs.from = f.learned;
                return self.to_tcp.push(p).map(drop);
            }
            self.to_tcp.push(p)?;
        }
        Ok(())
    }

    fn page_pong_answered(&self, m: &[u8]) -> bool {
        let Ok(Message {
            from,
            body: Body::Pong { sdl_ticks },
            ..
        }) = Message::decode(m)
        else {
            return false;
        };
        let mut p = self.pongs.lock().unwrap();
        let answered = p.answered.iter().position(|t| *t == sdl_ticks);
        if let Some(i) = answered {
            p.answered.remove(i);
        } else if p.answered.len() >= ANSWERED_KEPT {
            p.answered.pop_front();
        }
        let same = p.from == Some(from);
        p.from = Some(from);
        let drop = answered.is_some() && same;
        if drop {
            self.stats.pongs_dropped.fetch_add(1, Ordering::Relaxed);
        }
        drop
    }

    fn answer_ping(&self, m: &[u8]) {
        let Ok(Message {
            body: Body::Ping { sdl_ticks, .. },
            ..
        }) = Message::decode(m)
        else {
            return;
        };
        let mut p = self.pongs.lock().unwrap();
        let Some(from) = p.from else {
            return;
        };
        if p.answered.len() >= ANSWERED_KEPT {
            return;
        }
        let Ok(pong) = Message::new(TO_HOST, from, Body::Pong { sdl_ticks }).encode() else {
            return;
        };
        p.answered.push_back(sdl_ticks);
        if self.to_tcp.push(pong).is_err() {
            drop(p);
            return self.abort("the TCP stream's buffer passed 1 MiB");
        }
        self.stats.pongs_answered.fetch_add(1, Ordering::Relaxed);
    }

    fn read_tcp(&self) {
        let mut buf = vec![0u8; READ_SIZE];
        let mut tcp = &self.tcp;
        let mut follow = match self.side {
            Side::Server(ServerMode::GameGreeting { .. }) => Some(Splitter::with_greeting()),
            Side::Server(ServerMode::GameNoGreeting) => Some(Splitter::without_greeting()),
            Side::Server(ServerMode::RawTcp) | Side::Client => None,
        };
        loop {
            match tcp.read(&mut buf) {
                Ok(0) => {
                    let close = self.frame(ws::OP_CLOSE, &ws::close_payload(ws::CLOSE_NORMAL));
                    return self.finish("the TCP stream's EOF", Some(close));
                }
                Ok(n) => {
                    self.stats.tcp_to_ws.fetch_add(n as u64, Ordering::Relaxed);
                    if let Some(s) = follow.as_mut() {
                        s.push(&buf[..n]);
                        loop {
                            match s.next_frame() {
                                Ok(Some(net_wire::Frame::Message(m))) => self.answer_ping(&m),
                                Ok(Some(net_wire::Frame::Greeting(_))) => {}
                                Ok(None) => break,
                                Err(_) => {
                                    self.pongs.lock().unwrap().from = None;
                                    follow = None;
                                    break;
                                }
                            }
                        }
                    }
                    let f = self.frame(ws::OP_BINARY, &buf[..n]);
                    self.push_ws(f);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return self.finish(format!("the TCP stream's read: {e}"), None),
            }
        }
    }

    fn write(&self, pipe: &Pipe, mut s: &TcpStream) {
        while let Some(bytes) = pipe.pop() {
            if let Err(e) = s.write_all(&bytes) {
                return self.abort(format!("a write: {e}"));
            }
        }
        let _ = s.shutdown(Shutdown::Both);
    }
}

struct Masks(u64);

impl Masks {
    fn new() -> Masks {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(std::process::id().into());
        Masks(h.finish() | 1)
    }

    fn next(&mut self) -> [u8; 4] {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 as u32).to_le_bytes()
    }
}

pub fn run_session(ws: TcpStream, tcp: TcpStream, side: Side, early: Vec<u8>) -> Arc<Stats> {
    let read_timeout = match side {
        Side::Server(ServerMode::RawTcp) => Some(RAW_TCP_IDLE_TIMEOUT),
        Side::Server(ServerMode::GameGreeting { .. } | ServerMode::GameNoGreeting)
        | Side::Client => None,
    };
    run_session_with_timeouts(ws, tcp, side, early, read_timeout, SESSION_WRITE_TIMEOUT)
}

pub(crate) fn configure_session_sockets(
    ws: &TcpStream,
    tcp: &TcpStream,
    read_timeout: Option<Duration>,
    write_timeout: Duration,
) {
    let _ = ws.set_read_timeout(read_timeout);
    let _ = tcp.set_read_timeout(read_timeout);
    let _ = ws.set_write_timeout(Some(write_timeout));
    let _ = tcp.set_write_timeout(Some(write_timeout));
    let _ = ws.set_nodelay(true);
    let _ = tcp.set_nodelay(true);
}

pub(crate) fn run_session_with_timeouts(
    ws: TcpStream,
    tcp: TcpStream,
    side: Side,
    early: Vec<u8>,
    read_timeout: Option<Duration>,
    write_timeout: Duration,
) -> Arc<Stats> {
    let stats = Arc::new(Stats::default());
    configure_session_sockets(&ws, &tcp, read_timeout, write_timeout);
    let session = Arc::new(Session {
        ws,
        tcp,
        to_ws: Pipe::new(),
        to_tcp: Pipe::new(),
        side,
        stats: stats.clone(),
        mask: Mutex::new(Masks::new()),
        pongs: Mutex::new(Pongs::default()),
    });
    std::thread::scope(|s| {
        let a = &session;
        let spawns = [
            std::thread::Builder::new().spawn_scoped(s, move || a.read_ws(early)),
            std::thread::Builder::new().spawn_scoped(s, move || a.read_tcp()),
            std::thread::Builder::new().spawn_scoped(s, move || a.write(&a.to_ws, &a.ws)),
            std::thread::Builder::new().spawn_scoped(s, move || a.write(&a.to_tcp, &a.tcp)),
        ];
        if let Some(Err(e)) = spawns.into_iter().find(Result::is_err) {
            a.abort(format!("session thread spawn failed: {e}"));
        }
    });
    stats
}

pub(crate) fn connect_addrs(addrs: &[SocketAddr], timeout: Duration) -> io::Result<TcpStream> {
    if addrs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no address"));
    }
    let deadline = Instant::now() + timeout;
    let mut last_err = None;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(last_err
                .unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "connect timed out")));
        }
        match TcpStream::connect_timeout(addr, remaining) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("connect failed")))
}

pub(crate) fn connect_target(target: &str, timeout: Duration) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = target.to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{target}: no address"),
        ));
    }
    connect_addrs(&addrs, timeout)
}

pub fn tunnel(listener: TcpListener, url: &str, once: bool) -> anyhow::Result<()> {
    let rest = url
        .strip_prefix("ws://")
        .ok_or_else(|| anyhow!("{url}: not ws://"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (authority, path) = (authority.to_string(), path.to_string());
    for (n, s) in listener.incoming().enumerate() {
        let local = s?;
        let (authority, path) = (authority.clone(), path.clone());
        let spawned = std::thread::Builder::new()
            .name(format!("tunnel-{n}"))
            .spawn(move || match connect_ws(&authority, &path) {
                Ok((ws, early)) => {
                    info!("tunnel #{n}: through ws://{authority}{path}");
                    let stats = run_session(ws, local, Side::Client, early);
                    info!(
                        "tunnel #{n}: closed, {} bytes up, {} down: {}",
                        stats.tcp_to_ws.load(Ordering::Relaxed),
                        stats.ws_to_tcp.load(Ordering::Relaxed),
                        stats.why.lock().unwrap().as_deref().unwrap_or("?")
                    );
                }
                Err(e) => warn!("tunnel #{n}: ws://{authority}{path}: {e:#}"),
            });
        match spawned {
            Ok(t) if once => {
                let _ = t.join();
                break;
            }
            Ok(_) => {}
            Err(e) => {
                warn!("tunnel #{n}: failed to spawn thread: {e}");
                if once {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub fn connect_ws(authority: &str, path: &str) -> anyhow::Result<(TcpStream, Vec<u8>)> {
    let mut s = connect_target(authority, CONNECT_TIMEOUT)?;
    s.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut key = [0u8; 16];
    let mut m = Masks::new();
    for c in key.chunks_mut(4) {
        c.copy_from_slice(&m.next());
    }
    let key = ws::base64(&key);
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )?;
    let (head, early) = read_head_within(&mut s, HANDSHAKE_TIMEOUT)?;
    let text = String::from_utf8_lossy(&head);
    ensure!(
        text.starts_with("HTTP/1.1 101"),
        "{}",
        text.lines().next().unwrap_or("")
    );
    let want = ws::accept_key(&key);
    ensure!(
        text.lines().any(|l| l
            .split_once(':')
            .is_some_and(
                |(n, v)| n.trim().eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == want
            )),
        "a wrong Sec-WebSocket-Accept"
    );
    Ok((s, early))
}
