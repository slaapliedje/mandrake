use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use anyhow::Context;
use tracing::warn;

use crate::http::{
    OwnedSemaphoreSlot, Request, parse_request, plain_bytes, read_head_within, write_reply,
};
use crate::site::{self, Reply};

use super::{RoomError, RoomManager};

const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);
const CONTROL_PLUGIN_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CONTROL_CONNECTIONS: usize = 64;

pub fn run_control_server(manager: Arc<RoomManager>, listener: TcpListener) -> anyhow::Result<()> {
    let active = Arc::new(AtomicUsize::new(0));
    listener
        .set_nonblocking(false)
        .context("control listener blocking mode")?;
    for conn in listener.incoming() {
        if manager.is_shutting_down() {
            break;
        }
        let mut stream = match conn {
            Ok(s) => s,
            Err(e) => {
                warn!("rooms control: accept: {e}");
                continue;
            }
        };
        let Some(guard) = OwnedSemaphoreSlot::try_acquire(&active, MAX_CONTROL_CONNECTIONS) else {
            let _ = stream.write_all(&plain_bytes(
                "503 Service Unavailable",
                "Retry-After: 1\r\n",
                "{\"error\":\"busy\"}\n",
                "application/json",
                false,
            ));
            continue;
        };
        let mgr = Arc::clone(&manager);
        let _ = std::thread::Builder::new()
            .name("rooms-ctrl".to_owned())
            .spawn(move || {
                let _guard = guard;
                handle_control_connection(&mgr, &mut stream);
                let _ = stream.shutdown(Shutdown::Both);
            });
    }
    Ok(())
}

fn query_disables_create(query: &str) -> bool {
    !query.is_empty()
        && query
            .split('&')
            .any(|kv| kv == "create=0" || kv.eq_ignore_ascii_case("create=false"))
}

fn loopback_family_header(manager: &RoomManager) -> &'static str {
    if manager.config().bind_addr.is_ipv6() {
        "X-Room-Loopback: ::1\r\n"
    } else {
        "X-Room-Loopback: 127.0.0.1\r\n"
    }
}

pub fn answer_control_request(manager: &RoomManager, req: &Request, peer_ip: IpAddr) -> Vec<u8> {
    let head_only = req.method == "HEAD";
    if !matches!(req.method.as_str(), "GET" | "HEAD" | "POST") {
        return plain_bytes(
            "405 Method Not Allowed",
            "Allow: GET, HEAD, POST\r\n",
            "{\"error\":\"method_not_allowed\"}\n",
            "application/json",
            head_only,
        );
    }
    let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
    let path = path.split('#').next().unwrap_or("");
    if path == "/healthz" {
        let snap = manager.list_rooms();
        let body = format!(
            "{{\"status\":\"ok\",\"active_rooms\":{},\"max_rooms\":{}}}\n",
            snap.active_rooms, snap.max_rooms
        );
        return plain_bytes("200 OK", "", &body, "application/json", head_only);
    }
    if path == "/api/rooms" && matches!(req.method.as_str(), "GET" | "HEAD") {
        let snap = manager.list_rooms();
        let body = format!("{}\n", snap.to_json());
        return plain_bytes("200 OK", "", &body, "application/json", head_only);
    }
    if let Some(raw_room) = path.strip_prefix("/api/rooms/") {
        if raw_room.contains('/') {
            let err =
                RoomError::InvalidCode("Room code must not contain path separators.".to_owned());
            return plain_bytes(
                err.status_line(),
                "",
                &format!("{}\n", err.to_json()),
                "application/json",
                head_only,
            );
        }
        let read_only = head_only || (req.method == "GET" && query_disables_create(query));
        if read_only {
            return match manager.get_room(raw_room) {
                Ok(Some(res)) => {
                    let body = format!("{}\n", res.to_json());
                    plain_bytes(
                        "200 OK",
                        loopback_family_header(manager),
                        &body,
                        "application/json",
                        head_only,
                    )
                }
                Ok(None) => plain_bytes(
                    "404 Not Found",
                    "",
                    "{\"error\":\"room_not_found\",\"message\":\"Room is not active.\"}\n",
                    "application/json",
                    head_only,
                ),
                Err(err) => {
                    let extra = err.extra_headers();
                    let body = format!("{}\n", err.to_json());
                    plain_bytes(
                        err.status_line(),
                        &extra,
                        &body,
                        "application/json",
                        head_only,
                    )
                }
            };
        }
        let client_ip = resolve_control_client_ip(req, peer_ip);
        return match manager.get_or_create_room(raw_room, client_ip) {
            Ok(res) => {
                let status = if res.created { "201 Created" } else { "200 OK" };
                let body = format!("{}\n", res.to_json());
                plain_bytes(
                    status,
                    loopback_family_header(manager),
                    &body,
                    "application/json",
                    head_only,
                )
            }
            Err(err) => {
                let extra = err.extra_headers();
                let body = format!("{}\n", err.to_json());
                plain_bytes(
                    err.status_line(),
                    &extra,
                    &body,
                    "application/json",
                    head_only,
                )
            }
        };
    }
    plain_bytes(
        "404 Not Found",
        "",
        "{\"error\":\"not_found\"}\n",
        "application/json",
        head_only,
    )
}

pub fn answer_control_plugin_reply(manager: &RoomManager, req: &Request) -> Option<(Reply, bool)> {
    let head_only = req.method == "HEAD";
    if !matches!(req.method.as_str(), "GET" | "HEAD") {
        return None;
    }
    let path = req.path.split(['?', '#']).next().unwrap_or("");
    let slug = path.strip_prefix("/internal/plugins/")?;
    if slug.is_empty() || slug.contains('/') {
        return None;
    }
    let checksum = mandrake_common::plugin_registry::parse_plugin_checksum_slug(slug)?;
    let file_path = manager.active_third_party_plugin(checksum)?;
    Some((
        site::plugin_download_reply(
            file_path,
            req.header("range"),
            manager.plugins().max_download_bytes,
        ),
        head_only,
    ))
}

fn resolve_control_client_ip(req: &Request, peer_ip: IpAddr) -> IpAddr {
    if peer_ip.is_loopback()
        && let Some(raw) = req.header("x-client-ip")
        && let Ok(parsed) = raw.trim().parse::<IpAddr>()
    {
        return parsed;
    }
    peer_ip
}

fn handle_control_connection(manager: &RoomManager, stream: &mut TcpStream) {
    handle_control_connection_with_timeout(manager, stream, CONTROL_IO_TIMEOUT);
}

pub(super) fn handle_control_connection_with_timeout(
    manager: &RoomManager,
    stream: &mut TcpStream,
    io_timeout: Duration,
) {
    let peer_ip = stream
        .peer_addr()
        .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |a| a.ip());
    let _ = stream.set_write_timeout(Some(io_timeout));
    let (head, _) = match read_head_within(stream, io_timeout) {
        Ok(h) => h,
        Err(e) => {
            if let Some(io_err) = e.downcast_ref::<io::Error>()
                && matches!(
                    io_err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                )
            {
                let _ = stream.write_all(&plain_bytes(
                    "408 Request Timeout",
                    "",
                    "{\"error\":\"timeout\"}\n",
                    "application/json",
                    false,
                ));
            }
            return;
        }
    };
    let req = match parse_request(&head) {
        Ok(r) => r,
        Err(_) => {
            let _ = stream.write_all(&plain_bytes(
                "400 Bad Request",
                "",
                "{\"error\":\"bad_request\"}\n",
                "application/json",
                false,
            ));
            return;
        }
    };
    if let Some((reply, head_only)) = answer_control_plugin_reply(manager, &req) {
        let _ = stream.set_write_timeout(Some(CONTROL_PLUGIN_WRITE_TIMEOUT));
        let _ = write_reply(stream, &reply, head_only);
        return;
    }
    let reply = answer_control_request(manager, &req, peer_ip);
    let _ = stream.write_all(&reply);
}
