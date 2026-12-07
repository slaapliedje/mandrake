use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use mandrake_common::report::{
    CHALLENGE_TTL_SECS, ChallengePayload, MAX_FILM_BYTES, MAX_MAC_HEX_BYTES, MAX_NONCE_HEX_BYTES,
    MAX_SCREENSHOT_BYTES, PowChallenge, ReportAttachments, ReportSubmission, base64_decode_bounded,
    hex_encode, sign_challenge, validate_film_bytes, validate_screenshot_magic,
    validate_submission, verify_challenge_payload,
};
use serde::Serialize;

use crate::config::ReportsConfig;
use crate::decompress::{DecompressError, MAX_GZIP_RATIO, decompress_gzip_bounded};
use crate::http::{
    ContentLengthError, HttpRequest, HttpResponse, ReadBodyError, ReadHeadError, parse_request,
    read_body_within, read_head_within, write_response, write_response_nonblocking,
};
use crate::limits::{ConnectionSemaphore, RateLimiter, SpentNonces, extract_client_ip};
use crate::storage::{
    DecodedAttachments, DecodedFilm, DecodedScreenshot, StorageError, StorageManager, StoreOutcome,
};
use crate::sys::{
    Clock, DiskSpaceProbe, LogSink, OsDiskSpaceProbe, StdoutLogSink, SystemClock, fill_random,
};

const PATH_HEALTHZ: &str = "/api/v1/reports/healthz";
const PATH_CHALLENGE: &str = "/api/v1/reports/challenge";
const PATH_REPORTS: &str = "/api/v1/reports";
const MAX_SCREENSHOT_DIM: u32 = 16_384;
const GZIP_MAGIC: &[u8; 2] = b"\x1f\x8b";

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct ServerHooks {
    pub disk_probe: Arc<dyn DiskSpaceProbe>,
    pub clock: Arc<dyn Clock>,
    pub log_sink: Arc<dyn LogSink>,
}

impl Default for ServerHooks {
    fn default() -> Self {
        Self {
            disk_probe: Arc::new(OsDiskSpaceProbe),
            clock: Arc::new(SystemClock),
            log_sink: Arc::new(StdoutLogSink),
        }
    }
}

struct ServerState {
    config: ReportsConfig,
    ephemeral_secret: [u8; 32],
    semaphore: Arc<ConnectionSemaphore>,
    rate_limiter: Mutex<RateLimiter>,
    spent_nonces: Mutex<SpentNonces>,
    storage: Mutex<StorageManager>,
    clock: Arc<dyn Clock>,
    log_sink: Arc<dyn LogSink>,
    shutdown: AtomicBool,
}

impl ServerState {
    fn new(config: ReportsConfig, hooks: ServerHooks) -> io::Result<Arc<Self>> {
        config
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

        let mut ephemeral_secret = [0u8; 32];
        fill_random(&mut ephemeral_secret)?;
        let mut ip_salt = [0u8; 32];
        fill_random(&mut ip_salt)?;

        let now_unix = hooks.clock.now_unix();
        let storage = StorageManager::open(
            &config,
            Arc::clone(&hooks.disk_probe),
            Arc::clone(&hooks.log_sink),
            now_unix,
        )?;

        let rate_limiter = RateLimiter::new(
            ip_salt,
            config.ip_limit_10m,
            config.ip_limit_24h,
            config.global_limit_1h,
            config.global_limit_24h,
        );

        let semaphore = ConnectionSemaphore::new(config.max_connections);

        Ok(Arc::new(Self {
            config,
            ephemeral_secret,
            semaphore,
            rate_limiter: Mutex::new(rate_limiter),
            spent_nonces: Mutex::new(SpentNonces::new()),
            storage: Mutex::new(storage),
            clock: hooks.clock,
            log_sink: hooks.log_sink,
            shutdown: AtomicBool::new(false),
        }))
    }
}

pub struct ReportsServer {
    local_addr: SocketAddr,
    state: Arc<ServerState>,
    accept_thread: Option<JoinHandle<()>>,
}

impl ReportsServer {
    pub fn spawn(config: ReportsConfig) -> io::Result<Self> {
        Self::spawn_with_hooks(config, ServerHooks::default())
    }

    pub fn spawn_with_hooks(config: ReportsConfig, hooks: ServerHooks) -> io::Result<Self> {
        let listen = if config.listen.is_empty() {
            "127.0.0.1:0".to_owned()
        } else {
            config.listen.clone()
        };
        let state = ServerState::new(config, hooks)?;
        let listener = TcpListener::bind(&listen)?;
        let local_addr = listener.local_addr()?;

        let accept_state = Arc::clone(&state);
        let accept_thread = thread::Builder::new()
            .name("mandrake-reports-accept".to_owned())
            .spawn(move || accept_loop(listener, accept_state))?;

        Ok(Self {
            local_addr,
            state,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.state.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        let wake_addr = match self.local_addr.ip() {
            IpAddr::V4(v4) if v4.is_unspecified() => {
                SocketAddr::from(([127, 0, 0, 1], self.local_addr.port()))
            }
            IpAddr::V6(v6) if v6.is_unspecified() => {
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], self.local_addr.port()))
            }
            _ => self.local_addr,
        };
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(200));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ReportsServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

pub fn spawn_server(config: ReportsConfig) -> io::Result<ReportsServer> {
    ReportsServer::spawn(config)
}

pub fn run_blocking(config: ReportsConfig) -> io::Result<()> {
    let hooks = ServerHooks::default();
    let listen = config.listen.clone();
    let state = ServerState::new(config, hooks)?;
    let listener = TcpListener::bind(&listen)?;
    let bound = listener.local_addr()?;
    state.log_sink.log_line(&format!(
        "mandrake_reports: listening on {bound} data_dir={}",
        state.config.data_dir.display()
    ));
    accept_loop(listener, state);
    Ok(())
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    let busy_bytes = HttpResponse::json(503, "Service Unavailable", br#"{"error":"server busy"}"#)
        .with_header("Retry-After", "5")
        .to_bytes();
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    for incoming in listener.incoming() {
        if state.shutdown.load(Ordering::Acquire) {
            break;
        }
        let mut stream = match incoming {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if state.shutdown.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        if state.shutdown.load(Ordering::Acquire) {
            break;
        }
        workers.retain(|h| !h.is_finished());

        let Some(guard) = state.semaphore.try_acquire() else {
            write_response_nonblocking(&mut stream, &busy_bytes);
            continue;
        };

        let peer = stream
            .peer_addr()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
        let worker_state = Arc::clone(&state);

        let spawned = thread::Builder::new()
            .name("mandrake-reports-conn".to_owned())
            .spawn(move || {
                let _guard = guard;
                handle_connection(stream, peer, &worker_state);
            });
        if let Ok(handle) = spawned {
            workers.push(handle);
        }
    }

    for handle in workers {
        let _ = handle.join();
    }
}

fn handle_connection(mut stream: TcpStream, peer: SocketAddr, state: &ServerState) {
    let (head, early) = match read_head_within(
        &mut stream,
        state.config.max_header_bytes,
        state.config.header_timeout,
    ) {
        Ok(pair) => pair,
        Err(ReadHeadError::HeaderTooLarge) => {
            let resp = HttpResponse::json(
                431,
                "Request Header Fields Too Large",
                br#"{"error":"headers too large"}"#,
            );
            write_response(&mut stream, &resp, state.config.write_timeout);
            return;
        }
        Err(ReadHeadError::TimedOut) => {
            let resp = HttpResponse::json(408, "Request Timeout", br#"{"error":"header timeout"}"#);
            write_response(&mut stream, &resp, state.config.write_timeout);
            return;
        }
        Err(ReadHeadError::Closed | ReadHeadError::Io(_)) => return,
    };

    let req = match parse_request(&head) {
        Ok(r) => r,
        Err(_) => {
            let resp = HttpResponse::json(400, "Bad Request", br#"{"error":"malformed request"}"#);
            write_response(&mut stream, &resp, state.config.write_timeout);
            return;
        }
    };

    let resp = dispatch(&mut stream, peer, &req, early, state);
    write_response(&mut stream, &resp, state.config.write_timeout);
}

fn dispatch(
    stream: &mut TcpStream,
    peer: SocketAddr,
    req: &HttpRequest,
    early: Vec<u8>,
    state: &ServerState,
) -> HttpResponse {
    match req.path.as_str() {
        PATH_HEALTHZ => {
            if req.method != "GET" {
                return method_not_allowed("GET");
            }
            HttpResponse::json(200, "OK", br#"{"status":"ok"}"#)
        }
        PATH_CHALLENGE => {
            if req.method != "GET" {
                return method_not_allowed("GET");
            }
            handle_challenge(req, state)
        }
        PATH_REPORTS => {
            if req.method != "POST" {
                return method_not_allowed("POST");
            }
            handle_post_report(stream, peer, req, early, state)
        }
        _ => HttpResponse::json(404, "Not Found", br#"{"error":"not found"}"#),
    }
}

fn method_not_allowed(allow: &str) -> HttpResponse {
    HttpResponse::json(
        405,
        "Method Not Allowed",
        br#"{"error":"method not allowed"}"#,
    )
    .with_header("Allow", allow)
}

fn attach_allowed_origin(resp: HttpResponse, matched_origin: Option<&str>) -> HttpResponse {
    if let Some(origin) = matched_origin {
        resp.with_header("Access-Control-Allow-Origin", origin)
            .with_header("Vary", "Origin")
    } else {
        resp
    }
}

fn handle_challenge(req: &HttpRequest, state: &ServerState) -> HttpResponse {
    let matched_origin = req
        .header("origin")
        .filter(|o| state.config.is_origin_allowed(o));
    let mut nonce_bytes = [0u8; 16];
    if fill_random(&mut nonce_bytes).is_err() {
        return HttpResponse::json(
            500,
            "Internal Server Error",
            br#"{"error":"entropy unavailable"}"#,
        );
    }
    let nonce = hex_encode(&nonce_bytes);
    let issued_at = state.clock.now_unix();
    let difficulty = state.config.pow_difficulty;
    let mac = sign_challenge(&state.ephemeral_secret, &nonce, issued_at, difficulty);
    let challenge = PowChallenge {
        nonce,
        issued_at,
        difficulty,
        mac,
    };
    let body = serde_json::to_vec(&challenge).unwrap_or_else(|_| b"{}".to_vec());
    attach_allowed_origin(HttpResponse::json(200, "OK", body), matched_origin)
}

#[derive(Serialize)]
struct AcceptedBody<'a> {
    report_id: &'a str,
    deduplicated: bool,
}

fn handle_post_report(
    stream: &mut TcpStream,
    peer: SocketAddr,
    req: &HttpRequest,
    early: Vec<u8>,
    state: &ServerState,
) -> HttpResponse {
    let matched_origin = if let Some(origin) = req.header("origin") {
        if !state.config.is_origin_allowed(origin) {
            return HttpResponse::json(403, "Forbidden", br#"{"error":"origin not allowed"}"#);
        }
        Some(origin)
    } else {
        None
    };

    let finish = |resp: HttpResponse| attach_allowed_origin(resp, matched_origin);

    if !req.is_json_content_type() {
        return finish(HttpResponse::json(
            415,
            "Unsupported Media Type",
            br#"{"error":"content-type must be application/json"}"#,
        ));
    }

    if req.has_header("transfer-encoding") {
        return finish(HttpResponse::json(
            411,
            "Length Required",
            br#"{"error":"transfer-encoding not supported"}"#,
        ));
    }

    let content_length = match req.content_length() {
        Ok(Some(len)) => len,
        Ok(None) => {
            return finish(HttpResponse::json(
                411,
                "Length Required",
                br#"{"error":"content-length required"}"#,
            ));
        }
        Err(ContentLengthError::Invalid) => {
            return finish(HttpResponse::json(
                400,
                "Bad Request",
                br#"{"error":"invalid content-length"}"#,
            ));
        }
    };

    if content_length == 0 {
        return finish(HttpResponse::json(
            400,
            "Bad Request",
            br#"{"error":"empty body"}"#,
        ));
    }

    if content_length > state.config.max_body_bytes {
        return finish(HttpResponse::json(
            413,
            "Payload Too Large",
            br#"{"error":"payload too large"}"#,
        ));
    }

    let is_gzip = match req.header("content-encoding") {
        None => false,
        Some(enc) if enc.eq_ignore_ascii_case("identity") => false,
        Some(enc) if enc.eq_ignore_ascii_case("gzip") => true,
        Some(_) => {
            return finish(HttpResponse::json(
                415,
                "Unsupported Media Type",
                br#"{"error":"unsupported content-encoding"}"#,
            ));
        }
    };

    let now_unix = state.clock.now_unix();
    let client_ip = extract_client_ip(
        peer.ip(),
        req.header("cf-connecting-ip"),
        state.config.trust_cf_header,
    );
    {
        let mut rl = lock_recover(&state.rate_limiter);
        if let Err(retry_after) = rl.check_and_record_ip(client_ip, now_unix) {
            return finish(
                HttpResponse::json(
                    429,
                    "Too Many Requests",
                    br#"{"error":"rate limit exceeded"}"#,
                )
                .with_header("Retry-After", retry_after.to_string()),
            );
        }
    }

    let raw_body = match read_body_within(stream, early, content_length, state.config.body_timeout)
    {
        Ok(b) => b,
        Err(ReadBodyError::TimedOut) => {
            return finish(HttpResponse::json(
                408,
                "Request Timeout",
                br#"{"error":"body timeout"}"#,
            ));
        }
        Err(ReadBodyError::Incomplete | ReadBodyError::Io(_)) => {
            return finish(HttpResponse::json(
                400,
                "Bad Request",
                br#"{"error":"incomplete body"}"#,
            ));
        }
    };

    let json_bytes = if is_gzip {
        match decompress_gzip_bounded(
            &raw_body,
            state.config.max_uncompressed_bytes,
            MAX_GZIP_RATIO,
        ) {
            Ok(bytes) => bytes,
            Err(DecompressError::TooLarge | DecompressError::RatioExceeded) => {
                return finish(HttpResponse::json(
                    413,
                    "Payload Too Large",
                    br#"{"error":"decompressed payload too large"}"#,
                ));
            }
            Err(DecompressError::InvalidGzip) => {
                return finish(HttpResponse::json(
                    400,
                    "Bad Request",
                    br#"{"error":"invalid gzip payload"}"#,
                ));
            }
        }
    } else {
        if raw_body.len() > state.config.max_uncompressed_bytes {
            return finish(HttpResponse::json(
                413,
                "Payload Too Large",
                br#"{"error":"payload too large"}"#,
            ));
        }
        raw_body
    };

    let mut submission: ReportSubmission = match serde_json::from_slice(&json_bytes) {
        Ok(s) => s,
        Err(_) => {
            return finish(HttpResponse::json(
                400,
                "Bad Request",
                br#"{"error":"invalid report json"}"#,
            ));
        }
    };

    if state.config.pow_difficulty > 0 {
        let Some(challenge) = &submission.challenge else {
            return finish(HttpResponse::json(
                403,
                "Forbidden",
                br#"{"error":"challenge required"}"#,
            ));
        };
        if !has_valid_challenge_shape(challenge)
            || verify_challenge_payload(
                &state.ephemeral_secret,
                challenge,
                now_unix,
                CHALLENGE_TTL_SECS,
                state.config.pow_difficulty,
            )
            .is_err()
        {
            return finish(HttpResponse::json(
                403,
                "Forbidden",
                br#"{"error":"invalid challenge"}"#,
            ));
        }
        let expires_at = challenge.issued_at.saturating_add(CHALLENGE_TTL_SECS);
        let fresh = lock_recover(&state.spent_nonces).check_and_mark(
            &challenge.nonce,
            now_unix,
            expires_at,
        );
        if !fresh {
            return finish(HttpResponse::json(
                403,
                "Forbidden",
                br#"{"error":"challenge already used"}"#,
            ));
        }
    }

    {
        let mut rl = lock_recover(&state.rate_limiter);
        if let Err(retry_after) = rl.check_and_record_global(now_unix) {
            return finish(
                HttpResponse::json(
                    429,
                    "Too Many Requests",
                    br#"{"error":"rate limit exceeded"}"#,
                )
                .with_header("Retry-After", retry_after.to_string()),
            );
        }
    }

    let raw_attachments = submission.attachments.take();
    if validate_submission(&submission).is_err() {
        return finish(HttpResponse::json(
            422,
            "Unprocessable Entity",
            br#"{"error":"report validation failed"}"#,
        ));
    }

    let attachments = match validate_and_decode_attachments(raw_attachments.as_ref()) {
        Ok(a) => a,
        Err(AttachmentError::TooLarge) => {
            return finish(HttpResponse::json(
                413,
                "Payload Too Large",
                br#"{"error":"attachment too large"}"#,
            ));
        }
        Err(AttachmentError::Invalid) => {
            return finish(HttpResponse::json(
                422,
                "Unprocessable Entity",
                br#"{"error":"invalid attachment"}"#,
            ));
        }
    };

    let outcome = {
        let mut storage = lock_recover(&state.storage);
        storage.persist(&submission, &attachments, now_unix)
    };

    match outcome {
        Ok(StoreOutcome::Stored {
            report_id,
            log_line,
        }) => {
            state.log_sink.log_line(&log_line);
            let body = serde_json::to_vec(&AcceptedBody {
                report_id: &report_id,
                deduplicated: false,
            })
            .unwrap_or_else(|_| b"{}".to_vec());
            finish(HttpResponse::json(201, "Created", body))
        }
        Ok(StoreOutcome::Deduplicated {
            report_id,
            log_line,
        }) => {
            state.log_sink.log_line(&log_line);
            let body = serde_json::to_vec(&AcceptedBody {
                report_id: &report_id,
                deduplicated: true,
            })
            .unwrap_or_else(|_| b"{}".to_vec());
            finish(HttpResponse::json(202, "Accepted", body))
        }
        Err(StorageError::QuotaExceeded(_)) => finish(HttpResponse::json(
            507,
            "Insufficient Storage",
            br#"{"error":"storage full"}"#,
        )),
        Err(StorageError::Io(_)) => finish(HttpResponse::json(
            500,
            "Internal Server Error",
            br#"{"error":"storage write failed"}"#,
        )),
    }
}

fn has_valid_challenge_shape(ch: &ChallengePayload) -> bool {
    is_valid_hex_token(&ch.nonce, MAX_NONCE_HEX_BYTES)
        && is_valid_hex_token(&ch.mac, MAX_MAC_HEX_BYTES)
}

fn is_valid_hex_token(s: &str, max_bytes: usize) -> bool {
    !s.is_empty()
        && s.len() <= max_bytes
        && s.len().is_multiple_of(2)
        && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, PartialEq, Eq)]
enum AttachmentError {
    TooLarge,
    Invalid,
}

fn validate_and_decode_attachments(
    attachments: Option<&ReportAttachments>,
) -> Result<DecodedAttachments, AttachmentError> {
    let Some(att) = attachments else {
        return Ok(DecodedAttachments {
            film: None,
            screenshot: None,
        });
    };

    let film = if let Some(f) = &att.film {
        if !matches!(f.game.as_str(), "myth2" | "tfl" | "myth3") {
            return Err(AttachmentError::Invalid);
        }
        let raw = match f.encoding.as_str() {
            "base64" => {
                let decoded = base64_decode_bounded(&f.data, MAX_FILM_BYTES)
                    .map_err(|_| AttachmentError::Invalid)?;
                validate_film_bytes(&f.game, &decoded).map_err(|_| AttachmentError::Invalid)?;
                decoded
            }
            "gzip+base64" => {
                let gz = base64_decode_bounded(&f.data, MAX_FILM_BYTES)
                    .map_err(|_| AttachmentError::Invalid)?;
                if gz.len() < 18 || !gz.starts_with(GZIP_MAGIC) {
                    return Err(AttachmentError::Invalid);
                }
                let inflated = decompress_gzip_bounded(&gz, MAX_FILM_BYTES, MAX_GZIP_RATIO)
                    .map_err(|e| match e {
                        DecompressError::TooLarge | DecompressError::RatioExceeded => {
                            AttachmentError::TooLarge
                        }
                        DecompressError::InvalidGzip => AttachmentError::Invalid,
                    })?;
                validate_film_bytes(&f.game, &inflated).map_err(|_| AttachmentError::Invalid)?;
                inflated
            }
            _ => return Err(AttachmentError::Invalid),
        };
        Some(DecodedFilm {
            game: f.game.clone(),
            bytes: raw,
        })
    } else {
        None
    };

    let screenshot = if let Some(s) = &att.screenshot {
        if s.encoding != "base64"
            || s.width == 0
            || s.height == 0
            || s.width > MAX_SCREENSHOT_DIM
            || s.height > MAX_SCREENSHOT_DIM
        {
            return Err(AttachmentError::Invalid);
        }
        let bytes = base64_decode_bounded(&s.data, MAX_SCREENSHOT_BYTES)
            .map_err(|_| AttachmentError::Invalid)?;
        validate_screenshot_magic(&s.format, &bytes).map_err(|_| AttachmentError::Invalid)?;
        Some(DecodedScreenshot {
            format: s.format.clone(),
            width: s.width,
            height: s.height,
            bytes,
        })
    } else {
        None
    };

    Ok(DecodedAttachments { film, screenshot })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU64;

    use mandrake_common::report::{
        BuildInfo, EnvironmentInfo, FilmAttachment, ReportKind, ReportSurface, SCHEMA_VERSION,
        ScreenshotAttachment, SessionTelemetry, base64_encode, compute_signature,
    };

    use super::*;

    struct FixedDiskProbe(u64);

    impl DiskSpaceProbe for FixedDiskProbe {
        fn free_bytes(&self, _path: &Path) -> io::Result<u64> {
            Ok(self.0)
        }
    }

    struct FixedClock(u64);

    impl Clock for FixedClock {
        fn now_unix(&self) -> u64 {
            self.0
        }
    }

    struct NullLogSink;

    impl LogSink for NullLogSink {
        fn log_line(&self, _line: &str) {}
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "mandrake-reports-server-{}-{id}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn minimal_submission() -> ReportSubmission {
        ReportSubmission {
            schema_version: SCHEMA_VERSION,
            challenge: None,
            kind: ReportKind::Panic,
            signature: compute_signature(
                ReportKind::Panic,
                Some("myth2"),
                Some("src/test.rs:1:1"),
                Some("poison recovery test"),
            ),
            build: BuildInfo {
                version: "0.1.0".to_owned(),
                commit: "abcdef123".to_owned(),
                profile: "release".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                surface: ReportSurface::DesktopStandalone,
            },
            environment: EnvironmentInfo::default(),
            session: SessionTelemetry {
                game: Some("myth2".to_owned()),
                ..SessionTelemetry::default()
            },
            failure: None,
            user: None,
            log_tail: None,
            config_toml: None,
            attachments: None,
        }
    }

    #[test]
    fn poisoned_mutexes_recover_cleanly_and_serve_requests() {
        let dir = TempDir::new("poison");
        let cfg = ReportsConfig {
            listen: "127.0.0.1:0".to_owned(),
            data_dir: dir.0.clone(),
            pow_difficulty: 8,
            min_free_bytes: 1,
            ..ReportsConfig::default()
        };
        let server = ReportsServer::spawn_with_hooks(
            cfg,
            ServerHooks {
                disk_probe: Arc::new(FixedDiskProbe(10 * 1024 * 1024)),
                clock: Arc::new(FixedClock(1_796_474_101)),
                log_sink: Arc::new(NullLogSink),
            },
        )
        .unwrap();

        let state = Arc::clone(&server.state);
        let _ = thread::spawn({
            let s = Arc::clone(&state);
            move || {
                let _g = s.rate_limiter.lock().unwrap();
                panic!("poison rate_limiter");
            }
        })
        .join();
        let _ = thread::spawn({
            let s = Arc::clone(&state);
            move || {
                let _g = s.spent_nonces.lock().unwrap();
                panic!("poison spent_nonces");
            }
        })
        .join();
        let _ = thread::spawn({
            let s = Arc::clone(&state);
            move || {
                let _g = s.storage.lock().unwrap();
                panic!("poison storage");
            }
        })
        .join();

        assert!(state.rate_limiter.is_poisoned());
        assert!(state.spent_nonces.is_poisoned());
        assert!(state.storage.is_poisoned());

        let addr = server.local_addr();
        let ch_req = b"GET /api/v1/reports/challenge HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let mut s1 = TcpStream::connect(addr).unwrap();
        s1.write_all(ch_req).unwrap();
        let mut raw_ch = Vec::new();
        s1.read_to_end(&mut raw_ch).unwrap();
        let split = raw_ch.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let challenge: PowChallenge = serde_json::from_slice(&raw_ch[split + 4..]).unwrap();

        let mut sub = minimal_submission();
        sub.challenge = Some(challenge.solve());
        let body = serde_json::to_vec(&sub).unwrap();
        let post_head = format!(
            "POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut s2 = TcpStream::connect(addr).unwrap();
        s2.write_all(post_head.as_bytes()).unwrap();
        s2.write_all(&body).unwrap();
        let mut raw_post = Vec::new();
        s2.read_to_end(&mut raw_post).unwrap();
        let head = std::str::from_utf8(&raw_post[..raw_post.len().min(32)]).unwrap();
        assert!(
            head.starts_with("HTTP/1.1 201 Created"),
            "unexpected response: {head:?}"
        );

        server.shutdown();
    }

    #[test]
    fn single_pass_attachment_validator_rejects_bad_dims_and_bad_game() {
        let bad_dims = ReportAttachments {
            film: None,
            screenshot: Some(ScreenshotAttachment {
                format: "png".to_owned(),
                width: 0,
                height: 720,
                encoding: "base64".to_owned(),
                data: base64_encode(b"\x89PNG\r\n\x1a\nvalid"),
            }),
        };
        assert_eq!(
            validate_and_decode_attachments(Some(&bad_dims)).unwrap_err(),
            AttachmentError::Invalid
        );

        let bad_game = ReportAttachments {
            film: Some(FilmAttachment {
                game: "doom".to_owned(),
                encoding: "base64".to_owned(),
                data: base64_encode(b"fake"),
            }),
            screenshot: None,
        };
        assert_eq!(
            validate_and_decode_attachments(Some(&bad_game)).unwrap_err(),
            AttachmentError::Invalid
        );
    }

    #[test]
    fn challenge_shape_rejects_oversized_or_non_hex_tokens() {
        let oversized = ChallengePayload {
            nonce: "aa".repeat(MAX_NONCE_HEX_BYTES),
            issued_at: 1,
            difficulty: 16,
            mac: "bb".repeat(32),
            solution: 0,
        };
        assert!(!has_valid_challenge_shape(&oversized));

        let non_hex = ChallengePayload {
            nonce: "zz".repeat(16),
            issued_at: 1,
            difficulty: 16,
            mac: "bb".repeat(32),
            solution: 0,
        };
        assert!(!has_valid_challenge_shape(&non_hex));

        let valid_shape = ChallengePayload {
            nonce: "aa".repeat(16),
            issued_at: 1,
            difficulty: 16,
            mac: "bb".repeat(32),
            solution: 0,
        };
        assert!(has_valid_challenge_shape(&valid_shape));
    }
}
