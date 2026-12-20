use clap::Parser;
use mandrake_client::args::Args;
use mandrake_client::metaserver::{
    DEFAULT_WEB_METASERVER_PATH, WebOrigin, normalize_web_bridge_base, validate_http_url,
    web_bridge_game_url, web_bridge_login_url, web_bridge_room_url, web_bridge_spec_from_host_port,
    web_direct_server,
};
use mandrake_net::metaserver::wire::DEFAULT_LOGIN_PORT;
use mandrake_session::Text;
use mandrake_session::metaserver::parse_host_port;

fn https_origin() -> WebOrigin {
    WebOrigin::from_location("https:", "play.example.com")
}

fn http_origin() -> WebOrigin {
    WebOrigin::from_location("http:", "127.0.0.1:8080")
}

#[test]
fn normalize_bridge_base_handles_explicit_ws_and_http_schemes() {
    assert_eq!(
        normalize_web_bridge_base("wss://play.example.com/metaserver-ws", None).unwrap(),
        "wss://play.example.com/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("  WS://127.0.0.1:8080/metaserver-ws///  ", None).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("https://play.example.com/custom/meta/", None).unwrap(),
        "wss://play.example.com/custom/meta"
    );
    assert_eq!(
        normalize_web_bridge_base("http://127.0.0.1:8080", None).unwrap(),
        format!("ws://127.0.0.1:8080{DEFAULT_WEB_METASERVER_PATH}")
    );
    assert_eq!(
        normalize_web_bridge_base("wss://play.example.com/", None).unwrap(),
        format!("wss://play.example.com{DEFAULT_WEB_METASERVER_PATH}")
    );
}

#[test]
fn normalize_bridge_base_resolves_relative_and_schemeless_specs() {
    let https = https_origin();
    let http = http_origin();

    assert_eq!(
        normalize_web_bridge_base("/metaserver-ws", Some(&https)).unwrap(),
        "wss://play.example.com/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("/metaserver-ws/", Some(&http)).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("/alt/bridge/", Some(&https)).unwrap(),
        "wss://play.example.com/alt/bridge"
    );
    assert_eq!(
        normalize_web_bridge_base("/", Some(&http)).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws"
    );

    assert_eq!(
        normalize_web_bridge_base("play.example.com/metaserver-ws", Some(&https)).unwrap(),
        "wss://play.example.com/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("127.0.0.1:8080/metaserver-ws/", Some(&http)).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("127.0.0.1:8080", Some(&http)).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("play.example.com", Some(&https)).unwrap(),
        "wss://play.example.com/metaserver-ws"
    );
    assert_eq!(
        normalize_web_bridge_base("[::1]:8080/metaserver-ws", Some(&http)).unwrap(),
        "ws://[::1]:8080/metaserver-ws"
    );
}

#[test]
fn normalize_bridge_base_rejects_invalid_specs() {
    let https = https_origin();

    for bad in [
        "",
        "   ",
        "ftp://play.example.com/metaserver-ws",
        "javascript:alert(1)",
        "wss://",
        "wss:///metaserver-ws",
        "wss://play.example.com/metaserver-ws?foo=1",
        "wss://play.example.com/metaserver-ws#frag",
        "wss://play.example.com/metaserver-ws/../other",
        "wss://play.example.com/meta server",
        "//play.example.com/metaserver-ws",
        "bad:port/metaserver-ws",
        "play.example.com:0/metaserver-ws",
    ] {
        assert!(
            normalize_web_bridge_base(bad, Some(&https)).is_err(),
            "expected rejection for {bad:?}"
        );
    }

    assert!(normalize_web_bridge_base("/metaserver-ws", None).is_err());
    assert!(
        normalize_web_bridge_base(
            "/metaserver-ws",
            Some(&WebOrigin::from_location("https:", ""))
        )
        .is_err()
    );
}

#[test]
fn bridge_urls_build_login_room_and_encoded_game_routes() {
    let https = https_origin();
    let http = http_origin();

    assert_eq!(
        web_bridge_login_url("/metaserver-ws", Some(&https)).unwrap(),
        "wss://play.example.com/metaserver-ws/login"
    );
    assert_eq!(
        web_bridge_room_url("ws://127.0.0.1:8080/metaserver-ws/", None, 0).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws/room/0"
    );
    assert_eq!(
        web_bridge_room_url("/metaserver-ws", Some(&http), 12).unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws/room/12"
    );
    assert_eq!(
        web_bridge_game_url("/metaserver-ws", Some(&https), "127.0.0.1:3453").unwrap(),
        "wss://play.example.com/metaserver-ws/game?target=127.0.0.1%3A3453"
    );
    assert_eq!(
        web_bridge_game_url(
            "ws://127.0.0.1:8080/metaserver-ws",
            None,
            "game.example.com:3453"
        )
        .unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws/game?target=game.example.com%3A3453"
    );
    assert_eq!(
        web_bridge_game_url("ws://127.0.0.1:8080/metaserver-ws", None, "[::1]:3453").unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws/game?target=%5B%3A%3A1%5D%3A3453"
    );
    assert_eq!(
        web_bridge_game_url("ws://127.0.0.1:8080/metaserver-ws", None, "a&b=c?d#e%f g").unwrap(),
        "ws://127.0.0.1:8080/metaserver-ws/game?target=a%26b%3Dc%3Fd%23e%25f%20g"
    );
    assert!(web_bridge_game_url("/metaserver-ws", Some(&https), "").is_err());
    assert!(web_bridge_game_url("/metaserver-ws", Some(&https), "   ").is_err());
}

#[test]
fn host_port_round_trip_preserves_bridge_urls_through_session_parser() {
    let https = https_origin();
    let http = http_origin();

    let cases = [
        (
            "wss://play.example.com/metaserver-ws",
            Some(&https),
            "wss://play.example.com/metaserver-ws/login",
        ),
        (
            "ws://127.0.0.1:8080/metaserver-ws",
            Some(&http),
            "ws://127.0.0.1:8080/metaserver-ws/login",
        ),
        (
            "/metaserver-ws",
            Some(&https),
            "wss://play.example.com/metaserver-ws/login",
        ),
        (
            "127.0.0.1:8080/metaserver-ws",
            Some(&http),
            "ws://127.0.0.1:8080/metaserver-ws/login",
        ),
        (
            "127.0.0.1:8080",
            Some(&http),
            "ws://127.0.0.1:8080/metaserver-ws/login",
        ),
        (
            "play.example.com",
            Some(&https),
            "wss://play.example.com/metaserver-ws/login",
        ),
    ];

    for (raw, origin, expected) in cases {
        let (host, port) = parse_host_port(raw, DEFAULT_LOGIN_PORT);
        let spec = web_bridge_spec_from_host_port(&host, port);
        let login = web_bridge_login_url(&spec, origin).unwrap();
        assert_eq!(login, expected, "raw={raw:?} host={host:?} port={port}");
    }
}

#[test]
fn web_direct_server_selects_demo_or_metaserver_mode() {
    assert_eq!(
        web_direct_server(None, "play.example.com"),
        Some(Text(b"play.example.com".to_vec()))
    );
    assert_eq!(
        web_direct_server(Some(""), "play.example.com"),
        Some(Text(b"play.example.com".to_vec()))
    );
    assert_eq!(
        web_direct_server(Some("   "), "play.example.com"),
        Some(Text(b"play.example.com".to_vec()))
    );
    assert_eq!(
        web_direct_server(Some("/metaserver-ws"), "play.example.com"),
        None
    );
    assert_eq!(
        web_direct_server(
            Some("wss://play.example.com/metaserver-ws"),
            "play.example.com"
        ),
        None
    );
}

#[test]
fn cli_accepts_metaserver_bridge_host_values() {
    for value in [
        "/metaserver-ws",
        "ws://127.0.0.1:8080/metaserver-ws",
        "wss://play.example.com/metaserver-ws",
    ] {
        let parsed = Args::try_parse_from(["mandrake", "--metaserver-host", value]).unwrap();
        assert_eq!(parsed.metaserver_host(), Some(value));
    }
    let default_args = Args::try_parse_from(["mandrake"]).unwrap();
    assert_eq!(default_args.metaserver_host(), None);
    assert!(Args::try_parse_from(["mandrake", "--metaserver-host", ""]).is_err());
}

#[test]
fn validate_http_url_gates_browser_open_url() {
    assert_eq!(
        validate_http_url(&Text(b" https://bagrada.net/stats ".to_vec())).unwrap(),
        "https://bagrada.net/stats"
    );
    assert_eq!(
        validate_http_url(&Text(b"http://127.0.0.1:8080/info".to_vec())).unwrap(),
        "http://127.0.0.1:8080/info"
    );
    assert_eq!(
        validate_http_url(&Text(b"http://[::1]:8080/info".to_vec())).unwrap(),
        "http://[::1]:8080/info"
    );
    let max_ok = format!("https://example.com/{}", "a".repeat(2048 - 20));
    assert_eq!(max_ok.len(), 2048);
    assert_eq!(
        validate_http_url(&Text(max_ok.as_bytes().to_vec())).unwrap(),
        max_ok
    );

    let too_long = format!("https://example.com/{}", "a".repeat(2049 - 20));
    assert_eq!(too_long.len(), 2049);
    assert!(validate_http_url(&Text(too_long.as_bytes().to_vec())).is_err());

    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "ws://127.0.0.1:8080",
        "",
        "   ",
        "http://",
        "https://",
        "http:///path",
        "https://?query=1",
        "https://#frag",
        "http://:8080/path",
        "http://[]/path",
        "http://user@/path",
        "https://example.com/with space",
        "https://example.com/with\ttab",
        "https://example.com/with\nnewline",
        "https://example.com/with\rreturn",
        "https://example.com/with\x00nul",
        "https://example.com/with\x7fdel",
        "\nhttps://example.com/leading-nl",
        "https://example.com/trailing-cr\r",
    ] {
        assert!(
            validate_http_url(&Text(bad.as_bytes().to_vec())).is_err(),
            "expected rejection for {bad:?}"
        );
    }
}
