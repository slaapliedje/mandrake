use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::http::{Request, plain_bytes, read_head_within};
use crate::rooms::{RoomError, RoomResolution, validate_room_code};
use crate::site::{self, json_string};

use super::config::{
    ProxyConfig, extract_game_query, extract_room_query, normalize_ip, public_authority_and_scheme,
    split_authority_host, validate_loopback_control_url,
};
use super::session::connect_addrs;
use super::{Answer, DEFAULT_LOBBY_ROOM, SITE_WRITE_TIMEOUT, plain};

const CONTROL_CALL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONTROL_BODY: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlLookupMode {
    ReadOnly,
    GetOrCreate { use_post: bool },
}

pub(crate) struct ResolvedControlRoom {
    pub resolution: RoomResolution,
    pub loopback_ip: IpAddr,
}

pub(crate) fn room_code_for_ws_request<'a>(
    config: &ProxyConfig,
    path_only: &str,
    query: &'a str,
) -> Option<&'a str> {
    config.rooms_control_url.as_ref()?;
    let default_ws_alias = path_only == "/myth2-ws"
        && config
            .metaserver
            .as_ref()
            .is_none_or(|ms| ms.path != "/myth2-ws")
        && !config.targets.contains_key("myth2-ws");
    if path_only != config.path && path_only != "/" && !default_ws_alias {
        return None;
    }
    match extract_room_query(query) {
        Some(room) => Some(room),
        None if extract_game_query(query).is_some() => None,
        None => Some(DEFAULT_LOBBY_ROOM),
    }
}

pub(crate) struct RoomControlFailure {
    pub status_line: &'static str,
    pub title: &'static str,
    pub code: &'static str,
    pub message: String,
    pub extra_headers: String,
    pub retry_after_secs: Option<u64>,
    pub max_rooms: Option<usize>,
}

impl RoomControlFailure {
    fn from_room_error(err: RoomError) -> Box<Self> {
        let extra_headers = err.extra_headers();
        let (title, retry_after_secs, max_rooms) = match &err {
            RoomError::InvalidCode(_) => ("Invalid Room Code", None, None),
            RoomError::RateLimited { retry_after_secs } => {
                ("Too Many Requests", Some(*retry_after_secs), None)
            }
            RoomError::Full { max_rooms } => ("Server Full", None, Some(*max_rooms)),
            RoomError::WorkerFailed(_) => ("Room Unavailable", None, None),
            RoomError::Stopped => ("Server Shutting Down", None, None),
        };
        Box::new(Self {
            status_line: err.status_line(),
            title,
            code: err.code(),
            message: err.to_string(),
            extra_headers,
            retry_after_secs,
            max_rooms,
        })
    }

    fn new(
        status_line: &'static str,
        title: &'static str,
        code: &'static str,
        message: impl Into<String>,
    ) -> Box<Self> {
        Box::new(Self {
            status_line,
            title,
            code,
            message: message.into(),
            extra_headers: String::new(),
            retry_after_secs: None,
            max_rooms: None,
        })
    }

    pub fn to_json(&self) -> String {
        if let Some(retry) = self.retry_after_secs {
            format!(
                "{{\"error\":{},\"retry_after_secs\":{retry},\"message\":{}}}",
                json_string(self.code),
                json_string(&self.message),
            )
        } else if let Some(max_rooms) = self.max_rooms {
            format!(
                "{{\"error\":{},\"max_rooms\":{max_rooms},\"message\":{}}}",
                json_string(self.code),
                json_string(&self.message),
            )
        } else {
            format!(
                "{{\"error\":{},\"message\":{}}}",
                json_string(self.code),
                json_string(&self.message),
            )
        }
    }

    pub fn plain_message(&self) -> String {
        format!("{}\n", self.message)
    }
}

fn fallback_loopback_ip_for_authority(authority: &str, connected_peer: Option<IpAddr>) -> IpAddr {
    if let Some(ip) = connected_peer.map(normalize_ip)
        && ip.is_loopback()
    {
        return ip;
    }
    if authority.starts_with('[') {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

pub(crate) fn resolve_room_via_control(
    control_url: &str,
    raw_room: &str,
    client_ip: IpAddr,
    mode: ControlLookupMode,
) -> Result<ResolvedControlRoom, Box<RoomControlFailure>> {
    let room = validate_room_code(raw_room).map_err(RoomControlFailure::from_room_error)?;
    let validated_url = validate_loopback_control_url(control_url).map_err(|e| {
        RoomControlFailure::new(
            "500 Internal Server Error",
            "Configuration Error",
            "invalid_control_url",
            e.to_string(),
        )
    })?;
    let authority = validated_url
        .strip_prefix("http://")
        .unwrap_or(&validated_url);
    let addrs: Vec<SocketAddr> = match authority.parse::<SocketAddr>() {
        Ok(sa) if sa.ip().is_loopback() => vec![sa],
        _ => authority
            .to_socket_addrs()
            .map(|it| it.filter(|a| a.ip().is_loopback()).collect())
            .unwrap_or_default(),
    };
    let mut stream = connect_addrs(&addrs, CONTROL_CALL_TIMEOUT).map_err(|e| {
        RoomControlFailure::new(
            "502 Bad Gateway",
            "Room Server Unavailable",
            "control_unreachable",
            format!("Could not reach room manager: {e}"),
        )
    })?;
    let connected_peer_ip = stream.peer_addr().ok().map(|a| a.ip());
    let _ = stream.set_read_timeout(Some(CONTROL_CALL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONTROL_CALL_TIMEOUT));
    let (method, suffix) = match mode {
        ControlLookupMode::ReadOnly => ("GET", "?create=0"),
        ControlLookupMode::GetOrCreate { use_post: true } => ("POST", ""),
        ControlLookupMode::GetOrCreate { use_post: false } => ("GET", ""),
    };
    let req_bytes = format!(
        "{method} /api/rooms/{room}{suffix} HTTP/1.1\r\nHost: {authority}\r\nX-Client-IP: {client_ip}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req_bytes.as_bytes()).map_err(|e| {
        RoomControlFailure::new(
            "502 Bad Gateway",
            "Room Server Unavailable",
            "control_io_error",
            format!("Room control write failed: {e}"),
        )
    })?;
    let (head_bytes, mut body) =
        read_head_within(&mut stream, CONTROL_CALL_TIMEOUT).map_err(|e| {
            RoomControlFailure::new(
                "502 Bad Gateway",
                "Room Server Unavailable",
                "control_bad_response",
                format!("Room control response failed: {e}"),
            )
        })?;
    let head_str = String::from_utf8_lossy(&head_bytes);
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(502);
    let mut content_len: Option<usize> = None;
    let mut retry_after_hdr: Option<u64> = None;
    let mut room_loopback_hdr: Option<IpAddr> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let key = name.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_len = val.trim().parse::<usize>().ok();
            } else if key.eq_ignore_ascii_case("retry-after") {
                retry_after_hdr = val.trim().parse::<u64>().ok();
            } else if key.eq_ignore_ascii_case("x-room-loopback")
                && let Ok(parsed) = val.trim().parse::<IpAddr>()
            {
                let norm = normalize_ip(parsed);
                if norm.is_loopback() {
                    room_loopback_hdr = Some(norm);
                }
            }
        }
    }
    let target_len = content_len
        .unwrap_or(MAX_CONTROL_BODY)
        .min(MAX_CONTROL_BODY);
    if body.len() > MAX_CONTROL_BODY {
        body.truncate(MAX_CONTROL_BODY);
    }
    let mut buf = [0u8; 2048];
    while body.len() < target_len {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_CONTROL_BODY - body.len());
                body.extend_from_slice(&buf[..take]);
                if content_len.is_some() && body.len() >= target_len {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let parsed = mandrake_common::invite_url::parse_room_control_json(&body).map_err(|e| {
        RoomControlFailure::new(
            "502 Bad Gateway",
            "Room Server Unavailable",
            "control_bad_json",
            format!("Invalid room control JSON: {e}"),
        )
    })?;
    if matches!(status_code, 200 | 201) {
        let parsed_room = parsed
            .room
            .as_deref()
            .and_then(|r| validate_room_code(r).ok())
            .unwrap_or(room);
        let port = parsed.port.ok_or_else(|| {
            RoomControlFailure::new(
                "502 Bad Gateway",
                "Room Server Unavailable",
                "control_missing_port",
                "Room manager response omitted a valid port",
            )
        })?;
        let created = parsed.created.unwrap_or(status_code == 201);
        let players = parsed.players.unwrap_or(0);
        let max_players = parsed.max_players.unwrap_or(16);
        let loopback_ip = room_loopback_hdr
            .unwrap_or_else(|| fallback_loopback_ip_for_authority(authority, connected_peer_ip));
        return Ok(ResolvedControlRoom {
            resolution: RoomResolution {
                room: parsed_room,
                port,
                created,
                players,
                max_players,
            },
            loopback_ip,
        });
    }
    let msg = parsed
        .message
        .unwrap_or_else(|| "Room request rejected.".to_owned());
    let max_rooms = parsed.max_rooms;
    let retry = retry_after_hdr.or(parsed.retry_after_secs);
    match status_code {
        400 => Err(RoomControlFailure::new(
            "400 Bad Request",
            "Invalid Room Code",
            "invalid_room_code",
            msg,
        )),
        404 => Err(RoomControlFailure::new(
            "404 Not Found",
            "Room Not Found",
            "room_not_found",
            msg,
        )),
        429 => {
            let wait = retry.unwrap_or(10).max(1);
            Err(Box::new(RoomControlFailure {
                status_line: "429 Too Many Requests",
                title: "Too Many Requests",
                code: "rate_limited",
                message: msg,
                extra_headers: format!("Retry-After: {wait}\r\n"),
                retry_after_secs: Some(wait),
                max_rooms: None,
            }))
        }
        _ => Err(Box::new(RoomControlFailure {
            status_line: "503 Service Unavailable",
            title: "Server Full",
            code: "server_full",
            message: msg,
            extra_headers: "Retry-After: 5\r\n".to_owned(),
            retry_after_secs: None,
            max_rooms,
        })),
    }
}

pub(crate) fn stream_room_plugin_from_control(
    control_url: &str,
    slug: &str,
    range: Option<&str>,
    head_only: bool,
    max_bytes: u64,
    out: &mut TcpStream,
) -> String {
    let Ok(validated_url) = validate_loopback_control_url(control_url) else {
        let _ = out.write_all(&plain_bytes(
            "500 Internal Server Error",
            "Cache-Control: no-store\r\n",
            "invalid control url\n",
            "text/plain",
            head_only,
        ));
        return "500".to_owned();
    };
    let authority = validated_url
        .strip_prefix("http://")
        .unwrap_or(&validated_url);
    let addrs: Vec<SocketAddr> = match authority.parse::<SocketAddr>() {
        Ok(sa) if sa.ip().is_loopback() => vec![sa],
        _ => authority
            .to_socket_addrs()
            .map(|it| it.filter(|a| a.ip().is_loopback()).collect())
            .unwrap_or_default(),
    };
    let Ok(mut ctrl) = connect_addrs(&addrs, CONTROL_CALL_TIMEOUT) else {
        let _ = out.write_all(&plain_bytes(
            "502 Bad Gateway",
            "Cache-Control: no-store\r\n",
            "",
            "text/plain",
            head_only,
        ));
        return "502".to_owned();
    };
    let _ = ctrl.set_read_timeout(Some(SITE_WRITE_TIMEOUT));
    let _ = ctrl.set_write_timeout(Some(CONTROL_CALL_TIMEOUT));
    let method = if head_only { "HEAD" } else { "GET" };
    let range_hdr = range
        .filter(|r| !r.contains(['\r', '\n']))
        .map_or_else(String::new, |r| format!("Range: {r}\r\n"));
    let req = format!(
        "{method} /internal/plugins/{slug} HTTP/1.1\r\nHost: {authority}\r\n{range_hdr}Connection: close\r\n\r\n"
    );
    if ctrl.write_all(req.as_bytes()).is_err() {
        let _ = out.write_all(&plain_bytes(
            "502 Bad Gateway",
            "Cache-Control: no-store\r\n",
            "",
            "text/plain",
            head_only,
        ));
        return "502".to_owned();
    }
    let Ok((head_bytes, early)) = read_head_within(&mut ctrl, CONTROL_CALL_TIMEOUT) else {
        let _ = out.write_all(&plain_bytes(
            "502 Bad Gateway",
            "Cache-Control: no-store\r\n",
            "",
            "text/plain",
            head_only,
        ));
        return "502".to_owned();
    };
    let head_str = String::from_utf8_lossy(&head_bytes);
    let status_line = head_str.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("502")
        .to_owned();
    let content_len = head_str.lines().find_map(|line| {
        let (name, val) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| val.trim().parse::<u64>().ok())
            .flatten()
    });
    if content_len.is_some_and(|len| len > max_bytes) {
        let _ = out.write_all(&plain_bytes(
            "404 Not Found",
            "Cache-Control: no-store\r\n",
            "",
            "text/plain",
            head_only,
        ));
        return "404".to_owned();
    }
    if out.write_all(&head_bytes).is_err() {
        return status;
    }
    if head_only {
        return status;
    }
    let allowed = content_len.unwrap_or(max_bytes).min(max_bytes);
    let early_take = (early.len() as u64).min(allowed) as usize;
    if early_take > 0 && out.write_all(&early[..early_take]).is_err() {
        return status;
    }
    let remaining = allowed.saturating_sub(early_take as u64);
    if remaining > 0 {
        let _ = io::copy(&mut ctrl.take(remaining), out);
    }
    status
}

pub(crate) fn handle_public_room_api(
    config: &ProxyConfig,
    control_url: &str,
    req: &Request,
    raw_room: &str,
    client_ip: IpAddr,
    peer_is_trusted_proxy: bool,
    head_only: bool,
) -> Answer {
    let mode = if head_only {
        ControlLookupMode::ReadOnly
    } else {
        ControlLookupMode::GetOrCreate {
            use_post: req.method == "POST",
        }
    };
    match resolve_room_via_control(control_url, raw_room, client_ip, mode) {
        Ok(resolved) => {
            let res = resolved.resolution;
            let (authority, scheme) =
                public_authority_and_scheme(config, req, peer_is_trusted_proxy);
            let host_only = split_authority_host(&authority);
            let ws_path = format!("{}?room={}", config.path, res.room);
            let deep_link = format!("mandrake://join/{authority}/{}", res.room);
            let invite_url = format!("{scheme}://{authority}/join/{}", res.room);
            let tcp_address = format!("{host_only}:{}", res.port);
            let body = format!(
                "{{\"room\":{},\"port\":{},\"created\":{},\"players\":{},\"max_players\":{},\"ws_path\":{},\"deep_link\":{},\"invite_url\":{},\"tcp_address\":{}}}\n",
                json_string(&res.room),
                res.port,
                res.created,
                res.players,
                res.max_players,
                json_string(&ws_path),
                json_string(&deep_link),
                json_string(&invite_url),
                json_string(&tcp_address),
            );
            let status = if res.created { "201 Created" } else { "200 OK" };
            plain(
                status,
                "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
                &body,
                "application/json",
                head_only,
            )
        }
        Err(err) => plain(
            err.status_line,
            &format!(
                "{}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
                err.extra_headers
            ),
            &format!("{}\n", err.to_json()),
            "application/json",
            head_only,
        ),
    }
}

pub(crate) fn handle_join_page(
    config: &ProxyConfig,
    control_url: &str,
    req: &Request,
    raw_room: &str,
    client_ip: IpAddr,
    peer_is_trusted_proxy: bool,
    head_only: bool,
) -> Answer {
    let mode = if head_only {
        ControlLookupMode::ReadOnly
    } else {
        ControlLookupMode::GetOrCreate { use_post: false }
    };
    match resolve_room_via_control(control_url, raw_room, client_ip, mode) {
        Ok(resolved) => {
            let res = resolved.resolution;
            let (authority, scheme) =
                public_authority_and_scheme(config, req, peer_is_trusted_proxy);
            let host_only = split_authority_host(&authority);
            let invite_url = format!("{scheme}://{authority}/join/{}", res.room);
            let deep_link = format!("mandrake://join/{authority}/{}", res.room);
            let tcp_address = format!("{host_only}:{}", res.port);
            let html = site::render_join_page(
                &res.room,
                res.created,
                res.players,
                res.max_players,
                &invite_url,
                &deep_link,
                &tcp_address,
            );
            plain(
                "200 OK",
                "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
                &html,
                "text/html; charset=utf-8",
                head_only,
            )
        }
        Err(err) => {
            let html = site::render_join_error_page(err.title, &err.message);
            plain(
                err.status_line,
                &format!(
                    "{}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
                    err.extra_headers
                ),
                &html,
                "text/html; charset=utf-8",
                head_only,
            )
        }
    }
}
