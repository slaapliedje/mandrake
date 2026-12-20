use mandrake_conf::format_room_invite_links;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_conf::{InviteTarget, format_authority, format_host_port, validate_room_code};

#[cfg(not(target_arch = "wasm32"))]
const MAX_ROOM_API_BYTES: u64 = 16 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const INVITE_DIALOG_TITLE: &str = "Join Multiplayer Game";

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    bare.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn build_room_resolve_url(
    host: &str,
    http_port: Option<u16>,
    room: &str,
    allow_insecure_loopback_http: bool,
) -> Result<(String, bool), String> {
    let room = validate_room_code(room).map_err(|e| e.to_string())?;
    let use_http_loopback = allow_insecure_loopback_http && is_loopback_host(host);
    let scheme = if use_http_loopback { "http" } else { "https" };
    let authority = format_authority(host, http_port);
    Ok((
        format!("{scheme}://{authority}/api/rooms/{room}"),
        use_http_loopback,
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn format_confirmation_message(target: &InviteTarget) -> String {
    match target {
        InviteTarget::Room {
            host,
            http_port,
            room,
            ..
        } => {
            let authority = format_authority(host, *http_port);
            format!(
                "Join multiplayer room '{room}' on {authority}?\n\n\
                 Mandrake will query {authority} over the network and connect to its game lobby."
            )
        }
        InviteTarget::DirectTcp { host, port } => {
            let addr = format_host_port(host, *port);
            format!(
                "Join multiplayer server at {addr}?\n\n\
                 Mandrake will connect directly to {addr}."
            )
        }
    }
}

pub(crate) fn format_console_invite_links(host: &str, room: &str) -> Result<String, String> {
    let (https_url, deep_url) =
        format_room_invite_links(host, room, false).map_err(|e| e.to_string())?;
    Ok(format!(
        "Invite link: {https_url}\nDesktop link: {deep_url}"
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn handle_open_url_startup(
    raw_url: &str,
    allow_insecure_loopback_http: bool,
) -> anyhow::Result<Option<String>> {
    let target = InviteTarget::parse(raw_url.trim()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let allow_stdin = std::io::IsTerminal::is_terminal(&std::io::stdin());
    let message = format_confirmation_message(&target);
    let confirmed = os_confirm_dialog(INVITE_DIALOG_TITLE, &message, allow_stdin)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    if !confirmed {
        tracing::info!("invite: cancelled by user ({raw_url})");
        return Ok(None);
    }
    let addr = resolve_invite_target(&target, allow_insecure_loopback_http)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    tracing::info!("invite: resolved {raw_url} -> {addr}");
    Ok(Some(addr))
}

#[cfg(test)]
fn confirm_invite_with<F>(target: &InviteTarget, prompt: F) -> bool
where
    F: FnOnce(&str, &str) -> bool,
{
    let message = format_confirmation_message(target);
    prompt(INVITE_DIALOG_TITLE, &message)
}

#[cfg(test)]
fn confirm_and_resolve_with<F, R>(
    raw_url: &str,
    allow_insecure_loopback_http: bool,
    prompt: F,
    resolver: R,
) -> Result<Option<String>, String>
where
    F: FnOnce(&str, &str) -> bool,
    R: FnOnce(&InviteTarget, bool) -> Result<String, String>,
{
    let target = InviteTarget::parse(raw_url.trim()).map_err(|e| e.to_string())?;
    if !confirm_invite_with(&target, prompt) {
        return Ok(None);
    }
    resolver(&target, allow_insecure_loopback_http).map(Some)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_invite_target(
    target: &InviteTarget,
    allow_insecure_loopback_http: bool,
) -> Result<String, String> {
    match target {
        InviteTarget::DirectTcp { host, port } => Ok(format_host_port(host, *port)),
        InviteTarget::Room {
            host,
            http_port,
            room,
            insecure_http,
        } => {
            let allow_http = allow_insecure_loopback_http || *insecure_http;
            let (url, use_http_loopback) =
                build_room_resolve_url(host, *http_port, room, allow_http)?;
            let agent = build_invite_agent(use_http_loopback);
            let resp = agent
                .get(&url)
                .call()
                .map_err(|e| format!("failed to query room '{room}' at {url}: {e}"))?;
            let status = resp.status().as_u16();
            let body = crate::plugin_fetch::read_bounded_bytes(resp, MAX_ROOM_API_BYTES, None)?;
            if !matches!(status, 200 | 201) {
                return Err(extract_error_message(status, &body));
            }
            let resolved = mandrake_conf::parse_room_api_json(&body)?;
            Ok(format_host_port(host, resolved.port))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn extract_error_message(status: u16, body: &[u8]) -> String {
    if let Some(msg) = mandrake_conf::parse_room_api_error_message(body) {
        return format!("room request failed (HTTP {status}): {msg}");
    }
    format!("room request failed with HTTP {status}")
}

#[cfg(not(target_arch = "wasm32"))]
fn build_invite_agent(allow_loopback_http: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(std::time::Duration::from_secs(10)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(15)))
        .timeout_recv_body(Some(std::time::Duration::from_secs(10)))
        .user_agent("mandrake-invite-client")
        .build();
    let resolver = crate::plugin_fetch::SsrfSafeResolver {
        inner: ureq::unversioned::resolver::DefaultResolver::default(),
        allow_loopback: allow_loopback_http,
    };
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PendingInviteJoin {
    receiver: std::sync::mpsc::Receiver<Result<String, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingInviteJoin {
    pub(crate) fn start(target: InviteTarget, allow_insecure_loopback_http: bool) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("mandrake-invite".to_owned())
            .spawn(move || {
                let res = resolve_invite_target(&target, allow_insecure_loopback_http);
                let _ = tx.send(res);
            });
        Self { receiver: rx }
    }

    pub(crate) fn poll(&self) -> Option<Result<String, String>> {
        match self.receiver.try_recv() {
            Ok(res) => Some(res),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("invite resolution thread ended unexpectedly".to_owned()))
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sanitize_dialog_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn os_confirm_dialog(title: &str, message: &str, allow_stdin: bool) -> Result<bool, String> {
    if cfg!(test) {
        return Ok(false);
    }

    #[cfg(target_os = "windows")]
    {
        let _ = allow_stdin;
        Ok(windows_confirm_dialog(title, message))
    }

    #[cfg(target_os = "macos")]
    {
        let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let escaped_msg = sanitize_dialog_text(message)
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let script = format!(
            "display dialog \"{escaped_msg}\" with title \"{escaped_title}\" buttons {{\"Cancel\", \"Join\"}} default button \"Join\" cancel button \"Cancel\""
        );
        if let Ok(status) = std::process::Command::new("osascript")
            .args(["-e", &script])
            .status()
        {
            return Ok(status.success());
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let has_display =
            std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
        if has_display {
            let clean_title = sanitize_dialog_text(title);
            let clean_msg = sanitize_dialog_text(message);
            if let Ok(status) = std::process::Command::new("zenity")
                .args([
                    "--question",
                    "--no-markup",
                    "--title",
                    &clean_title,
                    "--text",
                    &clean_msg,
                    "--ok-label",
                    "Join",
                    "--cancel-label",
                    "Cancel",
                ])
                .status()
            {
                return Ok(status.success());
            }
            if let Ok(status) = std::process::Command::new("kdialog")
                .args(["--yesno", &clean_msg, "--title", &clean_title])
                .status()
            {
                return Ok(status.success());
            }
            if let Ok(status) = std::process::Command::new("yad")
                .args([
                    "--question",
                    "--title",
                    &clean_title,
                    "--text",
                    &clean_msg,
                    "--button=Join:0",
                    "--button=Cancel:1",
                ])
                .status()
            {
                return Ok(status.success());
            }
            if let Ok(status) = std::process::Command::new("xmessage")
                .args([
                    "-center",
                    "-title",
                    &clean_title,
                    "-buttons",
                    "Join:0,Cancel:1",
                    "-default",
                    "Cancel",
                    &clean_msg,
                ])
                .status()
            {
                return Ok(status.success());
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if allow_stdin {
            use std::io::{BufRead, Write};
            let mut stderr = std::io::stderr();
            let _ = writeln!(stderr, "\n{title}\n{message}");
            let _ = write!(stderr, "Proceed and connect? [y/N]: ");
            let _ = stderr.flush();
            let mut line = String::new();
            if std::io::stdin().lock().read_line(&mut line).is_ok() {
                let ans = line.trim();
                return Ok(ans.eq_ignore_ascii_case("y") || ans.eq_ignore_ascii_case("yes"));
            }
            return Ok(false);
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = std::process::Command::new("notify-send")
                .args([
                    "Mandrake Invite Link",
                    "Install zenity or kdialog to confirm mandrake:// invite links, or run mandrake --open-url from a terminal.",
                ])
                .status();
        }
        Err(
            "cannot display confirmation dialog for mandrake:// invite link (install zenity or kdialog, or run from an interactive terminal)"
                .to_owned(),
        )
    }
}

#[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
fn windows_confirm_dialog(title: &str, message: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONQUESTION: u32 = 0x0000_0020;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;
    const IDYES: i32 = 6;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> {
        std::ffi::OsStr::new(&sanitize_dialog_text(s))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let wide_title = to_wide(title);
    let wide_msg = to_wide(message);
    // SAFETY: `wide_msg` and `wide_title` are valid NUL-terminated UTF-16 strings for this call.
    let res = unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            wide_msg.as_ptr(),
            wide_title.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        )
    };
    res == IDYES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_room_resolve_url_enforces_https_except_explicit_loopback() {
        assert_eq!(
            build_room_resolve_url("play.example.com", None, "Dwarves42", false).unwrap(),
            (
                "https://play.example.com/api/rooms/dwarves42".to_owned(),
                false
            )
        );
        // Non-loopback host must NEVER downgrade to http:// even if flag is true.
        assert_eq!(
            build_room_resolve_url("play.example.com", Some(8443), "dwarves42", true).unwrap(),
            (
                "https://play.example.com:8443/api/rooms/dwarves42".to_owned(),
                false
            )
        );
        // Loopback uses HTTP only when explicitly opted in.
        assert_eq!(
            build_room_resolve_url("127.0.0.1", Some(8080), "dwarves42", true).unwrap(),
            ("http://127.0.0.1:8080/api/rooms/dwarves42".to_owned(), true)
        );
        assert_eq!(
            build_room_resolve_url("127.0.0.1", Some(8080), "dwarves42", false).unwrap(),
            (
                "https://127.0.0.1:8080/api/rooms/dwarves42".to_owned(),
                false
            )
        );
    }

    #[test]
    fn confirm_hook_blocks_network_until_user_accepts() {
        let mut resolved_called = false;
        let declined = confirm_and_resolve_with(
            "mandrake://join/play.example.com/dwarves42",
            false,
            |title, msg| {
                assert_eq!(title, "Join Multiplayer Game");
                assert!(msg.contains("dwarves42"));
                assert!(msg.contains("play.example.com"));
                false
            },
            |_target, _| {
                resolved_called = true;
                Ok("play.example.com:3453".to_owned())
            },
        )
        .unwrap();
        assert_eq!(declined, None);
        assert!(
            !resolved_called,
            "resolver must never execute if confirmation is declined"
        );

        let accepted = confirm_and_resolve_with(
            "mandrake://tcp/play.example.com:3459",
            false,
            |_title, msg| {
                assert!(msg.contains("play.example.com:3459"));
                true
            },
            resolve_invite_target,
        )
        .unwrap();
        assert_eq!(accepted.as_deref(), Some("play.example.com:3459"));
    }

    #[test]
    fn resolve_invite_target_queries_loopback_room_api_and_handles_errors() {
        use std::io::{Read, Write};
        use std::net::{Ipv4Addr, TcpListener};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            for _ in 0..2 {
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

        let ok_target = InviteTarget::parse(&format!(
            "mandrake://join/127.0.0.1:{}/dwarves42",
            addr.port()
        ))
        .unwrap();
        assert_eq!(
            resolve_invite_target(&ok_target, true).unwrap(),
            "127.0.0.1:3456"
        );

        let full_target = InviteTarget::parse(&format!(
            "mandrake://join/127.0.0.1:{}/fullroom",
            addr.port()
        ))
        .unwrap();
        let err = resolve_invite_target(&full_target, true).unwrap_err();
        assert!(err.contains("503"), "{err}");
        assert!(
            err.contains("All 8 game rooms are currently full."),
            "{err}"
        );

        srv.join().unwrap();
    }
}
