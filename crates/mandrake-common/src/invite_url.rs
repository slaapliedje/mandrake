use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const INVITE_SCHEME: &str = "mandrake";
pub const MAX_INVITE_URL_LEN: usize = 256;
pub const MIN_ROOM_CODE_LEN: usize = 3;
pub const MAX_ROOM_CODE_LEN: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InviteTarget {
    Room {
        host: String,
        http_port: Option<u16>,
        room: String,
        insecure_http: bool,
    },
    DirectTcp {
        host: String,
        port: u16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InviteUrlError {
    Empty,
    TooLong,
    InvalidChars,
    InvalidScheme,
    UnsupportedAction,
    ContainsCredentials,
    PathTraversal,
    InvalidHost,
    InvalidPort,
    MissingRoomCode,
    InvalidRoomCode,
    MalformedQuery,
    TrailingPath,
}

impl fmt::Display for InviteUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("invite URL is empty"),
            Self::TooLong => write!(
                f,
                "invite URL exceeds maximum length of {MAX_INVITE_URL_LEN} bytes"
            ),
            Self::InvalidChars => f.write_str("invite URL contains invalid characters"),
            Self::InvalidScheme => f.write_str("invite URL must start with mandrake://"),
            Self::UnsupportedAction => f.write_str("invite URL action must be 'join' or 'tcp'"),
            Self::ContainsCredentials => {
                f.write_str("invite URL must not contain user credentials")
            }
            Self::PathTraversal => f.write_str("invite URL contains path traversal"),
            Self::InvalidHost => f.write_str("invite URL contains an invalid host"),
            Self::InvalidPort => f.write_str("invite URL contains an invalid port"),
            Self::MissingRoomCode => f.write_str("invite URL is missing a room code"),
            Self::InvalidRoomCode => write!(
                f,
                "room code must be {MIN_ROOM_CODE_LEN}..={MAX_ROOM_CODE_LEN} ASCII letters, digits, '_' or '-'"
            ),
            Self::MalformedQuery => f.write_str("invite URL has a malformed query string"),
            Self::TrailingPath => f.write_str("invite URL has unexpected trailing segments"),
        }
    }
}

impl std::error::Error for InviteUrlError {}

pub fn validate_room_code(raw: &str) -> Result<String, InviteUrlError> {
    if raw.len() < MIN_ROOM_CODE_LEN || raw.len() > MAX_ROOM_CODE_LEN {
        return Err(InviteUrlError::InvalidRoomCode);
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(InviteUrlError::InvalidRoomCode);
    }
    Ok(raw.to_ascii_lowercase())
}

pub fn validate_invite_host(raw: &str) -> Result<String, InviteUrlError> {
    if raw.is_empty() || raw.len() > 253 {
        return Err(InviteUrlError::InvalidHost);
    }
    if raw.contains('@') {
        return Err(InviteUrlError::ContainsCredentials);
    }
    if raw.contains("..") {
        return Err(InviteUrlError::PathTraversal);
    }
    if raw.starts_with('[') || raw.ends_with(']') {
        let inner = raw
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or(InviteUrlError::InvalidHost)?;
        if inner.is_empty() || inner.contains('%') {
            return Err(InviteUrlError::InvalidHost);
        }
        let addr: Ipv6Addr = inner.parse().map_err(|_| InviteUrlError::InvalidHost)?;
        return Ok(format!("[{addr}]"));
    }
    if let Ok(v4) = raw.parse::<Ipv4Addr>() {
        return Ok(v4.to_string());
    }
    if raw.starts_with('.') || raw.ends_with('.') {
        return Err(InviteUrlError::InvalidHost);
    }
    for label in raw.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(InviteUrlError::InvalidHost);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(InviteUrlError::InvalidHost);
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(InviteUrlError::InvalidHost);
        }
    }
    Ok(raw.to_ascii_lowercase())
}

pub fn parse_host_and_optional_port(
    authority: &str,
) -> Result<(String, Option<u16>), InviteUrlError> {
    if authority.is_empty() {
        return Err(InviteUrlError::InvalidHost);
    }
    if authority.contains('@') {
        return Err(InviteUrlError::ContainsCredentials);
    }
    if authority.starts_with('[') {
        let close = authority.find(']').ok_or(InviteUrlError::InvalidHost)?;
        let bracketed = &authority[..=close];
        let rest = &authority[close + 1..];
        let host = validate_invite_host(bracketed)?;
        if rest.is_empty() {
            return Ok((host, None));
        }
        let port_raw = rest.strip_prefix(':').ok_or(InviteUrlError::InvalidHost)?;
        let port = parse_port(port_raw)?;
        return Ok((host, Some(port)));
    }
    match authority.split_once(':') {
        None => Ok((validate_invite_host(authority)?, None)),
        Some((host_raw, port_raw)) => {
            if port_raw.contains(':') {
                return Err(InviteUrlError::InvalidHost);
            }
            let host = validate_invite_host(host_raw)?;
            let port = parse_port(port_raw)?;
            Ok((host, Some(port)))
        }
    }
}

fn parse_port(raw: &str) -> Result<u16, InviteUrlError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(InviteUrlError::InvalidPort);
    }
    let port: u16 = raw.parse().map_err(|_| InviteUrlError::InvalidPort)?;
    if port == 0 {
        return Err(InviteUrlError::InvalidPort);
    }
    Ok(port)
}

fn has_disallowed_url_chars(raw: &str) -> bool {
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

fn parse_join_query(query: &str) -> Result<(String, Option<u16>, String), InviteUrlError> {
    if query.is_empty() {
        return Err(InviteUrlError::MalformedQuery);
    }
    let mut host_val: Option<&str> = None;
    let mut room_val: Option<&str> = None;
    for pair in query.split('&') {
        let (key, val) = pair.split_once('=').ok_or(InviteUrlError::MalformedQuery)?;
        if key.is_empty() || val.is_empty() {
            return Err(InviteUrlError::MalformedQuery);
        }
        match key {
            "host" => {
                if host_val.is_some() {
                    return Err(InviteUrlError::MalformedQuery);
                }
                host_val = Some(val);
            }
            "room" => {
                if room_val.is_some() {
                    return Err(InviteUrlError::MalformedQuery);
                }
                room_val = Some(val);
            }
            _ => return Err(InviteUrlError::MalformedQuery),
        }
    }
    let host_raw = host_val.ok_or(InviteUrlError::InvalidHost)?;
    let room_raw = room_val.ok_or(InviteUrlError::MissingRoomCode)?;
    let (host, http_port) = parse_host_and_optional_port(host_raw)?;
    let room = validate_room_code(room_raw)?;
    Ok((host, http_port, room))
}

impl InviteTarget {
    pub fn parse(raw: &str) -> Result<Self, InviteUrlError> {
        if raw.is_empty() {
            return Err(InviteUrlError::Empty);
        }
        if raw.len() > MAX_INVITE_URL_LEN {
            return Err(InviteUrlError::TooLong);
        }
        if has_disallowed_url_chars(raw) {
            return Err(InviteUrlError::InvalidChars);
        }
        if raw.contains('@') {
            return Err(InviteUrlError::ContainsCredentials);
        }
        if raw.contains("..") {
            return Err(InviteUrlError::PathTraversal);
        }
        let Some((scheme, rest)) = raw.split_once("://") else {
            return Err(InviteUrlError::InvalidScheme);
        };
        if !scheme.eq_ignore_ascii_case(INVITE_SCHEME) || rest.starts_with('/') {
            return Err(InviteUrlError::InvalidScheme);
        }
        let (action, remainder) = match rest.find(['/', '?']) {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        if action.eq_ignore_ascii_case("join") {
            if let Some(query) = remainder.strip_prefix('?') {
                let (host, http_port, room) = parse_join_query(query)?;
                return Ok(Self::Room {
                    host,
                    http_port,
                    room,
                    insecure_http: false,
                });
            }
            if remainder.contains('?') {
                return Err(InviteUrlError::MalformedQuery);
            }
            let after_action = remainder
                .strip_prefix('/')
                .ok_or(InviteUrlError::InvalidHost)?;
            if after_action.is_empty() {
                return Err(InviteUrlError::InvalidHost);
            }
            let (authority, room_part) = after_action
                .split_once('/')
                .ok_or(InviteUrlError::MissingRoomCode)?;
            let room_part = room_part.strip_suffix('/').unwrap_or(room_part);
            if room_part.is_empty() {
                return Err(InviteUrlError::MissingRoomCode);
            }
            if room_part.contains('/') {
                return Err(InviteUrlError::TrailingPath);
            }
            let (host, http_port) = parse_host_and_optional_port(authority)?;
            let room = validate_room_code(room_part)?;
            return Ok(Self::Room {
                host,
                http_port,
                room,
                insecure_http: false,
            });
        }
        if action.eq_ignore_ascii_case("tcp") {
            if remainder.contains('?') {
                return Err(InviteUrlError::MalformedQuery);
            }
            let after_action = remainder
                .strip_prefix('/')
                .ok_or(InviteUrlError::InvalidHost)?;
            let authority = after_action.strip_suffix('/').unwrap_or(after_action);
            if authority.is_empty() || authority.contains('/') {
                return Err(InviteUrlError::TrailingPath);
            }
            let (host, port) = parse_host_and_optional_port(authority)?;
            let port = port.ok_or(InviteUrlError::InvalidPort)?;
            return Ok(Self::DirectTcp { host, port });
        }
        Err(InviteUrlError::UnsupportedAction)
    }

    pub fn display_summary(&self) -> String {
        match self {
            Self::Room {
                host,
                http_port,
                room,
                ..
            } => {
                let authority = format_authority(host, *http_port);
                format!("room '{room}' on {authority}")
            }
            Self::DirectTcp { host, port } => format_host_port(host, *port),
        }
    }

    pub fn to_mandrake_url(&self) -> String {
        match self {
            Self::Room {
                host,
                http_port,
                room,
                ..
            } => {
                let authority = format_authority(host, *http_port);
                format!("mandrake://join/{authority}/{room}")
            }
            Self::DirectTcp { host, port } => format!("mandrake://tcp/{host}:{port}"),
        }
    }
}

pub fn format_host_port(host: &str, port: u16) -> String {
    format!("{host}:{port}")
}

pub fn format_authority(host: &str, port: Option<u16>) -> String {
    match port {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    }
}

pub fn format_room_invite_links(
    host_or_authority: &str,
    room: &str,
    insecure_http: bool,
) -> Result<(String, String), InviteUrlError> {
    if has_disallowed_url_chars(host_or_authority) || has_disallowed_url_chars(room) {
        return Err(InviteUrlError::InvalidChars);
    }
    let (host, port) = parse_host_and_optional_port(host_or_authority)?;
    let room = validate_room_code(room)?;
    let authority = format_authority(&host, port);
    let scheme = if insecure_http { "http" } else { "https" };
    Ok((
        format!("{scheme}://{authority}/join/{room}"),
        format!("mandrake://join/{authority}/{room}"),
    ))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomControlJson {
    pub room: Option<String>,
    pub port: Option<u16>,
    pub created: Option<bool>,
    pub players: Option<usize>,
    pub max_players: Option<u16>,
    pub message: Option<String>,
    pub max_rooms: Option<usize>,
    pub retry_after_secs: Option<u64>,
}

pub fn parse_room_control_json(bytes: &[u8]) -> Result<RoomControlJson, String> {
    let val: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid room JSON: {e}"))?;
    Ok(RoomControlJson {
        room: val.get("room").and_then(|v| v.as_str()).map(str::to_owned),
        port: val
            .get("port")
            .and_then(|v| v.as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0),
        created: val.get("created").and_then(|v| v.as_bool()),
        players: val
            .get("players")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok()),
        max_players: val
            .get("max_players")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok()),
        message: val
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        max_rooms: val
            .get("max_rooms")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok()),
        retry_after_secs: val.get("retry_after_secs").and_then(|v| v.as_u64()),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomApiResolution {
    pub room: String,
    pub port: u16,
    pub created: bool,
}

pub fn parse_room_api_json(bytes: &[u8]) -> Result<RoomApiResolution, String> {
    let parsed = parse_room_control_json(bytes)?;
    let room_raw = parsed
        .room
        .ok_or_else(|| "room JSON missing 'room' field".to_owned())?;
    let room = validate_room_code(&room_raw).map_err(|e| e.to_string())?;
    let port = parsed
        .port
        .ok_or_else(|| "room JSON missing valid non-zero 'port'".to_owned())?;
    Ok(RoomApiResolution {
        room,
        port,
        created: parsed.created.unwrap_or(false),
    })
}

pub fn parse_room_api_error_message(bytes: &[u8]) -> Option<String> {
    parse_room_control_json(bytes).ok().and_then(|p| p.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_join_and_tcp_urls() {
        assert_eq!(
            InviteTarget::parse("mandrake://join/play.example.com/Dwarves_42").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: None,
                room: "dwarves_42".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            InviteTarget::parse("MANDRAKE://join/127.0.0.1:8080/AbC-123/").unwrap(),
            InviteTarget::Room {
                host: "127.0.0.1".to_owned(),
                http_port: Some(8080),
                room: "abc-123".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            InviteTarget::parse("mandrake://join/[::1]:8443/room_9").unwrap(),
            InviteTarget::Room {
                host: "[::1]".to_owned(),
                http_port: Some(8443),
                room: "room_9".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            InviteTarget::parse("mandrake://join?host=play.example.com&room=FooBar").unwrap(),
            InviteTarget::Room {
                host: "play.example.com".to_owned(),
                http_port: None,
                room: "foobar".to_owned(),
                insecure_http: false,
            }
        );
        assert_eq!(
            InviteTarget::parse("mandrake://tcp/play.example.com:3453").unwrap(),
            InviteTarget::DirectTcp {
                host: "play.example.com".to_owned(),
                port: 3453,
            }
        );
    }

    #[test]
    fn formats_links_and_round_trips() {
        let (https, deep) =
            format_room_invite_links("PLAY.Example.com", "Dwarves42", false).unwrap();
        assert_eq!(https, "https://play.example.com/join/dwarves42");
        assert_eq!(deep, "mandrake://join/play.example.com/dwarves42");
        assert_eq!(
            InviteTarget::parse(&deep).unwrap().to_mandrake_url(),
            "mandrake://join/play.example.com/dwarves42"
        );

        let tcp = InviteTarget::DirectTcp {
            host: "127.0.0.1".to_owned(),
            port: 3453,
        };
        assert_eq!(tcp.to_mandrake_url(), "mandrake://tcp/127.0.0.1:3453");
    }

    #[test]
    fn rejects_adversarial_and_malformed_urls() {
        let too_long = format!("mandrake://join/example.com/{}", "a".repeat(250));
        let userinfo = format!("mandrake://join/user:pass{}example.com/abc", '@');
        let cases = [
            "",
            "https://example.com/join/abc",
            "mandrake:///join/example.com/abc",
            "mandrake://evil/example.com/abc",
            userinfo.as_str(),
            "mandrake://join/example.com/../../etc",
            "mandrake://join/example.com/ab",
            "mandrake://join/example.com/this_room_slug_is_far_too_long_25",
            "mandrake://join/example.com/bad$room",
            "mandrake://join/example.com/room%2fother",
            "mandrake://join/example.com/room\nother",
            "mandrake://join/example.com/room\x00",
            "mandrake://join/example.com/room#frag",
            "mandrake://join/example.com/room/extra",
            "mandrake://join/example.com:0/room",
            "mandrake://join/example.com:99999/room",
            "mandrake://join/-badhost/room",
            "mandrake://join/host-.com/room",
            "mandrake://join/[::1%25eth0]/room",
            "mandrake://join/example.com",
            "mandrake://join/example.com/",
            "mandrake://join?host=example.com&room=abc&http=1",
            "mandrake://join?host=example.com&room=abc&extra=foo",
            "mandrake://tcp/example.com",
            "mandrake://tcp/example.com:0",
            "mandrake://tcp/example.com:3453/extra",
            "mandrake://tcp/example.com:3453?x=1",
            "mandrake://join/example.com/abc;rm -rf /",
            "mandrake://join/example.com/abc`id`",
            &too_long,
        ];
        for raw in cases {
            assert!(
                InviteTarget::parse(raw).is_err(),
                "expected InviteTarget::parse({raw:?}) to fail"
            );
        }
    }

    #[test]
    fn validate_room_code_enforces_charset_and_length() {
        assert_eq!(validate_room_code("AbC_12-x").unwrap(), "abc_12-x");
        assert_eq!(validate_room_code("abc").unwrap(), "abc");
        assert_eq!(validate_room_code(&"a".repeat(24)).unwrap(), "a".repeat(24));
        for bad in ["", "ab", &"a".repeat(25), "a.b", "a/b", "a b", "a?b", "a&b"] {
            assert!(validate_room_code(bad).is_err(), "expected {bad:?} to fail");
        }
    }
}
