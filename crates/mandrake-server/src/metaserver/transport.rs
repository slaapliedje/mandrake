use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mandrake_net::metaserver::crypto::{
    AuthType, CHALLENGE_SALT_LEN, CIPHER_OVERHEAD, SESSION_KEY_LEN, random_bytes,
};
use mandrake_net::metaserver::wire::{
    FrameSplitter, HEADER_SIZE, MAX_PACKET_SIZE, MetaserverPacket, ROOM_TOKEN_LEN, encode_frame,
};
use tracing::{debug, warn};

use super::handlers::{process_login_packet, process_room_packet};
use super::state::{MetaserverState, RecordingAssembler, RemovedRoomEffects};

const WRITE_BUF_COMPACT_THRESHOLD: usize = 64 * 1024;
const ACTIVE_POLL_SLEEP: Duration = Duration::from_millis(2);
const IDLE_POLL_SLEEP: Duration = Duration::from_millis(10);
const ACTIVE_GRACE_WINDOW: Duration = Duration::from_millis(20);

struct OutboxInner {
    queue: VecDeque<(u16, Arc<[u8]>)>,
    queued_bytes: usize,
    unflushed_wire_bytes: usize,
    close_after_flush: bool,
    overflowed: bool,
}

pub(super) struct ClientOutbox {
    max_bytes: usize,
    inner: Mutex<OutboxInner>,
}

impl ClientOutbox {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            inner: Mutex::new(OutboxInner {
                queue: VecDeque::new(),
                queued_bytes: 0,
                unflushed_wire_bytes: 0,
                close_after_flush: false,
                overflowed: false,
            }),
        }
    }

    pub(super) fn send(&self, packet: &MetaserverPacket) -> bool {
        let kind = packet.kind();
        let body: Arc<[u8]> = Arc::from(packet.encode_body());
        self.send_shared(kind, body)
    }

    pub(super) fn send_shared(&self, kind: u16, body: Arc<[u8]>) -> bool {
        let est = HEADER_SIZE + body.len() + CIPHER_OVERHEAD;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.overflowed || inner.close_after_flush {
            return false;
        }
        let total = inner
            .unflushed_wire_bytes
            .saturating_add(inner.queued_bytes)
            .saturating_add(est);
        if total > self.max_bytes {
            inner.overflowed = true;
            inner.queue.clear();
            inner.queued_bytes = 0;
            return false;
        }
        inner.queued_bytes += est;
        inner.queue.push_back((kind, body));
        true
    }

    pub(super) fn note_unflushed_wire_bytes(&self, bytes: usize) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.unflushed_wire_bytes = bytes;
    }

    pub(super) fn close_after_flush(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.close_after_flush = true;
    }

    pub(super) fn drain_into(
        &self,
        write_buf: &mut Vec<u8>,
        write_pos: &mut usize,
        session_key: Option<&[u8; SESSION_KEY_LEN]>,
    ) -> (bool, bool) {
        compact_write_buf(write_buf, write_pos);
        let pending_wire = write_buf.len().saturating_sub(*write_pos);

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.unflushed_wire_bytes = pending_wire;
        if inner.overflowed {
            return (false, true);
        }
        if pending_wire.saturating_add(inner.queued_bytes) > self.max_bytes {
            inner.overflowed = true;
            inner.queue.clear();
            inner.queued_bytes = 0;
            return (false, true);
        }

        while let Some((_, body)) = inner.queue.front() {
            let est = HEADER_SIZE + body.len() + CIPHER_OVERHEAD;
            let cur_pending = write_buf.len().saturating_sub(*write_pos);
            if cur_pending.saturating_add(est) > self.max_bytes {
                break;
            }
            let (kind, body) = inner.queue.pop_front().unwrap();
            inner.queued_bytes = inner.queued_bytes.saturating_sub(est);
            match encode_frame(kind, &body, session_key) {
                Ok(frame) => write_buf.extend_from_slice(&frame),
                Err(err) => warn!("metaserver: drop oversized outgoing packet {kind:#06x}: {err}"),
            }
        }
        inner.unflushed_wire_bytes = write_buf.len().saturating_sub(*write_pos);
        (inner.close_after_flush, false)
    }
}

pub(super) fn broadcast_packet(recipients: &[Arc<ClientOutbox>], packet: &MetaserverPacket) {
    if recipients.is_empty() {
        return;
    }
    let kind = packet.kind();
    let body: Arc<[u8]> = Arc::from(packet.encode_body());
    for outbox in recipients {
        outbox.send_shared(kind, Arc::clone(&body));
    }
}

pub(super) fn broadcast_removed_effects(effects: RemovedRoomEffects) {
    if effects.recipients.is_empty() {
        return;
    }
    if !effects.game_deletes.is_empty() {
        let pkt = MetaserverPacket::GameList(effects.game_deletes);
        broadcast_packet(&effects.recipients, &pkt);
    }
    if let Some(player_delete) = effects.player_delete {
        let pkt = MetaserverPacket::PlayerList(vec![player_delete]);
        broadcast_packet(&effects.recipients, &pkt);
    }
}

struct ConnectionGuard {
    counter: Arc<AtomicUsize>,
}

impl ConnectionGuard {
    fn try_acquire(counter: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let mut cur = counter.load(Ordering::Relaxed);
        loop {
            if cur >= max {
                return None;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => {
                    return Some(Self {
                        counter: counter.clone(),
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) enum LoginStage {
    AwaitFirst,
    AwaitLogin,
    AwaitPassword {
        username: String,
        auth_type: AuthType,
        salt: [u8; CHALLENGE_SALT_LEN],
        update_appearance: bool,
        login_player_data: Vec<u8>,
    },
    AwaitVersion {
        user_id: u32,
        username: String,
        order_id: u16,
        is_guest: bool,
        client_version_build: Option<(u16, u16)>,
    },
    Done,
}

pub(super) struct RoomConnState {
    pub(super) room_id: i16,
    pub(super) conn_id: u64,
    pub(super) peer_ip: u32,
    pub(super) user_id: u32,
    pub(super) username: String,
    pub(super) order_id: u16,
    pub(super) is_guest: bool,
    pub(super) dh_done: bool,
    pub(super) logged_in: bool,
    pub(super) seat_reserved: bool,
    pub(super) joined_roster: bool,
    pub(super) deaf: bool,
    pub(super) recording: Option<RecordingAssembler>,
    pub(super) connected_at: Instant,
    pub(super) last_rx: Instant,
    pub(super) last_ping_sent: Instant,
    pub(super) pending_pings: u32,
}

pub(super) fn accept_loop_login(
    listener: TcpListener,
    state: Arc<Mutex<MetaserverState>>,
    shutdown: Arc<AtomicBool>,
    active_connections: Arc<AtomicUsize>,
) {
    let max_connections = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .config
        .max_connections;
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, peer_addr)) => {
                let Some(guard) =
                    ConnectionGuard::try_acquire(&active_connections, max_connections)
                else {
                    warn!("metaserver: rejecting login connection from {peer_addr} (at capacity)");
                    drop(stream);
                    continue;
                };
                let state = state.clone();
                let shutdown = shutdown.clone();
                if let Err(err) = thread::Builder::new()
                    .name("meta-login-conn".to_string())
                    .spawn(move || {
                        let _guard = guard;
                        handle_login_connection(stream, peer_addr, state, shutdown);
                    })
                {
                    warn!("metaserver: failed to spawn login worker thread: {err}");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(IDLE_POLL_SLEEP);
            }
            Err(err) => {
                if !shutdown.load(Ordering::Acquire) {
                    warn!("metaserver: login accept error: {err}");
                    thread::sleep(IDLE_POLL_SLEEP);
                }
            }
        }
    }
}

pub(super) fn accept_loop_room(
    room_id: i16,
    listener: TcpListener,
    state: Arc<Mutex<MetaserverState>>,
    shutdown: Arc<AtomicBool>,
    active_connections: Arc<AtomicUsize>,
) {
    let max_connections = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .config
        .max_connections;
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, peer_addr)) => {
                let Some(guard) =
                    ConnectionGuard::try_acquire(&active_connections, max_connections)
                else {
                    warn!(
                        "metaserver: rejecting room {room_id} connection from {peer_addr} (at capacity)"
                    );
                    drop(stream);
                    continue;
                };
                let state = state.clone();
                let shutdown = shutdown.clone();
                if let Err(err) = thread::Builder::new()
                    .name(format!("meta-room-{room_id}-conn"))
                    .spawn(move || {
                        let _guard = guard;
                        handle_room_connection(room_id, stream, peer_addr, state, shutdown);
                    })
                {
                    warn!("metaserver: failed to spawn room worker thread: {err}");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(IDLE_POLL_SLEEP);
            }
            Err(err) => {
                if !shutdown.load(Ordering::Acquire) {
                    warn!("metaserver: room {room_id} accept error: {err}");
                    thread::sleep(IDLE_POLL_SLEEP);
                }
            }
        }
    }
}

fn handle_login_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<Mutex<MetaserverState>>,
    shutdown: Arc<AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let (max_queue, login_idle_timeout) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.config.max_send_queue_bytes,
            Duration::from_secs(st.config.login_idle_timeout_secs),
        )
    };
    let outbox = ClientOutbox::new(max_queue);
    let mut splitter = FrameSplitter::new();
    let mut session_key: Option<[u8; SESSION_KEY_LEN]> = None;
    let mut write_buf: Vec<u8> = Vec::new();
    let mut write_pos: usize = 0;
    let mut read_buf = [0u8; 8192];
    let mut stage = LoginStage::AwaitFirst;
    let mut last_activity = Instant::now();
    let mut last_work = Instant::now();
    let mut close_after_flush = false;

    while !shutdown.load(Ordering::Acquire) {
        let mut did_work = false;
        let mut peer_closed = false;

        if !close_after_flush {
            loop {
                if splitter.pending() > MAX_PACKET_SIZE * 2 {
                    return;
                }
                match stream.read(&mut read_buf) {
                    Ok(0) => {
                        peer_closed = true;
                        break;
                    }
                    Ok(n) => {
                        did_work = true;
                        last_activity = Instant::now();
                        if splitter.try_push(&read_buf[..n]).is_err() {
                            return;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return,
                }
            }

            loop {
                let raw = match splitter.next_frame() {
                    Ok(Some(raw)) => raw,
                    Ok(None) => break,
                    Err(err) => {
                        debug!("metaserver: login frame error from {peer_addr}: {err}");
                        return;
                    }
                };
                did_work = true;
                let packet = match MetaserverPacket::decode_raw(&raw) {
                    Ok(pkt) => pkt,
                    Err(err) => {
                        debug!("metaserver: login decode error from {peer_addr}: {err}");
                        return;
                    }
                };
                if !process_login_packet(
                    packet,
                    &mut stage,
                    &mut splitter,
                    &mut session_key,
                    &outbox,
                    &state,
                ) {
                    close_after_flush = true;
                    break;
                }
            }
        }

        let (outbox_closing, overflowed) =
            outbox.drain_into(&mut write_buf, &mut write_pos, session_key.as_ref());
        if overflowed {
            return;
        }
        if outbox_closing {
            close_after_flush = true;
        }

        match flush_write_buf(&mut stream, &mut write_buf, &mut write_pos) {
            FlushResult::Wrote => did_work = true,
            FlushResult::WouldBlock | FlushResult::Empty => {}
            FlushResult::Closed => return,
        }
        outbox.note_unflushed_wire_bytes(write_buf.len().saturating_sub(write_pos));

        if (close_after_flush || peer_closed) && write_pos >= write_buf.len() {
            let _ = stream.shutdown(std::net::Shutdown::Write);
            return;
        }
        if last_activity.elapsed() >= login_idle_timeout {
            return;
        }
        if did_work {
            last_work = Instant::now();
        } else {
            let sleep_for = if last_work.elapsed() < ACTIVE_GRACE_WINDOW {
                ACTIVE_POLL_SLEEP
            } else {
                IDLE_POLL_SLEEP
            };
            thread::sleep(sleep_for);
        }
    }
}

fn handle_room_connection(
    room_id: i16,
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<Mutex<MetaserverState>>,
    shutdown: Arc<AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    if stream.set_nonblocking(true).is_err() {
        return;
    }

    let (conn_id, max_queue, keepalive_idle, keepalive_limit, deaf_timeout, login_idle_timeout) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.alloc_conn_id(),
            st.config.max_send_queue_bytes,
            Duration::from_secs(st.config.keepalive_idle_secs),
            st.config.keepalive_missed_limit,
            Duration::from_secs(st.config.deaf_timeout_secs),
            Duration::from_secs(st.config.login_idle_timeout_secs),
        )
    };

    let peer_ip = match peer_addr.ip() {
        IpAddr::V4(v4) => u32::from(v4),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(u32::from)
            .unwrap_or_else(|| u32::from(Ipv4Addr::LOCALHOST)),
    };

    let outbox = Arc::new(ClientOutbox::new(max_queue));
    let mut splitter = FrameSplitter::new();
    let mut session_key: Option<[u8; SESSION_KEY_LEN]> = None;
    let mut write_buf: Vec<u8> = Vec::new();
    let mut write_pos: usize = 0;
    let mut read_buf = [0u8; 8192];
    let mut close_after_flush = false;

    let now = Instant::now();
    let mut last_work = now;
    let mut conn = RoomConnState {
        room_id,
        conn_id,
        peer_ip,
        user_id: 0,
        username: String::new(),
        order_id: 0,
        is_guest: false,
        dh_done: false,
        logged_in: false,
        seat_reserved: false,
        joined_roster: false,
        deaf: false,
        recording: None,
        connected_at: now,
        last_rx: now,
        last_ping_sent: now,
        pending_pings: 0,
    };

    while !shutdown.load(Ordering::Acquire) {
        let mut did_work = false;
        let mut peer_closed = false;

        if !close_after_flush {
            loop {
                if splitter.pending() > MAX_PACKET_SIZE * 2 {
                    break;
                }
                match stream.read(&mut read_buf) {
                    Ok(0) => {
                        peer_closed = true;
                        break;
                    }
                    Ok(n) => {
                        did_work = true;
                        conn.last_rx = Instant::now();
                        conn.pending_pings = 0;
                        if splitter.try_push(&read_buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        peer_closed = true;
                        break;
                    }
                }
            }

            if splitter.pending() > MAX_PACKET_SIZE * 2 {
                break;
            }

            loop {
                let raw = match splitter.next_frame() {
                    Ok(Some(raw)) => raw,
                    Ok(None) => break,
                    Err(err) => {
                        debug!("metaserver: room {room_id} frame error from {peer_addr}: {err}");
                        close_after_flush = true;
                        break;
                    }
                };
                did_work = true;
                let packet = match MetaserverPacket::decode_raw(&raw) {
                    Ok(pkt) => pkt,
                    Err(err) => {
                        debug!("metaserver: room {room_id} decode error from {peer_addr}: {err}");
                        close_after_flush = true;
                        break;
                    }
                };
                if !process_room_packet(
                    packet,
                    &mut conn,
                    &mut splitter,
                    &mut session_key,
                    &outbox,
                    &state,
                ) {
                    close_after_flush = true;
                    break;
                }
            }

            if !close_after_flush {
                let now = Instant::now();
                if !conn.logged_in || !conn.joined_roster {
                    if now.duration_since(conn.last_rx) >= login_idle_timeout
                        || now.duration_since(conn.connected_at) >= login_idle_timeout
                    {
                        debug!(
                            "metaserver: pre-login room {room_id} connection from {peer_addr} timed out"
                        );
                        break;
                    }
                } else if conn.deaf {
                    if now.duration_since(conn.last_rx) >= deaf_timeout {
                        debug!(
                            "metaserver: deaf player {} timed out in room {room_id}",
                            conn.user_id
                        );
                        break;
                    }
                } else if now.duration_since(conn.last_rx) >= keepalive_idle
                    && now.duration_since(conn.last_ping_sent) >= keepalive_idle
                {
                    if conn.pending_pings >= keepalive_limit {
                        debug!(
                            "metaserver: player {} missed {} keepalives in room {room_id}",
                            conn.user_id, conn.pending_pings
                        );
                        break;
                    }
                    conn.pending_pings += 1;
                    conn.last_ping_sent = now;
                    outbox.send(&MetaserverPacket::Keepalive);
                }
            }
        }

        let (outbox_closing, overflowed) =
            outbox.drain_into(&mut write_buf, &mut write_pos, session_key.as_ref());
        if overflowed {
            warn!(
                "metaserver: player {} send queue overflowed in room {room_id}",
                conn.user_id
            );
            break;
        }
        if outbox_closing {
            close_after_flush = true;
        }

        match flush_write_buf(&mut stream, &mut write_buf, &mut write_pos) {
            FlushResult::Wrote => did_work = true,
            FlushResult::WouldBlock | FlushResult::Empty => {}
            FlushResult::Closed => break,
        }
        outbox.note_unflushed_wire_bytes(write_buf.len().saturating_sub(write_pos));

        if (close_after_flush || peer_closed) && write_pos >= write_buf.len() {
            let _ = stream.shutdown(std::net::Shutdown::Write);
            break;
        }
        if did_work {
            last_work = Instant::now();
        } else {
            let sleep_for = if last_work.elapsed() < ACTIVE_GRACE_WINDOW {
                ACTIVE_POLL_SLEEP
            } else {
                IDLE_POLL_SLEEP
            };
            thread::sleep(sleep_for);
        }
    }

    if conn.seat_reserved || conn.joined_roster {
        let effects = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.remove_player_from_room(conn.room_id, conn.user_id, conn.conn_id)
        };
        if let Some(effects) = effects {
            broadcast_removed_effects(effects);
        }
    }
}

enum FlushResult {
    Empty,
    Wrote,
    WouldBlock,
    Closed,
}

fn compact_write_buf(buf: &mut Vec<u8>, pos: &mut usize) {
    if *pos == 0 {
        return;
    }
    if *pos >= buf.len() {
        buf.clear();
        *pos = 0;
    } else if *pos >= WRITE_BUF_COMPACT_THRESHOLD || *pos * 2 >= buf.len() {
        buf.drain(..*pos);
        *pos = 0;
    }
}

fn flush_write_buf(stream: &mut TcpStream, buf: &mut Vec<u8>, pos: &mut usize) -> FlushResult {
    let mut wrote_any = false;
    while *pos < buf.len() {
        match stream.write(&buf[*pos..]) {
            Ok(0) => return FlushResult::Closed,
            Ok(n) => {
                *pos += n;
                wrote_any = true;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                compact_write_buf(buf, pos);
                return if wrote_any {
                    FlushResult::Wrote
                } else {
                    FlushResult::WouldBlock
                };
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return FlushResult::Closed,
        }
    }
    compact_write_buf(buf, pos);
    if wrote_any {
        FlushResult::Wrote
    } else {
        FlushResult::Empty
    }
}

pub(super) fn generate_session_token() -> [u8; ROOM_TOKEN_LEN] {
    loop {
        let tok = random_bytes::<ROOM_TOKEN_LEN>();
        if tok.iter().any(|&b| b != 0) {
            return tok;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_enforces_combined_write_buf_and_queue_budget() {
        let outbox = ClientOutbox::new(256);
        let mut write_buf = Vec::new();
        let mut write_pos = 0usize;

        let pkt = MetaserverPacket::MessageOfTheDay(vec![b'A'; 64]);
        assert!(outbox.send(&pkt));
        let (closing, overflowed) = outbox.drain_into(&mut write_buf, &mut write_pos, None);
        assert!(!closing);
        assert!(!overflowed);
        assert!(write_buf.len() >= 72);

        assert!(outbox.send(&pkt));
        let (_, overflowed) = outbox.drain_into(&mut write_buf, &mut write_pos, None);
        assert!(!overflowed);

        let big = MetaserverPacket::MessageOfTheDay(vec![b'B'; 200]);
        assert!(!outbox.send(&big));
        let (_, overflowed) = outbox.drain_into(&mut write_buf, &mut write_pos, None);
        assert!(overflowed);
    }

    #[test]
    fn compact_write_buf_reclaims_drained_prefix() {
        let mut buf = vec![0u8; 100 * 1024];
        let mut pos = 64 * 1024;
        compact_write_buf(&mut buf, &mut pos);
        assert_eq!(pos, 0);
        assert_eq!(buf.len(), 36 * 1024);

        pos = 18 * 1024;
        compact_write_buf(&mut buf, &mut pos);
        assert_eq!(pos, 0);
        assert_eq!(buf.len(), 18 * 1024);

        pos = buf.len();
        compact_write_buf(&mut buf, &mut pos);
        assert_eq!(pos, 0);
        assert!(buf.is_empty());
    }
}
