use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mandrake_common::invite_url::parse_host_and_optional_port;
use mandrake_common::plugin_registry::{
    RegistryError, is_disallowed_ssrf_ip, is_loopback_host, normalize_host, validate_resolved_addrs,
};
use mandrake_conf::{
    InviteTarget, InviteUrlError, MAX_INVITE_URL_LEN, format_authority, format_host_port,
    parse_room_api_error_message, parse_room_api_json, validate_invite_host, validate_room_code,
};

use crate::updater::{CURRENT_VERSION, read_bounded_response};

pub const MAX_ROOM_API_BYTES: u64 = 16 * 1024;

fn has_disallowed_invite_chars(raw: &str) -> bool {
    raw.bytes().any(|b| {
        b < 0x20
            || b == 0x7f
            || b.is_ascii_whitespace()
            || matches!(
                b,
                b'\\'
                    | b'#'
                    | b'%'
                    | b';'
                    | b'|'
                    | b'$'
                    | b'`'
                    | b'<'
                    | b'>'
                    | b'('
                    | b')'
                    | b'{'
                    | b'}'
                    | b'\''
                    | b'"'
                    | b'!'
                    | b'*'
            )
    }) || raw.chars().any(char::is_whitespace)
}

fn parse_https_room_query(query: &str) -> Result<String, String> {
    if query.is_empty() {
        return Err(InviteUrlError::MalformedQuery.to_string());
    }
    let mut room_val: Option<&str> = None;
    for pair in query.split('&') {
        let (key, val) = pair
            .split_once('=')
            .ok_or_else(|| InviteUrlError::MalformedQuery.to_string())?;
        if key.is_empty() || val.is_empty() {
            return Err(InviteUrlError::MalformedQuery.to_string());
        }
        if key == "room" {
            if room_val.is_some() {
                return Err(InviteUrlError::MalformedQuery.to_string());
            }
            room_val = Some(val);
        } else {
            return Err(InviteUrlError::MalformedQuery.to_string());
        }
    }
    let raw_room = room_val.ok_or_else(|| InviteUrlError::MissingRoomCode.to_string())?;
    validate_room_code(raw_room).map_err(|e| e.to_string())
}

fn parse_https_room_invite(after_scheme: &str) -> Result<InviteTarget, String> {
    if after_scheme.is_empty() || after_scheme.starts_with('/') {
        return Err(InviteUrlError::InvalidHost.to_string());
    }
    let Some(split_idx) = after_scheme.find(['/', '?']) else {
        return Err(InviteUrlError::MissingRoomCode.to_string());
    };
    let (authority, remainder) = after_scheme.split_at(split_idx);
    let (host, http_port) = parse_host_and_optional_port(authority).map_err(|e| e.to_string())?;

    let room = match remainder.split_once('?') {
        Some((path_part, query)) => {
            if !matches!(path_part, "" | "/") {
                return Err(InviteUrlError::MalformedQuery.to_string());
            }
            parse_https_room_query(query)?
        }
        None => {
            let trimmed_path = remainder.strip_prefix('/').unwrap_or(remainder);
            let trimmed_path = trimmed_path.strip_suffix('/').unwrap_or(trimmed_path);
            if trimmed_path.eq_ignore_ascii_case("join") || trimmed_path.is_empty() {
                return Err(InviteUrlError::MissingRoomCode.to_string());
            }
            let Some((seg1, seg2)) = trimmed_path.split_once('/') else {
                return Err("HTTPS invite URL must use /join/<room> or /?room=<room>.".to_owned());
            };
            if !seg1.eq_ignore_ascii_case("join") {
                return Err("HTTPS invite URL must use /join/<room> or /?room=<room>.".to_owned());
            }
            if seg2.is_empty() {
                return Err(InviteUrlError::MissingRoomCode.to_string());
            }
            if seg2.contains('/') {
                return Err(InviteUrlError::TrailingPath.to_string());
            }
            validate_room_code(seg2).map_err(|e| e.to_string())?
        }
    };

    Ok(InviteTarget::Room {
        host,
        http_port,
        room,
        insecure_http: false,
    })
}

pub fn parse_launcher_invite_input(raw: &str) -> Result<InviteTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(InviteUrlError::Empty.to_string());
    }
    if trimmed.len() > MAX_INVITE_URL_LEN {
        return Err(InviteUrlError::TooLong.to_string());
    }
    if has_disallowed_invite_chars(trimmed) {
        return Err(InviteUrlError::InvalidChars.to_string());
    }
    if trimmed.contains('@') {
        return Err(InviteUrlError::ContainsCredentials.to_string());
    }
    if trimmed.contains("..") {
        return Err(InviteUrlError::PathTraversal.to_string());
    }

    if let Some((scheme, after_scheme)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("mandrake") {
            return InviteTarget::parse(trimmed).map_err(|e| e.to_string());
        }
        if scheme.eq_ignore_ascii_case("https") {
            return parse_https_room_invite(after_scheme);
        }
        if scheme.eq_ignore_ascii_case("http") {
            return Err(
                "Insecure http:// invite links are not supported; use https:// or mandrake://."
                    .to_owned(),
            );
        }
        return Err(
            "Unsupported invite URL scheme; expected mandrake://, https://, or host:port."
                .to_owned(),
        );
    }

    if trimmed.contains('/') || trimmed.contains('?') {
        return Err("Direct server address must be host:port without a URL path.".to_owned());
    }
    let (host, port_opt) = parse_host_and_optional_port(trimmed).map_err(|e| e.to_string())?;
    let Some(port) = port_opt else {
        return Err(
            "Direct server address must include a port (e.g. host.example:3453).".to_owned(),
        );
    };
    Ok(InviteTarget::DirectTcp { host, port })
}

pub fn build_room_resolve_url(
    host: &str,
    http_port: Option<u16>,
    room: &str,
    allow_insecure_loopback_http: bool,
) -> Result<(String, bool), String> {
    let validated_host = validate_invite_host(host).map_err(|e| e.to_string())?;
    let validated_room = validate_room_code(room).map_err(|e| e.to_string())?;
    let use_http_loopback = allow_insecure_loopback_http && is_loopback_host(&validated_host);
    let scheme = if use_http_loopback { "http" } else { "https" };
    let authority = format_authority(&validated_host, http_port);
    Ok((
        format!("{scheme}://{authority}/api/rooms/{validated_room}"),
        use_http_loopback,
    ))
}

#[derive(Debug)]
struct SsrfSafeResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_loopback: bool,
}

impl ureq::unversioned::resolver::Resolver for SsrfSafeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let slice: Vec<SocketAddr> = addrs.iter().copied().collect();
        if let Err(reason) = validate_resolved_addrs(&slice, self.allow_loopback) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }
        Ok(addrs)
    }
}

fn build_invite_agent(allow_loopback_http: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(10)))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build();
    let resolver = SsrfSafeResolver {
        inner: ureq::unversioned::resolver::DefaultResolver::default(),
        allow_loopback: allow_loopback_http,
    };
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

pub fn resolve_invite_target(
    target: &InviteTarget,
    allow_insecure_loopback_http: bool,
) -> Result<String, String> {
    match target {
        InviteTarget::DirectTcp { host, port } => {
            let validated_host = validate_invite_host(host).map_err(|e| e.to_string())?;
            if *port == 0 {
                return Err(InviteUrlError::InvalidPort.to_string());
            }
            Ok(format_host_port(&validated_host, *port))
        }
        InviteTarget::Room {
            host,
            http_port,
            room,
            insecure_http,
        } => {
            let validated_host = validate_invite_host(host).map_err(|e| e.to_string())?;
            let allow_http = allow_insecure_loopback_http || *insecure_http;
            let (url, use_http_loopback) =
                build_room_resolve_url(&validated_host, *http_port, room, allow_http)?;

            if !use_http_loopback && is_loopback_host(&validated_host) {
                return Err(RegistryError::SsrfBlocked(validated_host).to_string());
            }
            let norm = normalize_host(&validated_host);
            if let Ok(ip) = norm.parse::<IpAddr>()
                && !(use_http_loopback && ip.is_loopback())
                && is_disallowed_ssrf_ip(ip)
            {
                return Err(RegistryError::SsrfBlocked(ip.to_string()).to_string());
            }

            let agent = build_invite_agent(use_http_loopback);
            let mut resp = agent
                .get(&url)
                .call()
                .map_err(|e| format!("Failed to query room `{room}` at {url}: {e}"))?;
            let status = resp.status().as_u16();
            let body = read_bounded_response(&mut resp, MAX_ROOM_API_BYTES)?;
            if !matches!(status, 200 | 201) {
                if let Some(msg) = parse_room_api_error_message(&body) {
                    return Err(format!("Room server error (HTTP {status}): {msg}"));
                }
                return Err(format!("Room server returned HTTP {status}."));
            }
            let resolved = parse_room_api_json(&body)?;
            Ok(format_host_port(&validated_host, resolved.port))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mandrake_https_and_direct_host_port_invite_inputs() {
        assert_eq!(
            parse_launcher_invite_input("  mandrake://join/PLAY.example.com/Dwarves_42  ").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: None,
                room: "dwarves_42".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("mandrake://tcp/play.example.com:3453").unwrap(),
            InviteTarget::DirectTcp {
                host: "play.example.com".to_owned(),
                port: 3453,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("https://PLAY.Example.com/join/Dwarves_42").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: None,
                room: "dwarves_42".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("HTTPS://play.example.com:8443/join/Room-9/").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: Some(8443),
                room: "room-9".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("https://[::1]:8443/join/test_1").unwrap(),
            InviteTarget::Room {
                host: "[::1]".to_owned(),
                http_port: Some(8443),
                room: "test_1".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("https://play.example.com/?room=AbC_123").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: None,
                room: "abc_123".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("https://play.example.com:9443?room=AbC-123").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: Some(9443),
                room: "abc-123".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("PLAY.example.com:3453").unwrap(),
            InviteTarget::DirectTcp {
                host: "play.example.com".to_owned(),
                port: 3453,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("198.51.100.7:3459").unwrap(),
            InviteTarget::DirectTcp {
                host: "198.51.100.7".to_owned(),
                port: 3459,
            }
        );
        assert_eq!(
            parse_launcher_invite_input("[::1]:3453").unwrap(),
            InviteTarget::DirectTcp {
                host: "[::1]".to_owned(),
                port: 3453,
            }
        );
    }

    #[test]
    fn rejects_invalid_and_unsafe_invite_inputs() {
        let too_long = format!("https://example.com/join/{}", "a".repeat(250));
        let https_userinfo = format!("https://user:pass{}example.com/join/abc", '@');
        let tcp_userinfo = format!("user{}example.com:3453", '@');
        let bad_inputs = [
            "",
            "   ",
            "http://play.example.com/join/dwarves42",
            "http://127.0.0.1:8080/join/dwarves42",
            "ftp://play.example.com/join/dwarves42",
            https_userinfo.as_str(),
            tcp_userinfo.as_str(),
            "https://play.example.com",
            "https://play.example.com/",
            "https://play.example.com/join",
            "https://play.example.com/join/",
            "https://play.example.com/join/ab",
            "https://play.example.com/join/room/extra",
            "https://play.example.com/other/dwarves42",
            "https://play.example.com/join/dwarves42?extra=1",
            "https://play.example.com/?room=abc&extra=1",
            "https://play.example.com/?room=abc&room=def",
            "https://play.example.com/?other=abc",
            "https://play.example.com/../../etc",
            "play.example.com",
            "play.example.com:0",
            "play.example.com:70000",
            "play.example.com:abc",
            "play.example.com:3453/extra",
            "play.example.com:3453?room=abc",
            "::1:3453",
            "-badhost.example:3453",
            "play.example.com:3453;id",
            "play.example.com 3453",
            too_long.as_str(),
        ];
        for raw in bad_inputs {
            assert!(
                parse_launcher_invite_input(raw).is_err(),
                "expected parse_launcher_invite_input({raw:?}) to fail"
            );
        }
    }

    #[test]
    fn resolve_invite_target_enforces_https_and_ssrf_and_resolves_loopback_room_api() {
        use std::io::{Read, Write};
        use std::net::{Ipv4Addr, TcpListener};

        assert_eq!(
            build_room_resolve_url("play.example.com", None, "Dwarves42", true).unwrap(),
            (
                "https://play.example.com/api/rooms/dwarves42".to_owned(),
                false
            )
        );
        assert_eq!(
            build_room_resolve_url("127.0.0.1", Some(8080), "Dwarves42", true).unwrap(),
            ("http://127.0.0.1:8080/api/rooms/dwarves42".to_owned(), true)
        );

        for blocked_host in [
            "127.0.0.1",
            "localhost",
            "10.0.0.1",
            "169.254.169.254",
            "[::1]",
        ] {
            let target = InviteTarget::Room {
                host: blocked_host.to_owned(),
                http_port: Some(8443),
                room: "dwarves42".to_owned(),
                insecure_http: false,
            };
            let err = resolve_invite_target(&target, false).unwrap_err();
            assert!(
                err.contains("private or reserved"),
                "expected SSRF block for {blocked_host}, got {err}"
            );
        }

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = [0u8; 1024];
                let n = stream.read(&mut req).unwrap();
                let head = String::from_utf8_lossy(&req[..n]);
                if head.contains("/api/rooms/dwarves42") {
                    let body = "{\"room\":\"dwarves42\",\"port\":3456,\"created\":true}";
                    let resp = format!(
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else if head.contains("/api/rooms/oversize") {
                    let body = "x".repeat((MAX_ROOM_API_BYTES as usize) + 64);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    let body = "{\"error\":\"server_full\",\"message\":\"All 8 game rooms are currently full.\"}";
                    let resp = format!(
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let ok_target = parse_launcher_invite_input(&format!(
            "https://127.0.0.1:{}/join/dwarves42",
            addr.port()
        ))
        .unwrap();
        assert_eq!(
            resolve_invite_target(&ok_target, true).unwrap(),
            "127.0.0.1:3456"
        );

        let oversize_target = parse_launcher_invite_input(&format!(
            "https://127.0.0.1:{}/join/oversize",
            addr.port()
        ))
        .unwrap();
        let oversize_err = resolve_invite_target(&oversize_target, true).unwrap_err();
        assert!(oversize_err.contains("safety limit"), "{oversize_err}");

        let full_target = parse_launcher_invite_input(&format!(
            "https://127.0.0.1:{}/join/fullroom",
            addr.port()
        ))
        .unwrap();
        let full_err = resolve_invite_target(&full_target, true).unwrap_err();
        assert!(full_err.contains("503"), "{full_err}");
        assert!(
            full_err.contains("All 8 game rooms are currently full."),
            "{full_err}"
        );

        server.join().unwrap();
    }
}
