mod config;
mod rooms_bridge;
mod session;
#[cfg(test)]
mod tests;

pub use crate::http::{Request, parse_request};
pub use config::{
    MetaserverProxyConfig, ProxyConfig, RouteMode, TrustedProxy, parse_trusted_proxies_csv,
    validate_loopback_control_url, validate_public_authority,
};
pub use session::{ServerMode, Side, Stats, connect_ws, run_session, tunnel};

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tracing::{info, warn};

use crate::http::{
    OwnedSemaphoreSlot, SemaphoreSlot, is_http_token, plain_bytes, read_head_within, write_reply,
};
use crate::site::{self, Reply};
use crate::ws;

use config::{normalize_ip, split_path_and_query};
use rooms_bridge::{
    ControlLookupMode, handle_join_page, handle_public_room_api, resolve_room_via_control,
    room_code_for_ws_request, stream_room_plugin_from_control,
};
use session::connect_target;

pub const BUFFER_CAP: usize = 1 << 20;
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const SESSION_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub const RAW_TCP_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) const SITE_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const READ_SIZE: usize = 16384;
pub(crate) const ANSWERED_KEPT: usize = 64;

pub const DEFAULT_MAX_DOWNLOADS: usize = 4;
pub const DEFAULT_MAX_CONNECTIONS: usize = 256;
pub const DEFAULT_MAX_FILE_TRANSFERS: usize = 16;
pub const DEFAULT_METASERVER_PATH: &str = "/metaserver-ws";
pub const DEFAULT_LOBBY_ROOM: &str = "lobby";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Upgrade {
        target: String,
        mode: RouteMode,
        response: Vec<u8>,
    },
    Plain(Vec<u8>),
    Site {
        reply: Reply,
        head_only: bool,
    },
    RoomPlugin {
        control_url: String,
        slug: String,
        range: Option<String>,
        head_only: bool,
    },
}

pub(crate) fn plain(status: &str, extra: &str, body: &str, kind: &str, head_only: bool) -> Answer {
    Answer::Plain(plain_bytes(status, extra, body, kind, head_only))
}

pub fn answer(config: &ProxyConfig, req: &Request, sessions: usize) -> Answer {
    answer_with_peer(config, req, sessions, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
}

pub fn answer_with_client(
    config: &ProxyConfig,
    req: &Request,
    sessions: usize,
    client_ip: IpAddr,
) -> Answer {
    let peer_is_trusted_proxy = config.is_trusted_proxy(client_ip);
    answer_with_client_and_trust(config, req, sessions, client_ip, peer_is_trusted_proxy)
}

pub fn answer_with_peer(
    config: &ProxyConfig,
    req: &Request,
    sessions: usize,
    peer_ip: Option<IpAddr>,
) -> Answer {
    let norm_peer = peer_ip.map(normalize_ip);
    let peer_is_trusted_proxy = norm_peer.is_some_and(|ip| config.is_trusted_proxy(ip));
    let client_ip = config.resolve_client_ip(
        norm_peer,
        req.header("x-forwarded-for"),
        req.header("x-real-ip"),
    );
    answer_with_client_and_trust(config, req, sessions, client_ip, peer_is_trusted_proxy)
}

pub fn answer_with_client_and_trust(
    config: &ProxyConfig,
    req: &Request,
    sessions: usize,
    client_ip: IpAddr,
    peer_is_trusted_proxy: bool,
) -> Answer {
    let text = "text/plain";
    let (path_only, query) = split_path_and_query(&req.path);
    let room_api = config.rooms_control_url.is_some() && path_only.starts_with("/api/rooms/");
    let head_only = req.method == "HEAD";
    if req.method != "GET" && !head_only && !(room_api && req.method == "POST") {
        return plain(
            "405 Method Not Allowed",
            "Allow: GET, HEAD\r\n",
            "GET only\n",
            text,
            false,
        );
    }
    let upgrade = req.has_token("upgrade", "websocket");
    if !upgrade
        && let Some(control_url) = config.rooms_control_url.as_deref()
        && let Some(raw_room) = path_only.strip_prefix("/api/rooms/")
    {
        return handle_public_room_api(
            config,
            control_url,
            req,
            raw_room,
            client_ip,
            peer_is_trusted_proxy,
            head_only,
        );
    }
    if !upgrade && config.rooms_control_url.is_some() && path_only == "/api/rooms" {
        return plain(
            "404 Not Found",
            "",
            "{\"error\":\"not_found\"}\n",
            "application/json",
            head_only,
        );
    }
    if !upgrade
        && let Some(control_url) = config.rooms_control_url.as_deref()
        && let Some(raw_room) = path_only.strip_prefix("/join/")
    {
        return handle_join_page(
            config,
            control_url,
            req,
            raw_room,
            client_ip,
            peer_is_trusted_proxy,
            head_only,
        );
    }
    if !upgrade && let Some(raw_slug) = site::parse_plugin_route(path_only) {
        if let Some(control_url) = config.rooms_control_url.as_deref() {
            if config.site.allow_downloads == Some(true)
                && mandrake_common::plugin_registry::parse_plugin_checksum_slug(raw_slug).is_some()
            {
                return Answer::RoomPlugin {
                    control_url: control_url.to_owned(),
                    slug: raw_slug.to_ascii_lowercase(),
                    range: req.header("range").map(str::to_owned),
                    head_only,
                };
            }
            return plain(
                "404 Not Found",
                "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
                "not found\n",
                text,
                head_only,
            );
        }
        if let Some(reply) = site::answer_range(
            &config.site,
            &req.path,
            req.header("if-none-match"),
            req.header("accept-encoding"),
            req.header("range"),
        ) && reply.status() != "404"
        {
            return Answer::Site { reply, head_only };
        }
        return plain(
            "404 Not Found",
            "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
            "not found\n",
            text,
            head_only,
        );
    }
    if !upgrade
        && let Some(reply) = site::answer_range(
            &config.site,
            &req.path,
            req.header("if-none-match"),
            req.header("accept-encoding"),
            req.header("range"),
        )
    {
        return Answer::Site { reply, head_only };
    }
    if path_only == "/healthz" {
        let rooms = config.rooms_control_url.is_some();
        let body = format!(
            "{{\"status\":\"ok\",\"sessions\":{sessions},\"max_sessions\":{},\"rooms\":{rooms}}}\n",
            config.max_sessions
        );
        return plain("200 OK", "", &body, "application/json", head_only);
    }
    if let Some(control_url) = config.rooms_control_url.as_deref()
        && let Some(raw_room) = room_code_for_ws_request(config, path_only, query)
    {
        let key = match check_ws_upgrade_headers(config, req, sessions, head_only) {
            Ok(key) => key,
            Err(early) => return early,
        };
        let protocol = match select_ws_protocol(req, head_only) {
            Ok(p) => p,
            Err(early) => return early,
        };
        let resolved = match resolve_room_via_control(
            control_url,
            raw_room,
            client_ip,
            ControlLookupMode::GetOrCreate { use_post: false },
        ) {
            Ok(res) => res,
            Err(err) => {
                return plain(
                    err.status_line,
                    &err.extra_headers,
                    &err.plain_message(),
                    text,
                    head_only,
                );
            }
        };
        let target = SocketAddr::new(resolved.loopback_ip, resolved.resolution.port).to_string();
        return Answer::Upgrade {
            target,
            mode: RouteMode::GameGreeting,
            response: format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{protocol}\r\n",
                ws::accept_key(key)
            )
            .into_bytes(),
        };
    }
    let Some((target, mode)) = config.route_with_mode(&req.path) else {
        return plain("404 Not Found", "", "no such game\n", text, head_only);
    };
    let key = match check_ws_upgrade_headers(config, req, sessions, head_only) {
        Ok(key) => key,
        Err(early) => return early,
    };
    let protocol = match select_ws_protocol(req, head_only) {
        Ok(p) => p,
        Err(early) => return early,
    };
    Answer::Upgrade {
        target: target.to_string(),
        mode,
        response: format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{protocol}\r\n",
            ws::accept_key(key)
        )
        .into_bytes(),
    }
}

fn check_ws_upgrade_headers<'a>(
    config: &ProxyConfig,
    req: &'a Request,
    sessions: usize,
    head_only: bool,
) -> Result<&'a str, Answer> {
    let text = "text/plain";
    let upgrade = req.has_token("upgrade", "websocket");
    if !upgrade || !req.has_token("connection", "upgrade") {
        return Err(plain(
            "426 Upgrade Required",
            "Upgrade: websocket\r\nConnection: Upgrade\r\n",
            "a WebSocket\n",
            text,
            head_only,
        ));
    }
    if req.method != "GET" {
        return Err(plain(
            "405 Method Not Allowed",
            "Allow: GET\r\n",
            "GET only\n",
            text,
            head_only,
        ));
    }
    if req.header("sec-websocket-version") != Some("13") {
        return Err(plain(
            "426 Upgrade Required",
            "Sec-WebSocket-Version: 13\r\n",
            "WebSocket version 13\n",
            text,
            head_only,
        ));
    }
    let Some(key) = req.header("sec-websocket-key").filter(|k| !k.is_empty()) else {
        return Err(plain(
            "400 Bad Request",
            "",
            "no Sec-WebSocket-Key\n",
            text,
            head_only,
        ));
    };
    if sessions >= config.max_sessions {
        return Err(plain(
            "503 Service Unavailable",
            "",
            "full\n",
            text,
            head_only,
        ));
    }
    Ok(key)
}

fn select_ws_protocol(req: &Request, head_only: bool) -> Result<String, Answer> {
    let text = "text/plain";
    match req.header("sec-websocket-protocol") {
        Some(raw) => {
            let mut selected = None;
            for token in raw.split(',').map(str::trim) {
                if !is_http_token(token) {
                    return Err(plain(
                        "400 Bad Request",
                        "",
                        "invalid Sec-WebSocket-Protocol\n",
                        text,
                        head_only,
                    ));
                }
                if selected.is_none() {
                    selected = Some(token);
                }
            }
            Ok(selected
                .map(|p| format!("Sec-WebSocket-Protocol: {p}\r\n"))
                .unwrap_or_default())
        }
        None => Ok(String::new()),
    }
}

#[derive(Default)]
struct Limits {
    connections: Arc<AtomicUsize>,
    sessions: AtomicUsize,
    downloads: AtomicUsize,
    file_transfers: AtomicUsize,
}

const MAX_UA_LOG_CHARS: usize = 200;
const MAX_FORWARDED_LOG_CHARS: usize = 128;
const MAX_METHOD_LOG_CHARS: usize = 16;
const MAX_PATH_LOG_CHARS: usize = 256;

pub(crate) fn sanitize_log_field(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(max_chars).collect();
    if truncated.is_empty() {
        "-".to_string()
    } else {
        truncated
    }
}

pub(crate) fn sanitize_forwarded_for(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "-".to_string();
    };
    let no_parens: String = raw.chars().filter(|c| !matches!(c, '(' | ')')).collect();
    sanitize_log_field(&no_parens, MAX_FORWARDED_LOG_CHARS)
}

fn sanitize_user_agent(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "-".to_string();
    };
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '"' { '\'' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(MAX_UA_LOG_CHARS).collect();
    if truncated.is_empty() {
        "-".to_string()
    } else {
        truncated
    }
}

pub(crate) fn user_agent_log_suffix(req: &Request) -> String {
    let base_path = req.path.split('?').next().unwrap_or("");
    if !matches!(
        base_path,
        "/" | "/index.html" | "/launch" | "/needs" | "/launch-error"
    ) {
        return String::new();
    }
    format!(" ua=\"{}\"", sanitize_user_agent(req.header("user-agent")))
}

fn serve(config: &ProxyConfig, mut s: TcpStream, limits: &Limits, id: u64) {
    let peer = s.peer_addr().ok();
    let _ = s.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let (head, early) = match read_head_within(&mut s, HANDSHAKE_TIMEOUT) {
        Ok(h) => h,
        Err(e) => return info!("proxy #{id} {peer:?}: no request: {e:#}"),
    };
    let req = match parse_request(&head) {
        Ok(r) => r,
        Err(e) => {
            let _ = s.write_all(&plain_bytes("400 Bad Request", "", "", "text/plain", false));
            return info!("proxy #{id} {peer:?}: a bad request: {e:#}");
        }
    };
    let forwarded = sanitize_forwarded_for(req.header("x-forwarded-for"));
    let log_method = sanitize_log_field(&req.method, MAX_METHOD_LOG_CHARS);
    let log_path = sanitize_log_field(&req.path, MAX_PATH_LOG_CHARS);
    let ua = user_agent_log_suffix(&req);
    let peer_ip = peer.map(|a| normalize_ip(a.ip()));
    let peer_is_trusted_proxy = peer_ip.is_some_and(|ip| config.is_trusted_proxy(ip));
    let client_ip = config.resolve_client_ip(
        peer_ip,
        req.header("x-forwarded-for"),
        req.header("x-real-ip"),
    );
    let (path_only, query) = split_path_and_query(&req.path);
    let room_routed = room_code_for_ws_request(config, path_only, query).is_some();
    let (target, mode, response) = match answer_with_client_and_trust(
        config,
        &req,
        limits.sessions.load(Ordering::Acquire),
        client_ip,
        peer_is_trusted_proxy,
    ) {
        Answer::Plain(r) => {
            let _ = s.write_all(&r);
            let status = String::from_utf8_lossy(&r[9..r.len().min(12)]).into_owned();
            if req.path != "/healthz" {
                info!(
                    "proxy #{id} {peer:?} ({forwarded}): {log_method} {log_path} -> {status}{ua}"
                );
            }
            return;
        }
        Answer::Site { reply, head_only } => {
            let _slot = match &reply {
                Reply::Part { .. } if !head_only => {
                    match SemaphoreSlot::try_acquire(&limits.downloads, config.max_downloads) {
                        Some(slot) => Some(slot),
                        None => {
                            let _ = s.write_all(&plain_bytes(
                                "503 Service Unavailable",
                                "Retry-After: 5\r\n",
                                "",
                                "text/plain",
                                false,
                            ));
                            return info!(
                                "site #{id} {peer:?} ({forwarded}): {log_path} -> 503, {} downloads at once",
                                config.max_downloads
                            );
                        }
                    }
                }
                Reply::File { .. } if !head_only => {
                    match SemaphoreSlot::try_acquire(
                        &limits.file_transfers,
                        config.max_file_transfers,
                    ) {
                        Some(slot) => Some(slot),
                        None => {
                            let _ = s.write_all(&plain_bytes(
                                "503 Service Unavailable",
                                "Retry-After: 5\r\n",
                                "",
                                "text/plain",
                                false,
                            ));
                            return info!(
                                "site #{id} {peer:?} ({forwarded}): {log_path} -> 503, {} file transfers at once",
                                config.max_file_transfers
                            );
                        }
                    }
                }
                _ => None,
            };
            let status = reply.status().to_string();
            let _ = s.set_write_timeout(Some(SITE_WRITE_TIMEOUT));
            let sent = write_reply(&mut s, &reply, head_only);
            let _ = s.shutdown(Shutdown::Write);
            match sent {
                Ok(()) => info!(
                    "site #{id} {peer:?} ({forwarded}): {log_method} {log_path} -> {status}{ua}"
                ),
                Err(e) => info!(
                    "site #{id} {peer:?} ({forwarded}): {log_method} {log_path} -> {status}{ua}, cut: {e}"
                ),
            }
            return;
        }
        Answer::RoomPlugin {
            control_url,
            slug,
            range,
            head_only,
        } => {
            let _slot = if !head_only {
                match SemaphoreSlot::try_acquire(&limits.downloads, config.max_downloads) {
                    Some(slot) => Some(slot),
                    None => {
                        let _ = s.write_all(&plain_bytes(
                            "503 Service Unavailable",
                            "Retry-After: 5\r\n",
                            "",
                            "text/plain",
                            false,
                        ));
                        return info!(
                            "site #{id} {peer:?} ({forwarded}): {log_path} -> 503, {} downloads at once",
                            config.max_downloads
                        );
                    }
                }
            } else {
                None
            };
            let _ = s.set_write_timeout(Some(SITE_WRITE_TIMEOUT));
            let status = stream_room_plugin_from_control(
                &control_url,
                &slug,
                range.as_deref(),
                head_only,
                config.site.effective_max_download_bytes(),
                &mut s,
            );
            let _ = s.shutdown(Shutdown::Write);
            info!("site #{id} {peer:?} ({forwarded}): {log_method} {log_path} -> {status}{ua}");
            return;
        }
        Answer::Upgrade {
            target,
            mode,
            response,
        } => (target, mode, response),
    };
    let Some(_session) = SemaphoreSlot::try_acquire(&limits.sessions, config.max_sessions) else {
        let _ = s.write_all(&plain_bytes(
            "503 Service Unavailable",
            "",
            "full\n",
            "text/plain",
            false,
        ));
        return info!("proxy #{id} {peer:?} ({forwarded}): {log_path} -> 503");
    };
    if room_routed
        && !target
            .parse::<SocketAddr>()
            .is_ok_and(|a| a.ip().is_loopback())
    {
        let _ = s.write_all(&plain_bytes(
            "500 Internal Server Error",
            "",
            "invalid room target\n",
            "text/plain",
            false,
        ));
        return warn!("proxy #{id}: blocked non-loopback room target {target:?}");
    }
    let tcp = match connect_target(&target, CONNECT_TIMEOUT) {
        Ok(t) => t,
        Err(e) => {
            let _ = s.write_all(&plain_bytes("502 Bad Gateway", "", "", "text/plain", false));
            return warn!("proxy #{id} {peer:?} ({forwarded}): {target}: {e}");
        }
    };
    let (server_mode, udp_guard) = match mode {
        RouteMode::GameGreeting => {
            let udp = match tcp.local_addr().and_then(|a| UdpSocket::bind((a.ip(), 0))) {
                Ok(u) => u,
                Err(e) => {
                    let _ = s.write_all(&plain_bytes(
                        "500 Internal Server Error",
                        "",
                        "",
                        "text/plain",
                        false,
                    ));
                    return warn!("proxy #{id}: a UDP socket: {e}");
                }
            };
            let udp_port = udp.local_addr().map(|a| a.port()).unwrap_or(0);
            (ServerMode::GameGreeting { udp_port }, Some(udp))
        }
        RouteMode::GameNoGreeting => (ServerMode::GameNoGreeting, None),
        RouteMode::RawTcp => (ServerMode::RawTcp, None),
    };
    if let Err(e) = s.write_all(&response) {
        return info!("proxy #{id} {peer:?}: the 101: {e}");
    }
    match server_mode {
        ServerMode::GameGreeting { udp_port } => info!(
            "proxy #{id} {peer:?} ({forwarded}): {log_path} to {target} ({:?}), UDP port {udp_port}",
            tcp.peer_addr().ok()
        ),
        ServerMode::GameNoGreeting => info!(
            "proxy #{id} {peer:?} ({forwarded}): {log_path} to {target} ({:?}), no-greeting game",
            tcp.peer_addr().ok()
        ),
        ServerMode::RawTcp => info!(
            "proxy #{id} {peer:?} ({forwarded}): {log_path} to {target} ({:?}), raw tcp",
            tcp.peer_addr().ok()
        ),
    }
    let stats = run_session(s, tcp, Side::Server(server_mode), early);
    drop(udp_guard);
    info!(
        "proxy #{id}: closed, {} bytes up, {} down, pings answered {} (the page's pongs dropped {}): {}",
        stats.ws_to_tcp.load(Ordering::Relaxed),
        stats.tcp_to_ws.load(Ordering::Relaxed),
        stats.pongs_answered.load(Ordering::Relaxed),
        stats.pongs_dropped.load(Ordering::Relaxed),
        stats.why.lock().unwrap().as_deref().unwrap_or("?")
    );
}

pub fn run(config: ProxyConfig, listener: TcpListener) -> anyhow::Result<()> {
    let config = Arc::new(config);
    let limits = Arc::new(Limits::default());
    let mut id = 0u64;
    for s in listener.incoming() {
        let mut s = match s {
            Ok(s) => s,
            Err(e) => {
                warn!("proxy: accept: {e}");
                continue;
            }
        };
        let Some(conn_slot) =
            OwnedSemaphoreSlot::try_acquire(&limits.connections, config.max_connections)
        else {
            let _ = s.set_nonblocking(true);
            let _ = s.write(&plain_bytes(
                "503 Service Unavailable",
                "Retry-After: 5\r\n",
                "busy\n",
                "text/plain",
                false,
            ));
            warn!(
                "proxy: connection limit ({}) reached, refusing {:?}",
                config.max_connections,
                s.peer_addr().ok()
            );
            continue;
        };
        id += 1;
        let (config, limits) = (config.clone(), limits.clone());
        if let Err(e) = std::thread::Builder::new()
            .name(format!("proxy-{id}"))
            .spawn(move || {
                let _conn = conn_slot;
                serve(&config, s, &limits, id);
            })
        {
            warn!("proxy #{id}: failed to spawn connection thread: {e}");
        }
    }
    Ok(())
}
