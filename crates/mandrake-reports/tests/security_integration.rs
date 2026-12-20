use std::collections::HashMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use mandrake_common::report::{
    ArchiveDigest, BuildInfo, EnvironmentInfo, FailureInfo, FilmAttachment, PowChallenge,
    ReportAttachments, ReportKind, ReportSubmission, ReportSurface, SCHEMA_VERSION,
    ScreenshotAttachment, SessionTelemetry, UserNote, base64_encode, compute_signature,
};
use mandrake_reports::limits::{MAX_IP_LRU_ENTRIES, RateLimiter};
use mandrake_reports::{
    Clock, DiskSpaceProbe, LogSink, ReportsConfig, ReportsServer, ServerHooks, spawn_server,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("mandrake-reports-test-{pid}-{id}-{tag}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct FakeClock {
    now: AtomicU64,
}

impl FakeClock {
    fn new(ts: u64) -> Arc<Self> {
        Arc::new(Self {
            now: AtomicU64::new(ts),
        })
    }

    fn advance(&self, secs: u64) {
        self.now.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_unix(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

struct FakeDiskProbe {
    free: AtomicU64,
}

impl FakeDiskProbe {
    fn new(free: u64) -> Arc<Self> {
        Arc::new(Self {
            free: AtomicU64::new(free),
        })
    }

    fn set_free(&self, free: u64) {
        self.free.store(free, Ordering::SeqCst);
    }
}

impl DiskSpaceProbe for FakeDiskProbe {
    fn free_bytes(&self, _path: &Path) -> std::io::Result<u64> {
        Ok(self.free.load(Ordering::SeqCst))
    }
}

#[derive(Default)]
struct CapturingLogSink {
    lines: Mutex<Vec<String>>,
}

impl CapturingLogSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn snapshot(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

impl LogSink for CapturingLogSink {
    fn log_line(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_owned());
    }
}

struct RawResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("response body should be JSON")
    }
}

fn read_all_tolerant(stream: &mut TcpStream) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    raw
}

fn read_until_eof_flagging_headers(
    mut reader: TcpStream,
    done: Arc<std::sync::atomic::AtomicBool>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.windows(4).any(|w| w == b"\r\n\r\n") {
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    out
}

fn send_raw(addr: SocketAddr, request: &[u8]) -> RawResponse {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = stream.write_all(request);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);

    let raw = read_all_tolerant(&mut stream);
    parse_raw_response(&raw)
}

fn parse_raw_response(raw: &[u8]) -> RawResponse {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| {
            let preview_len = raw.len().min(256);
            let preview = String::from_utf8_lossy(&raw[..preview_len]);
            panic!(
                "HTTP response should contain header separator (len={}, preview={preview:?})",
                raw.len()
            );
        });
    let head = std::str::from_utf8(&raw[..split]).unwrap();
    let body = raw[split + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    RawResponse {
        status,
        headers,
        body,
    }
}

fn build_http_request(
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Vec<u8> {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    let mut bytes = req.into_bytes();
    if let Some(b) = body {
        bytes.extend_from_slice(b);
    }
    bytes
}

fn assert_security_headers(resp: &RawResponse) {
    assert_eq!(resp.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(resp.header("cache-control"), Some("no-store"));
    assert_eq!(
        resp.header("content-security-policy"),
        Some("default-src 'none'")
    );
    assert_eq!(resp.header("x-frame-options"), Some("DENY"));
    assert_eq!(resp.header("connection"), Some("close"));
    assert_ne!(resp.header("access-control-allow-origin"), Some("*"));
}

fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn synthetic_myth2_film() -> Vec<u8> {
    let mut bytes = vec![0u8; 64 + 2600 + 32];
    bytes[36..40].copy_from_slice(b"reco");
    bytes[44..48].copy_from_slice(&64u32.to_be_bytes());
    bytes[64..66].copy_from_slice(&3u16.to_be_bytes());
    bytes[68..72].copy_from_slice(&2600u32.to_be_bytes());
    bytes
}

fn sample_submission(sig_suffix: &str) -> ReportSubmission {
    let message = format!("index out of bounds in test {sig_suffix}");
    ReportSubmission {
        schema_version: SCHEMA_VERSION,
        challenge: None,
        kind: ReportKind::Panic,
        signature: compute_signature(
            ReportKind::Panic,
            Some("myth2"),
            Some(&format!(
                "crates/mandrake-sim/src/combat_{sig_suffix}.rs:42:5"
            )),
            Some(&message),
        ),
        build: BuildInfo {
            version: "0.1.0".to_owned(),
            commit: "69eb6e095".to_owned(),
            profile: "release".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            surface: ReportSurface::DesktopLauncher,
        },
        environment: EnvironmentInfo {
            os_version: Some("Linux 6.12".to_owned()),
            gpu_name: Some("AMD Radeon RX 7900 XTX".to_owned()),
            gpu_backend: Some("Vulkan".to_owned()),
            gpu_driver: Some("24.10.1".to_owned()),
            window_size: Some([1920, 1080]),
            scale_factor: Some(1.0),
            audio_backend: Some("alsa".to_owned()),
            audio_sample_rate: Some(48_000),
        },
        session: SessionTelemetry {
            game: Some("myth2".to_owned()),
            mode: Some("solo".to_owned()),
            map_name: Some("Willow Creek".to_owned()),
            mesh_tag: Some("02wi".to_owned()),
            difficulty: Some("normal".to_owned()),
            tick: Some(12_450),
            is_paused: Some(false),
            game_speed: Some(1.0),
            camera: Some([128.5, 94.2, 4.0, 22.0, 0.78, 0.52]),
            graphics_preset: Some("enhanced".to_owned()),
            render_flags: None,
            tag_archives: vec![ArchiveDigest {
                name: "small install".to_owned(),
                size_bytes: 16_214_016,
                sha256_prefix: "a1b2c3d4e5f6".to_owned(),
            }],
            active_plugins: vec![],
            cli_args: vec!["--game".to_owned(), "myth2".to_owned()],
        },
        failure: Some(FailureInfo {
            message: Some(message),
            location: Some("crates/mandrake-sim/src/combat.rs:42:5".to_owned()),
            exit_code: Some(101),
            signal: None,
            backtrace: Some("0: mandrake_sim::combat::step".to_owned()),
        }),
        user: Some(UserNote {
            description: Some("Dwarf threw a bottle into the river.".to_owned()),
            contact: Some("@player".to_owned()),
        }),
        log_tail: Some("2026-12-05T11:55:01Z INFO started\n".to_owned()),
        config_toml: Some("[graphics]\nwater = \"enhanced\"\n".to_owned()),
        attachments: None,
    }
}

fn base_test_config(data_dir: &Path) -> ReportsConfig {
    ReportsConfig {
        listen: "127.0.0.1:0".to_owned(),
        data_dir: data_dir.to_path_buf(),
        pow_difficulty: 0,
        ip_limit_10m: 50,
        ip_limit_24h: 200,
        global_limit_1h: 200,
        global_limit_24h: 500,
        min_free_bytes: 1,
        ..ReportsConfig::default()
    }
}

#[test]
fn healthz_methods_and_unknown_routes() {
    let dir = TempDir::new("routes");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();

    let health = send_raw(
        addr,
        &build_http_request("GET", "/api/v1/reports/healthz", &[], None),
    );
    assert_eq!(health.status, 200);
    assert_security_headers(&health);
    assert_eq!(health.body, br#"{"status":"ok"}"#);

    let wrong_health = send_raw(
        addr,
        &build_http_request("POST", "/api/v1/reports/healthz", &[], Some(b"{}")),
    );
    assert_eq!(wrong_health.status, 405);
    assert_eq!(wrong_health.header("allow"), Some("GET"));
    assert_security_headers(&wrong_health);

    let wrong_reports = send_raw(
        addr,
        &build_http_request("GET", "/api/v1/reports", &[], None),
    );
    assert_eq!(wrong_reports.status, 405);
    assert_eq!(wrong_reports.header("allow"), Some("POST"));
    assert_security_headers(&wrong_reports);

    let not_found = send_raw(
        addr,
        &build_http_request(
            "GET",
            "/api/v1/reports/RPT-20261205-0000000000000000",
            &[],
            None,
        ),
    );
    assert_eq!(not_found.status, 404);
    assert_security_headers(&not_found);

    server.shutdown();
}

#[test]
fn valid_plain_and_gzip_submissions_store_atomically_with_strict_permissions() {
    let dir = TempDir::new("valid-e2e");
    let clock = FakeClock::new(1_796_474_101);
    let logs = CapturingLogSink::new();
    let server = ReportsServer::spawn_with_hooks(
        base_test_config(dir.path()),
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: clock.clone(),
            log_sink: logs.clone(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let raw_film = synthetic_myth2_film();
    let raw_png = b"\x89PNG\r\n\x1a\nfake-png-body-bytes".to_vec();
    let mut sub1 = sample_submission("plain");
    sub1.attachments = Some(ReportAttachments {
        film: Some(FilmAttachment {
            game: "myth2".to_owned(),
            encoding: "base64".to_owned(),
            data: base64_encode(&raw_film),
        }),
        screenshot: Some(ScreenshotAttachment {
            format: "png".to_owned(),
            width: 1280,
            height: 720,
            encoding: "base64".to_owned(),
            data: base64_encode(&raw_png),
        }),
    });
    let json1 = serde_json::to_vec(&sub1).unwrap();
    let resp1 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json; charset=utf-8")],
            Some(&json1),
        ),
    );
    assert_eq!(resp1.status, 201);
    assert_security_headers(&resp1);
    let body1 = resp1.json();
    let id1 = body1["report_id"].as_str().unwrap().to_owned();
    assert!(id1.starts_with("RPT-20261205-"));
    assert_eq!(id1.len(), "RPT-20261205-".len() + 16);
    assert_eq!(body1["deduplicated"], false);

    let report_dir1 = dir.path().join("2026-12-05").join(&id1);
    assert_eq!(fs::read(report_dir1.join("film.bin")).unwrap(), raw_film);
    assert_eq!(
        fs::read(report_dir1.join("screenshot.png")).unwrap(),
        raw_png
    );
    assert_eq!(
        fs::read_to_string(report_dir1.join("log.txt")).unwrap(),
        sub1.log_tail.as_deref().unwrap()
    );
    assert_eq!(
        fs::read_to_string(report_dir1.join("config.toml")).unwrap(),
        sub1.config_toml.as_deref().unwrap()
    );
    let stored_json1 = fs::read_to_string(report_dir1.join("report.json")).unwrap();
    assert!(!stored_json1.contains(&base64_encode(&raw_png)));
    assert!(!stored_json1.contains(&base64_encode(&raw_film)));
    let parsed1: serde_json::Value = serde_json::from_str(&stored_json1).unwrap();
    assert_eq!(parsed1["report_id"], id1);
    assert_eq!(parsed1["stored_files"]["screenshot_file"], "screenshot.png");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = fs::metadata(&report_dir1).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        for fname in [
            "report.json",
            "log.txt",
            "config.toml",
            "film.bin",
            "screenshot.png",
        ] {
            let mode = fs::metadata(report_dir1.join(fname))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 on {fname}");
        }
        let idx_mode = fs::metadata(dir.path().join("index.jsonl"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(idx_mode, 0o600);
    }

    let raw_jpg = b"\xff\xd8\xff\xe0fake-jpeg-body".to_vec();
    let gz_film = gzip_bytes(&raw_film);
    let mut sub2 = sample_submission("gzip");
    sub2.attachments = Some(ReportAttachments {
        film: Some(FilmAttachment {
            game: "myth2".to_owned(),
            encoding: "gzip+base64".to_owned(),
            data: base64_encode(&gz_film),
        }),
        screenshot: Some(ScreenshotAttachment {
            format: "jpeg".to_owned(),
            width: 800,
            height: 600,
            encoding: "base64".to_owned(),
            data: base64_encode(&raw_jpg),
        }),
    });
    let gz_body = gzip_bytes(&serde_json::to_vec(&sub2).unwrap());
    let resp2 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("Content-Encoding", "gzip"),
            ],
            Some(&gz_body),
        ),
    );
    assert_eq!(resp2.status, 201);
    let id2 = resp2.json()["report_id"].as_str().unwrap().to_owned();
    let report_dir2 = dir.path().join("2026-12-05").join(&id2);
    assert_eq!(fs::read(report_dir2.join("film.bin")).unwrap(), raw_film);
    assert_eq!(
        fs::read(report_dir2.join("screenshot.jpg")).unwrap(),
        raw_jpg
    );

    let index_lines: Vec<String> = fs::read_to_string(dir.path().join("index.jsonl"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(index_lines.len(), 2);
    assert_eq!(fs::read_dir(dir.path().join(".tmp")).unwrap().count(), 0);
    assert_eq!(logs.snapshot().len(), 2);

    server.shutdown();
}

#[test]
fn rejects_oversize_chunked_missing_length_and_bad_headers() {
    let dir = TempDir::new("framing");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();

    let oversize = send_raw(
        addr,
        b"POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 4194305\r\n\r\n",
    );
    assert_eq!(oversize.status, 413);
    assert_security_headers(&oversize);

    let no_len = send_raw(
        addr,
        b"POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\r\n{}",
    );
    assert_eq!(no_len.status, 411);
    assert_security_headers(&no_len);

    let chunked = send_raw(
        addr,
        b"POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
    );
    assert_eq!(chunked.status, 411);

    let bad_ct = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "text/plain")],
            Some(b"{}"),
        ),
    );
    assert_eq!(bad_ct.status, 415);

    let huge_header = format!(
        "POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: {}\r\n\r\n",
        "a".repeat(9000)
    );
    let too_large_hdr = send_raw(addr, huge_header.as_bytes());
    assert_eq!(too_large_hdr.status, 431);

    server.shutdown();
}

#[test]
fn rejects_gzip_decompression_bomb_and_gzip_film_bomb() {
    let dir = TempDir::new("gzip-bomb");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();

    let bomb = gzip_bytes(&vec![0u8; 4 * 1024 * 1024]);
    assert!(bomb.len() < 16 * 1024);
    let resp = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("Content-Encoding", "gzip"),
            ],
            Some(&bomb),
        ),
    );
    assert_eq!(resp.status, 413);
    assert_security_headers(&resp);

    let mut sub = sample_submission("film-bomb");
    sub.attachments = Some(ReportAttachments {
        film: Some(FilmAttachment {
            game: "myth2".to_owned(),
            encoding: "gzip+base64".to_owned(),
            data: base64_encode(&bomb),
        }),
        screenshot: None,
    });
    let json = serde_json::to_vec(&sub).unwrap();
    let resp_film = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&json),
        ),
    );
    assert_eq!(resp_film.status, 413);

    server.shutdown();
}

#[test]
fn rejects_bad_magic_invalid_film_unknown_fields_and_deep_json() {
    let dir = TempDir::new("validation");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();

    let mut bad_png = sample_submission("bad-png");
    bad_png.attachments = Some(ReportAttachments {
        film: None,
        screenshot: Some(ScreenshotAttachment {
            format: "png".to_owned(),
            width: 640,
            height: 480,
            encoding: "base64".to_owned(),
            data: base64_encode(b"<html>not a png</html>"),
        }),
    });
    let r1 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&bad_png).unwrap()),
        ),
    );
    assert_eq!(r1.status, 422);

    let mut bad_gz_film = sample_submission("bad-gz-film");
    bad_gz_film.attachments = Some(ReportAttachments {
        film: Some(FilmAttachment {
            game: "myth2".to_owned(),
            encoding: "gzip+base64".to_owned(),
            data: base64_encode(&gzip_bytes(b"definitely not a myth2 recording")),
        }),
        screenshot: None,
    });
    let r2 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&bad_gz_film).unwrap()),
        ),
    );
    assert_eq!(r2.status, 422);

    let valid_json = serde_json::to_string(&sample_submission("unknown")).unwrap();
    let with_unknown = valid_json.replacen('{', r#"{"sneaky_extra":123,"#, 1);
    let r3 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(with_unknown.as_bytes()),
        ),
    );
    assert_eq!(r3.status, 400);

    let mut deep = String::new();
    for _ in 0..200 {
        deep.push_str(r#"{"a":"#);
    }
    deep.push('1');
    for _ in 0..200 {
        deep.push('}');
    }
    let r4 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(deep.as_bytes()),
        ),
    );
    assert_eq!(r4.status, 400);

    server.shutdown();
}

#[test]
fn path_traversal_payloads_never_escape_server_generated_directory() {
    let dir = TempDir::new("traversal");
    let clock = FakeClock::new(1_796_474_101);
    let server = ReportsServer::spawn_with_hooks(
        base_test_config(dir.path()),
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock,
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let mut sub = sample_submission("traversal");
    sub.build.version = "../../etc/passwd".to_owned();
    sub.build.commit = "../../../tmp/pwned".to_owned();
    sub.session.game = Some("../../escape".to_owned());
    sub.session.map_name = Some("../../../etc/shadow".to_owned());
    sub.session.tag_archives[0].name = "../../../../root/.ssh/id_rsa".to_owned();
    sub.user.as_mut().unwrap().description = Some("..\\..\\Windows\\System32".to_owned());

    let resp = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sub).unwrap()),
        ),
    );
    assert_eq!(resp.status, 201);
    let id = resp.json()["report_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("RPT-20261205-"));
    assert!(!id.contains("..") && !id.contains('/') && !id.contains('\\'));

    let expected_dir = dir.path().join("2026-12-05").join(&id);
    assert!(expected_dir.is_dir());

    let mut top_entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    top_entries.sort();
    assert_eq!(
        top_entries,
        vec![".index.lock", ".tmp", "2026-12-05", "index.jsonl"]
    );

    server.shutdown();
}

#[test]
fn slowloris_header_and_body_timeout_and_connection_cap_returns_503() {
    let dir = TempDir::new("slowloris");
    let mut cfg = base_test_config(dir.path());
    cfg.header_timeout = Duration::from_millis(250);
    cfg.body_timeout = Duration::from_millis(250);
    cfg.write_timeout = Duration::from_millis(500);
    cfg.max_connections = 2;

    let server = spawn_server(cfg).unwrap();
    let addr = server.local_addr();

    {
        let start = std::time::Instant::now();
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let reader = s.try_clone().unwrap();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_r = Arc::clone(&done);
        let reader_handle = thread::spawn(move || read_until_eof_flagging_headers(reader, done_r));
        for b in b"POST /api/v1/reports HTTP/1.1\r\n" {
            if done.load(std::sync::atomic::Ordering::Relaxed) || s.write_all(&[*b]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(35));
        }
        drop(s);
        let out = reader_handle.join().unwrap();
        assert!(start.elapsed() < Duration::from_millis(2_500));
        let resp = parse_raw_response(&out);
        assert_eq!(resp.status, 408);
        assert_security_headers(&resp);
    }

    {
        let start = std::time::Instant::now();
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let reader = s.try_clone().unwrap();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_r = Arc::clone(&done);
        let reader_handle = thread::spawn(move || read_until_eof_flagging_headers(reader, done_r));
        s.write_all(
            b"POST /api/v1/reports HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{",
        )
        .unwrap();
        for _ in 0..10 {
            if done.load(std::sync::atomic::Ordering::Relaxed) || s.write_all(b" ").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        drop(s);
        let out = reader_handle.join().unwrap();
        assert!(start.elapsed() < Duration::from_millis(2_500));
        let resp = parse_raw_response(&out);
        assert_eq!(resp.status, 408);
        assert_security_headers(&resp);
    }

    let dir2 = TempDir::new("conn-cap");
    let mut cfg2 = base_test_config(dir2.path());
    cfg2.header_timeout = Duration::from_millis(2_000);
    cfg2.max_connections = 2;
    let server2 = spawn_server(cfg2).unwrap();
    let addr2 = server2.local_addr();

    let mut hold1 = TcpStream::connect(addr2).unwrap();
    let mut hold2 = TcpStream::connect(addr2).unwrap();
    hold1.write_all(b"GET /").unwrap();
    hold2.write_all(b"GET /").unwrap();
    thread::sleep(Duration::from_millis(80));

    let mut busy_stream = TcpStream::connect_timeout(&addr2, Duration::from_secs(2)).unwrap();
    busy_stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let busy = parse_raw_response(&read_all_tolerant(&mut busy_stream));
    assert_eq!(busy.status, 503);
    assert!(busy.header("retry-after").is_some());
    assert_security_headers(&busy);

    drop(hold1);
    drop(hold2);
    server2.shutdown();
    server.shutdown();
}

#[test]
fn pow_challenge_valid_replay_bad_mac_bad_solution_and_expired() {
    let dir = TempDir::new("pow");
    let clock = FakeClock::new(1_796_474_101);
    let mut cfg = base_test_config(dir.path());
    cfg.pow_difficulty = 10;

    let server = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: clock.clone(),
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let no_ch = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("no-ch")).unwrap()),
        ),
    );
    assert_eq!(no_ch.status, 403);

    let ch_resp = send_raw(
        addr,
        &build_http_request("GET", "/api/v1/reports/challenge", &[], None),
    );
    assert_eq!(ch_resp.status, 200);
    assert_security_headers(&ch_resp);
    let challenge: PowChallenge = serde_json::from_slice(&ch_resp.body).unwrap();
    assert_eq!(challenge.difficulty, 10);
    let solved = challenge.solve();

    let mut bad_mac_sub = sample_submission("bad-mac");
    let mut bad_mac = solved.clone();
    bad_mac.mac = "00".repeat(32);
    bad_mac_sub.challenge = Some(bad_mac);
    let r_mac = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&bad_mac_sub).unwrap()),
        ),
    );
    assert_eq!(r_mac.status, 403);

    let mut bad_sol_sub = sample_submission("bad-sol");
    let mut bad_sol = solved.clone();
    bad_sol.solution = bad_sol.solution.wrapping_add(1);
    while mandrake_common::report::verify_pow_solution(
        &bad_sol.nonce,
        bad_sol.solution,
        bad_sol.difficulty,
    ) {
        bad_sol.solution = bad_sol.solution.wrapping_add(1);
    }
    bad_sol_sub.challenge = Some(bad_sol);
    let r_sol = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&bad_sol_sub).unwrap()),
        ),
    );
    assert_eq!(r_sol.status, 403);

    let mut good_sub = sample_submission("pow-ok");
    good_sub.challenge = Some(solved.clone());
    let r_ok = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&good_sub).unwrap()),
        ),
    );
    assert_eq!(r_ok.status, 201);

    let r_replay = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&good_sub).unwrap()),
        ),
    );
    assert_eq!(r_replay.status, 403);

    let ch2_resp = send_raw(
        addr,
        &build_http_request("GET", "/api/v1/reports/challenge", &[], None),
    );
    let ch2: PowChallenge = serde_json::from_slice(&ch2_resp.body).unwrap();
    let solved2 = ch2.solve();
    clock.advance(121);
    let mut exp_sub = sample_submission("pow-expired");
    exp_sub.challenge = Some(solved2);
    let r_exp = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&exp_sub).unwrap()),
        ),
    );
    assert_eq!(r_exp.status, 403);

    server.shutdown();
}

#[test]
fn origin_allowlist_enforced_and_native_absent_origin_allowed() {
    let dir = TempDir::new("origin");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();
    let body = serde_json::to_vec(&sample_submission("origin")).unwrap();

    let evil = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("Origin", "https://evil.example"),
            ],
            Some(&body),
        ),
    );
    assert_eq!(evil.status, 403);
    assert!(evil.header("access-control-allow-origin").is_none());
    assert_security_headers(&evil);

    let allowed = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("Origin", "https://myth.beaz.dev"),
            ],
            Some(&body),
        ),
    );
    assert_eq!(allowed.status, 201);
    assert_eq!(
        allowed.header("access-control-allow-origin"),
        Some("https://myth.beaz.dev")
    );
    assert_eq!(allowed.header("vary"), Some("Origin"));

    let native = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&body),
        ),
    );
    assert_eq!(native.status, 201);
    assert!(native.header("access-control-allow-origin").is_none());

    server.shutdown();
}

#[test]
fn per_ip_and_global_rate_limits_with_bounded_lru_and_no_ip_on_disk() {
    let dir = TempDir::new("ratelimit");
    let logs = CapturingLogSink::new();
    let mut cfg = base_test_config(dir.path());
    cfg.ip_limit_10m = 2;
    cfg.ip_limit_24h = 5;
    cfg.global_limit_1h = 3;
    cfg.global_limit_24h = 10;

    let server = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: FakeClock::new(1_796_474_101),
            log_sink: logs.clone(),
        },
    )
    .unwrap();
    let addr = server.local_addr();
    let body = serde_json::to_vec(&sample_submission("rl")).unwrap();

    for expected in [201, 201, 429] {
        let resp = send_raw(
            addr,
            &build_http_request(
                "POST",
                "/api/v1/reports",
                &[
                    ("Content-Type", "application/json"),
                    ("CF-Connecting-IP", "198.51.100.10"),
                ],
                Some(&body),
            ),
        );
        assert_eq!(resp.status, expected);
        if expected == 429 {
            let retry: u64 = resp.header("retry-after").unwrap().parse().unwrap();
            assert!(retry >= 1);
        }
    }

    let r_other = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.11"),
            ],
            Some(&body),
        ),
    );
    assert_eq!(r_other.status, 201);

    let r_global = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.12"),
            ],
            Some(&body),
        ),
    );
    assert_eq!(r_global.status, 429);
    assert!(r_global.header("retry-after").is_some());

    let index_content = fs::read_to_string(dir.path().join("index.jsonl")).unwrap();
    assert!(!index_content.contains("198.51.100."));
    for line in logs.snapshot() {
        assert!(!line.contains("198.51.100."));
    }

    let mut rl = RateLimiter::new([9u8; 32], 5, 10, 100_000, 100_000);
    for i in 0u32..4_500 {
        let ip = IpAddr::V4(Ipv4Addr::from(0xc633_6400 + i));
        rl.check_and_record(ip, 1_796_474_101).unwrap();
    }
    assert_eq!(rl.tracked_ip_count(), MAX_IP_LRU_ENTRIES);

    server.shutdown();
}

#[test]
fn signature_deduplication_returns_202_and_skips_duplicate_attachments() {
    let dir = TempDir::new("dedup");
    let clock = FakeClock::new(1_796_474_101);
    let mut cfg = base_test_config(dir.path());
    cfg.max_dupes_per_sig_24h = 2;

    let server = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock,
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let mut sub = sample_submission("dup-sig");
    sub.attachments = Some(ReportAttachments {
        film: Some(FilmAttachment {
            game: "myth2".to_owned(),
            encoding: "base64".to_owned(),
            data: base64_encode(&synthetic_myth2_film()),
        }),
        screenshot: Some(ScreenshotAttachment {
            format: "png".to_owned(),
            width: 640,
            height: 480,
            encoding: "base64".to_owned(),
            data: base64_encode(b"\x89PNG\r\n\x1a\npng-data"),
        }),
    });
    let payload = serde_json::to_vec(&sub).unwrap();

    for i in 0..2 {
        let r = send_raw(
            addr,
            &build_http_request(
                "POST",
                "/api/v1/reports",
                &[("Content-Type", "application/json")],
                Some(&payload),
            ),
        );
        assert_eq!(r.status, 201, "request {i} should be stored");
        assert_eq!(r.json()["deduplicated"], false);
    }

    let dup = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&payload),
        ),
    );
    assert_eq!(dup.status, 202);
    assert_eq!(dup.json()["deduplicated"], true);
    let dup_id = dup.json()["report_id"].as_str().unwrap().to_owned();
    assert!(!dir.path().join("2026-12-05").join(&dup_id).exists());

    let stored_dirs = fs::read_dir(dir.path().join("2026-12-05")).unwrap().count();
    assert_eq!(stored_dirs, 2);

    let dedup_log = fs::read_to_string(dir.path().join("dedup.jsonl")).unwrap();
    assert_eq!(dedup_log.lines().count(), 1);
    assert!(dedup_log.contains(&dup_id));

    let other = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("other-sig")).unwrap()),
        ),
    );
    assert_eq!(other.status, 201);
    assert_eq!(other.json()["deduplicated"], false);

    server.shutdown();
}

#[test]
fn volume_quotas_and_disk_floor_return_507_without_evicting_and_throttle_warnings() {
    let dir1 = TempDir::new("quota-count");
    let mut cfg1 = base_test_config(dir1.path());
    cfg1.max_reports = 2;
    let clock1 = FakeClock::new(1_796_474_101);
    let logs1 = CapturingLogSink::new();
    let server1 = ReportsServer::spawn_with_hooks(
        cfg1,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: clock1,
            log_sink: logs1,
        },
    )
    .unwrap();
    let addr1 = server1.local_addr();

    let mut stored_ids = Vec::new();
    for i in 0..2 {
        let r = send_raw(
            addr1,
            &build_http_request(
                "POST",
                "/api/v1/reports",
                &[("Content-Type", "application/json")],
                Some(&serde_json::to_vec(&sample_submission(&format!("q{i}"))).unwrap()),
            ),
        );
        assert_eq!(r.status, 201);
        stored_ids.push(r.json()["report_id"].as_str().unwrap().to_owned());
    }
    let full = send_raw(
        addr1,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("q2")).unwrap()),
        ),
    );
    assert_eq!(full.status, 507);
    for id in &stored_ids {
        assert!(dir1.path().join("2026-12-05").join(id).is_dir());
    }
    server1.shutdown();

    let dir2 = TempDir::new("quota-bytes");
    let mut cfg2 = base_test_config(dir2.path());
    cfg2.max_storage_bytes = 2_500;
    let server2 = ReportsServer::spawn_with_hooks(
        cfg2,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: FakeClock::new(1_796_474_101),
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr2 = server2.local_addr();

    let r_first = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("b0")).unwrap()),
        ),
    );
    assert_eq!(r_first.status, 201);
    let first_id = r_first.json()["report_id"].as_str().unwrap().to_owned();

    let r_second = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("b1")).unwrap()),
        ),
    );
    assert_eq!(r_second.status, 507);
    assert!(dir2.path().join("2026-12-05").join(&first_id).is_dir());
    server2.shutdown();

    let dir3 = TempDir::new("disk-floor");
    let mut cfg3 = base_test_config(dir3.path());
    cfg3.min_free_bytes = 2 * 1024 * 1024 * 1024;
    let probe = FakeDiskProbe::new(1024 * 1024 * 1024);
    let clock3 = FakeClock::new(1_796_474_101);
    let logs3 = CapturingLogSink::new();
    let server3 = ReportsServer::spawn_with_hooks(
        cfg3,
        ServerHooks {
            disk_probe: probe.clone(),
            clock: clock3.clone(),
            log_sink: logs3.clone(),
        },
    )
    .unwrap();
    let addr3 = server3.local_addr();
    let payload = serde_json::to_vec(&sample_submission("floor")).unwrap();

    for _ in 0..2 {
        let r = send_raw(
            addr3,
            &build_http_request(
                "POST",
                "/api/v1/reports",
                &[("Content-Type", "application/json")],
                Some(&payload),
            ),
        );
        assert_eq!(r.status, 507);
    }
    let warns_first: Vec<_> = logs3
        .snapshot()
        .into_iter()
        .filter(|l| l.contains("WARN storage full"))
        .collect();
    assert_eq!(warns_first.len(), 1);

    clock3.advance(3_601);
    let r_after_hour = send_raw(
        addr3,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&payload),
        ),
    );
    assert_eq!(r_after_hour.status, 507);
    let warns_second: Vec<_> = logs3
        .snapshot()
        .into_iter()
        .filter(|l| l.contains("WARN storage full"))
        .collect();
    assert_eq!(warns_second.len(), 2);

    probe.set_free(4 * 1024 * 1024 * 1024);
    let r_recovered = send_raw(
        addr3,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&payload),
        ),
    );
    assert_eq!(r_recovered.status, 201);

    server3.shutdown();
}

#[test]
fn log_and_crlf_and_ansi_injection_is_sanitized() {
    let dir = TempDir::new("log-sanitize");
    let logs = CapturingLogSink::new();
    let server = ReportsServer::spawn_with_hooks(
        base_test_config(dir.path()),
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: FakeClock::new(1_796_474_101),
            log_sink: logs.clone(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let mut sub = sample_submission("inject");
    sub.session.map_name =
        Some("Willow\r\nFAKE_LINE\n\x1b[31mRED\x1b[0m\x07\x1b]0;pwn\x07".to_owned());
    sub.build.os = "linux\r\nforged=1\x1b[2J".to_owned();
    sub.user.as_mut().unwrap().description = Some("SECRET_FREE_TEXT_DESCRIPTION".to_owned());
    sub.failure.as_mut().unwrap().backtrace = Some("SECRET_BACKTRACE_LINE".to_owned());

    let resp = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sub).unwrap()),
        ),
    );
    assert_eq!(resp.status, 201);

    let captured = logs.snapshot();
    assert_eq!(captured.len(), 1);
    let line = &captured[0];
    assert!(line.starts_with("mandrake_reports: accepted RPT-"));
    assert!(!line.contains('\r'));
    assert!(!line.contains('\n'));
    assert!(!line.contains('\x1b'));
    assert!(!line.contains('\x07'));
    assert!(!line.chars().any(|c| {
        let cp = c as u32;
        cp <= 0x1f || cp == 0x7f || (0x80..=0x9f).contains(&cp)
    }));
    assert!(!line.contains("SECRET_FREE_TEXT_DESCRIPTION"));
    assert!(!line.contains("SECRET_BACKTRACE_LINE"));

    let index_text = fs::read_to_string(dir.path().join("index.jsonl")).unwrap();
    assert_eq!(index_text.lines().count(), 1);
    assert!(!index_text.contains('\x1b'));

    server.shutdown();
}

#[test]
fn restart_restores_volume_count_and_dedup_state() {
    let dir = TempDir::new("restart-state");
    let clock = FakeClock::new(1_796_474_101);
    let mut cfg = base_test_config(dir.path());
    cfg.max_reports = 3;
    cfg.max_dupes_per_sig_24h = 1;

    let sub_a = serde_json::to_vec(&sample_submission("restart-a")).unwrap();
    let sub_b = serde_json::to_vec(&sample_submission("restart-b")).unwrap();

    let server1 = ReportsServer::spawn_with_hooks(
        cfg.clone(),
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock: clock.clone(),
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let r1 = send_raw(
        server1.local_addr(),
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&sub_a),
        ),
    );
    assert_eq!(r1.status, 201);
    server1.shutdown();

    let server2 = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock,
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr2 = server2.local_addr();

    let dup_after_restart = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&sub_a),
        ),
    );
    assert_eq!(dup_after_restart.status, 202);
    assert_eq!(dup_after_restart.json()["deduplicated"], true);

    let r2 = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&sub_b),
        ),
    );
    assert_eq!(r2.status, 201);

    let r3 = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("restart-c")).unwrap()),
        ),
    );
    assert_eq!(r3.status, 201);

    let r4_full = send_raw(
        addr2,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("restart-d")).unwrap()),
        ),
    );
    assert_eq!(r4_full.status, 507);

    server2.shutdown();
}

#[test]
fn invalid_or_missing_pow_from_many_ips_never_exhausts_global_quota() {
    let dir = TempDir::new("pow-quota");
    let clock = FakeClock::new(1_796_474_101);
    let mut cfg = base_test_config(dir.path());
    cfg.pow_difficulty = 8;
    cfg.ip_limit_10m = 5;
    cfg.ip_limit_24h = 10;
    cfg.global_limit_1h = 2;
    cfg.global_limit_24h = 2;

    let server = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock,
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    for i in 1u8..=8 {
        let ip = format!("198.51.100.{i}");
        let mut sub = sample_submission(&format!("nopow-{i}"));
        if i % 2 == 0 {
            sub.attachments = Some(ReportAttachments {
                film: None,
                screenshot: Some(ScreenshotAttachment {
                    format: "png".to_owned(),
                    width: 640,
                    height: 480,
                    encoding: "base64".to_owned(),
                    data: "not-valid-base64!!!".to_owned(),
                }),
            });
        }
        let resp = send_raw(
            addr,
            &build_http_request(
                "POST",
                "/api/v1/reports",
                &[
                    ("Content-Type", "application/json"),
                    ("CF-Connecting-IP", &ip),
                ],
                Some(&serde_json::to_vec(&sub).unwrap()),
            ),
        );
        assert_eq!(
            resp.status, 403,
            "missing PoW from {ip} must fail with 403 before attachment validation"
        );
    }

    let fetch_solved = |addr: SocketAddr| {
        let ch_resp = send_raw(
            addr,
            &build_http_request("GET", "/api/v1/reports/challenge", &[], None),
        );
        assert_eq!(ch_resp.status, 200);
        let challenge: PowChallenge = serde_json::from_slice(&ch_resp.body).unwrap();
        challenge.solve()
    };

    let solved1 = fetch_solved(addr);
    let mut bad_mac_sub = sample_submission("bad-mac-quota");
    let mut bad_mac = solved1.clone();
    bad_mac.mac = "00".repeat(32);
    bad_mac_sub.challenge = Some(bad_mac);
    let r_bad_mac = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.50"),
            ],
            Some(&serde_json::to_vec(&bad_mac_sub).unwrap()),
        ),
    );
    assert_eq!(r_bad_mac.status, 403);

    let mut good1 = sample_submission("good-1");
    good1.challenge = Some(solved1.clone());
    let r_good1 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.100"),
            ],
            Some(&serde_json::to_vec(&good1).unwrap()),
        ),
    );
    assert_eq!(r_good1.status, 201);

    let r_replay = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.101"),
            ],
            Some(&serde_json::to_vec(&good1).unwrap()),
        ),
    );
    assert_eq!(r_replay.status, 403);

    let mut good2 = sample_submission("good-2");
    good2.challenge = Some(fetch_solved(addr));
    let r_good2 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.102"),
            ],
            Some(&serde_json::to_vec(&good2).unwrap()),
        ),
    );
    assert_eq!(r_good2.status, 201);

    let mut good3 = sample_submission("good-3");
    good3.challenge = Some(fetch_solved(addr));
    let r_global_full = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[
                ("Content-Type", "application/json"),
                ("CF-Connecting-IP", "198.51.100.103"),
            ],
            Some(&serde_json::to_vec(&good3).unwrap()),
        ),
    );
    assert_eq!(r_global_full.status, 429);
    assert!(r_global_full.header("retry-after").is_some());

    server.shutdown();
}

#[test]
fn duplicate_security_sensitive_headers_return_400() {
    let dir = TempDir::new("dup-headers");
    let server = spawn_server(base_test_config(dir.path())).unwrap();
    let addr = server.local_addr();
    let body = serde_json::to_vec(&sample_submission("dup-hdr")).unwrap();

    for headers in [
        vec![
            ("Content-Type", "application/json"),
            ("CF-Connecting-IP", "198.51.100.1"),
            ("CF-Connecting-IP", "198.51.100.2"),
        ],
        vec![
            ("Content-Type", "application/json"),
            ("Origin", "https://app.example"),
            ("Origin", "https://evil.example"),
        ],
        vec![
            ("Content-Type", "application/json"),
            ("Content-Type", "text/plain"),
        ],
        vec![
            ("Content-Type", "application/json"),
            ("Content-Encoding", "identity"),
            ("Content-Encoding", "gzip"),
        ],
    ] {
        let resp = send_raw(
            addr,
            &build_http_request("POST", "/api/v1/reports", &headers, Some(&body)),
        );
        assert_eq!(resp.status, 400, "expected 400 for headers {headers:?}");
        assert_security_headers(&resp);
    }

    server.shutdown();
}

#[test]
fn external_delete_allows_new_submissions_after_507_without_restart() {
    let dir = TempDir::new("live-prune");
    let clock = FakeClock::new(1_796_474_101);
    let mut cfg = base_test_config(dir.path());
    cfg.max_reports = 1;

    let server = ReportsServer::spawn_with_hooks(
        cfg,
        ServerHooks {
            disk_probe: FakeDiskProbe::new(10 * 1024 * 1024 * 1024),
            clock,
            log_sink: CapturingLogSink::new(),
        },
    )
    .unwrap();
    let addr = server.local_addr();

    let r1 = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("live-1")).unwrap()),
        ),
    );
    assert_eq!(r1.status, 201);
    let id1 = r1.json()["report_id"].as_str().unwrap().to_owned();

    let r2_full = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("live-2")).unwrap()),
        ),
    );
    assert_eq!(r2_full.status, 507);

    fs::remove_dir_all(dir.path().join("2026-12-05").join(&id1)).unwrap();

    let r3_ok = send_raw(
        addr,
        &build_http_request(
            "POST",
            "/api/v1/reports",
            &[("Content-Type", "application/json")],
            Some(&serde_json::to_vec(&sample_submission("live-3")).unwrap()),
        ),
    );
    assert_eq!(r3_ok.status, 201);

    server.shutdown();
}
