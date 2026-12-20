use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use mandrake_common::report::{
    BuildInfo, EnvironmentInfo, FailureInfo, MAX_FILM_BYTES, PendingCrashReport, RedactionContext,
    ReportKind, ReportSurface, SCHEMA_VERSION, SessionTelemetry, read_bundle, write_pending_report,
};
use mandrake_launcher::app::LauncherApp;
use mandrake_launcher::bug_report::{
    SubmissionDraft, build_local_bundle, build_manual_report, build_report_submission, crash_dir,
    discover_last_recording, discover_recent_screenshot, find_recent_pending_report,
    format_preview_json, prepare_film_attachment, prepare_screenshot_attachment,
    save_offline_bundle, unix_timestamp_secs, upload_report,
};
use mandrake_launcher::folders::GlobalGameFolders;
#[cfg(unix)]
use mandrake_launcher::launch::{LaunchCommand, run_mandrake_from_launcher};
use mandrake_launcher::parse_cli;
use mandrake_launcher::theme::LauncherTheme;
use mandrake_reports::{ReportsConfig, spawn_server};
use mandrake_tag::tfl::Game;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-br5-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn synthetic_myth2_film() -> Vec<u8> {
    let mut bytes = vec![0u8; 64 + 2600 + 256];
    bytes[36..40].copy_from_slice(b"reco");
    bytes[44..48].copy_from_slice(&64u32.to_be_bytes());
    bytes[64..66].copy_from_slice(&3u16.to_be_bytes());
    bytes[68..72].copy_from_slice(&2600u32.to_be_bytes());
    for (i, b) in bytes[64 + 2600..].iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(37).wrapping_add(13);
    }
    bytes
}

fn synthetic_tfl_film() -> Vec<u8> {
    let mut bytes = vec![0u8; 64 + 0x724 + 64];
    bytes[0x20..0x24].copy_from_slice(b"reco");
    bytes[0x30..0x34].copy_from_slice(&64u32.to_be_bytes());
    bytes[0x3c..0x40].copy_from_slice(b"myth");
    bytes[64..66].copy_from_slice(&3u16.to_be_bytes());
    bytes[68..72].copy_from_slice(&(0x724u32).to_be_bytes());
    bytes
}

fn write_test_png(path: &Path, width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([
            ((x.wrapping_mul(3)) & 0xff) as u8,
            ((y.wrapping_mul(5)) & 0xff) as u8,
            (((x ^ y).wrapping_mul(7)) & 0xff) as u8,
            255,
        ]);
    }
    let mut encoded = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut encoded);
    image::ImageEncoder::write_image(
        encoder,
        img.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("encode png");
    std::fs::write(path, &encoded).expect("write png");
    encoded
}

fn sample_pending_report(game: &str) -> PendingCrashReport {
    let player_home = concat!("/", "home", "/player");
    PendingCrashReport {
        schema_version: SCHEMA_VERSION,
        created_at: unix_timestamp_secs(),
        kind: ReportKind::Panic,
        build: BuildInfo {
            version: "0.1.0".to_owned(),
            commit: "abcdef123".to_owned(),
            profile: "release".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            surface: ReportSurface::DesktopLauncher,
        },
        environment: EnvironmentInfo {
            os_version: Some("Linux 6.12".to_owned()),
            gpu_name: Some("Test GPU".to_owned()),
            gpu_backend: Some("Vulkan".to_owned()),
            gpu_driver: Some("24.10".to_owned()),
            window_size: Some([1920, 1080]),
            scale_factor: Some(1.0),
            audio_backend: Some("alsa".to_owned()),
            audio_sample_rate: Some(48_000),
        },
        session: SessionTelemetry {
            game: Some(game.to_owned()),
            mode: Some("solo".to_owned()),
            map_name: Some("Willow Creek".to_owned()),
            mesh_tag: Some("02wi".to_owned()),
            difficulty: Some("normal".to_owned()),
            tick: Some(12_450),
            is_paused: Some(false),
            game_speed: Some(1.0),
            graphics_preset: Some("Modern Retro".to_owned()),
            cli_args: vec!["--game".to_owned(), "soulblighter".to_owned()],
            ..Default::default()
        },
        failure: Some(FailureInfo {
            message: Some(format!("index out of bounds at {player_home}/myth2/sim.rs")),
            location: Some("crates/mandrake-sim/src/combat.rs:412:19".to_owned()),
            exit_code: Some(101),
            signal: None,
            backtrace: Some("0: mandrake_sim::combat::step".to_owned()),
        }),
        log_tail: Some(format!(
            "INFO connecting to 203.0.113.42 from {player_home}/game"
        )),
        config_toml: Some(
            "[net]\nname = \"SecretHero\"\nteam = \"SecretSquad\"\naddress = \"198.51.100.7:3453\"\n\
             [net.metaserver]\nlogin = \"meta_player\"\npassword = \"deadbeef1234\"\nhost_override = \"private.meta.example:6321\"\n"
                .to_owned(),
        ),
        film_path: None,
        screenshot_path: None,
    }
}

fn find_stored_report_dir(data_dir: &Path, report_id: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(data_dir).ok()?.flatten() {
        let day_dir = entry.path();
        if day_dir.is_dir() {
            let candidate = day_dir.join(report_id);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    None
}

#[test]
fn parse_cli_supports_report_crash_and_rejects_missing_path() {
    let parsed = parse_cli([
        "mandrake-launcher".to_owned(),
        "--theme".to_owned(),
        "dark".to_owned(),
        "--report-crash".to_owned(),
        "/tmp/pending-123.json".to_owned(),
    ])
    .expect("parse --report-crash");
    assert_eq!(parsed.theme, Some(LauncherTheme::Dark));
    assert_eq!(
        parsed.report_crash,
        Some(PathBuf::from("/tmp/pending-123.json"))
    );

    let err = parse_cli(["mandrake-launcher".to_owned(), "--report-crash".to_owned()])
        .expect_err("missing path must error");
    assert!(err.contains("--report-crash"));
}

#[test]
fn run_mandrake_from_launcher_sets_launched_by_launcher_env() {
    #[cfg(unix)]
    {
        let cmd = LaunchCommand {
            program: PathBuf::from("sh"),
            args: vec![
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("echo \"BY=$MANDRAKE_LAUNCHED_BY_LAUNCHER\" >&2; exit 0"),
            ],
        };
        let outcome = run_mandrake_from_launcher(&cmd);
        assert!(outcome.success);
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(outcome.stderr_tail, "BY=1");
    }
}

#[test]
fn pending_discovery_manual_report_and_attachment_limits() {
    let root = temp_dir("attachments");
    let config_dir = root.join("config");
    std::fs::create_dir_all(crash_dir(&config_dir)).unwrap();
    std::fs::create_dir_all(config_dir.join("tfl").join("RECO")).unwrap();

    let launched_at = SystemTime::now();
    let pending_path = crash_dir(&config_dir).join("pending-1700000000000.json");
    let pending = sample_pending_report("tfl");
    write_pending_report(&pending_path, &pending).unwrap();

    let (found_path, found_report) =
        find_recent_pending_report(&config_dir, launched_at).expect("find recent pending");
    assert_eq!(found_path, pending_path);
    assert_eq!(found_report.kind, ReportKind::Panic);

    let tfl_film_path = config_dir.join("tfl").join("RECO").join("LAST RECORDING");
    std::fs::write(&tfl_film_path, synthetic_tfl_film()).unwrap();
    let folders = GlobalGameFolders::load(&config_dir);
    let (discovered_film, slug) =
        discover_last_recording(&found_report, &config_dir, &folders, Game::Tfl, None)
            .expect("discover tfl LAST RECORDING");
    assert_eq!(discovered_film, tfl_film_path);
    assert_eq!(slug, "tfl");

    let prepared_film = prepare_film_attachment(&discovered_film, &slug).expect("prepare tfl film");
    assert_eq!(prepared_film.attachment.game, "tfl");
    assert_eq!(prepared_film.attachment.encoding, "gzip+base64");

    let oversized_film = root.join("huge_film.bin");
    std::fs::write(&oversized_film, vec![0u8; MAX_FILM_BYTES + 16]).unwrap();
    assert!(prepare_film_attachment(&oversized_film, "myth2").is_err());

    let corrupt_film = root.join("corrupt.bin");
    std::fs::write(&corrupt_film, b"not a film recording").unwrap();
    assert!(prepare_film_attachment(&corrupt_film, "myth2").is_err());

    let small_png = root.join("small.png");
    let raw_small = write_test_png(&small_png, 320, 200);
    let shot_small = prepare_screenshot_attachment(&small_png).expect("prepare small png");
    assert_eq!(shot_small.attachment.format, "png");
    assert_eq!(shot_small.attachment.width, 320);
    assert_eq!(shot_small.attachment.height, 200);
    assert_eq!(shot_small.wire_bytes, raw_small.len());

    let huge_png = root.join("4k.png");
    write_test_png(&huge_png, 2000, 1125);
    let shot_resized = prepare_screenshot_attachment(&huge_png).expect("resize 2000x1125 png");
    assert_eq!(shot_resized.attachment.format, "png");
    assert!(shot_resized.attachment.width <= 1920);
    assert!(shot_resized.attachment.height <= 1080);

    let fake_png = root.join("fake.png");
    std::fs::write(&fake_png, b"definitely not a png").unwrap();
    assert!(prepare_screenshot_attachment(&fake_png).is_err());

    let shots_dir = root.join("Screenshots");
    std::fs::create_dir_all(&shots_dir).unwrap();
    let recent_png = shots_dir.join("latest.png");
    write_test_png(&recent_png, 100, 100);
    assert_eq!(
        discover_recent_screenshot(&[shots_dir], Duration::from_secs(600)),
        Some(recent_png)
    );

    let redaction = RedactionContext::default();
    let (manual, _) = build_manual_report(
        &config_dir,
        Game::Tfl,
        "Original",
        Some("[display]\nvsync = true\n"),
        &folders,
        &redaction,
    );
    assert_eq!(manual.kind, ReportKind::Manual);
    assert!(manual.film_path.is_some());

    let bundle_path = root.join("offline-bundle.json");
    let draft = SubmissionDraft {
        pending: &found_report,
        description: "Happened after loading save",
        contact: "@tester\nignored-newline",
        include_log_and_config: true,
        film: Some(&prepared_film.attachment),
        screenshot: Some(&shot_small.attachment),
    };
    let bundle = build_local_bundle(&draft, &redaction);
    save_offline_bundle(&bundle_path, &bundle).expect("save offline bundle");
    let reloaded = read_bundle(&bundle_path).expect("reload offline bundle");
    assert_eq!(reloaded.report.kind, ReportKind::Panic);
    assert_eq!(
        reloaded
            .report
            .user
            .as_ref()
            .and_then(|u| u.contact.as_deref()),
        Some("@testerignored-newline")
    );

    let preview = format_preview_json(&reloaded.report);
    assert!(preview.contains("Willow Creek"));
    assert!(preview.contains("Happened after loading save"));

    let mut app = LauncherApp::new(config_dir.clone(), None, Some(LauncherTheme::Dark), None);
    app.open_pending_crash_report(&pending_path);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn end_to_end_upload_against_mandrake_reports_server() {
    let root = temp_dir("e2e-upload");
    let data_dir = root.join("reports-data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let config = ReportsConfig {
        listen: "127.0.0.1:0".to_owned(),
        data_dir: data_dir.clone(),
        trust_cf_header: false,
        pow_difficulty: 10,
        ip_limit_10m: 5,
        ip_limit_24h: 10,
        global_limit_1h: 20,
        global_limit_24h: 50,
        max_dupes_per_sig_24h: 1,
        max_reports: 10,
        min_free_bytes: 0,
        ..ReportsConfig::default()
    };
    let server = spawn_server(config).expect("spawn mandrake-reports server");
    let endpoint = format!("http://{}/api/v1/reports", server.local_addr());

    let raw_film = synthetic_myth2_film();
    let film_path = root.join("LAST RECORDING");
    std::fs::write(&film_path, &raw_film).unwrap();
    let prepared_film = prepare_film_attachment(&film_path, "myth2").expect("prepare film");

    let shot_path = root.join("shot.png");
    let raw_png = write_test_png(&shot_path, 320, 180);
    let prepared_shot = prepare_screenshot_attachment(&shot_path).expect("prepare screenshot");

    let player_home = concat!("/", "home", "/player");
    let pending = sample_pending_report("myth2");
    let redaction = RedactionContext::default()
        .with_home_dir(player_home)
        .with_username("player");
    let draft = SubmissionDraft {
        pending: &pending,
        description: "Dwarf bottle crash on Willow Creek",
        contact: "@player_one",
        include_log_and_config: true,
        film: Some(&prepared_film.attachment),
        screenshot: Some(&prepared_shot.attachment),
    };
    let submission = build_report_submission(&draft, &redaction);

    let first = upload_report(&endpoint, submission.clone()).expect("first upload succeeds");
    assert!(
        first.report_id.starts_with("RPT-"),
        "id={}",
        first.report_id
    );
    assert!(!first.deduplicated);

    let stored_dir = find_stored_report_dir(&data_dir, &first.report_id)
        .expect("stored report directory exists");
    assert!(stored_dir.join("report.json").is_file());
    assert!(stored_dir.join("log.txt").is_file());
    assert!(stored_dir.join("config.toml").is_file());
    assert_eq!(
        std::fs::read(stored_dir.join("film.bin")).unwrap(),
        raw_film
    );
    assert_eq!(
        std::fs::read(stored_dir.join("screenshot.png")).unwrap(),
        raw_png
    );
    let stored_log = std::fs::read_to_string(stored_dir.join("log.txt")).unwrap();
    assert!(!stored_log.contains("player"));
    assert!(!stored_log.contains("203.0.113.42"));
    let stored_cfg = std::fs::read_to_string(stored_dir.join("config.toml")).unwrap();
    for leaked in [
        "SecretHero",
        "SecretSquad",
        "198.51.100.7",
        "meta_player",
        "deadbeef1234",
        "private.meta.example",
    ] {
        assert!(!stored_cfg.contains(leaked), "leaked {leaked}");
    }
    assert!(stored_cfg.contains("<PLAYER>"));
    assert!(stored_cfg.contains("<TEAM>"));
    assert!(stored_cfg.contains("<LOGIN>"));
    assert!(stored_cfg.contains("<REDACTED>"));

    let second = upload_report(&endpoint, submission).expect("second upload deduplicates");
    assert!(second.report_id.starts_with("RPT-"));
    assert!(second.deduplicated);

    server.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn upload_report_maps_rate_limit_and_storage_quota_errors() {
    let root = temp_dir("e2e-errors");
    let rl_dir = root.join("rl-data");
    std::fs::create_dir_all(&rl_dir).unwrap();

    let rl_server = spawn_server(ReportsConfig {
        listen: "127.0.0.1:0".to_owned(),
        data_dir: rl_dir,
        trust_cf_header: false,
        pow_difficulty: 4,
        ip_limit_10m: 1,
        ip_limit_24h: 10,
        min_free_bytes: 0,
        ..ReportsConfig::default()
    })
    .expect("spawn rate-limit server");
    let rl_endpoint = format!("http://{}/api/v1/reports", rl_server.local_addr());

    let pending = sample_pending_report("myth2");
    let redaction = RedactionContext::default();
    let submission = build_report_submission(
        &SubmissionDraft {
            pending: &pending,
            description: "test",
            contact: "",
            include_log_and_config: true,
            film: None,
            screenshot: None,
        },
        &redaction,
    );

    assert!(upload_report(&rl_endpoint, submission.clone()).is_ok());
    let err_429 = upload_report(&rl_endpoint, submission.clone()).expect_err("expect 429");
    assert!(err_429.contains("429"), "unexpected error: {err_429}");
    assert!(err_429.to_ascii_lowercase().contains("rate limit"));
    rl_server.shutdown();

    let quota_dir = root.join("quota-data");
    std::fs::create_dir_all(&quota_dir).unwrap();
    let quota_server = spawn_server(ReportsConfig {
        listen: "127.0.0.1:0".to_owned(),
        data_dir: quota_dir,
        trust_cf_header: false,
        pow_difficulty: 4,
        ip_limit_10m: 5,
        max_reports: 1,
        min_free_bytes: 0,
        ..ReportsConfig::default()
    })
    .expect("spawn quota server");
    let quota_endpoint = format!("http://{}/api/v1/reports", quota_server.local_addr());

    assert!(upload_report(&quota_endpoint, submission.clone()).is_ok());
    let mut different = submission;
    different.signature = "different_sig_01".to_owned();
    let err_507 = upload_report(&quota_endpoint, different).expect_err("expect 507");
    assert!(err_507.contains("507"), "unexpected error: {err_507}");
    assert!(err_507.to_ascii_lowercase().contains("storage"));
    quota_server.shutdown();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn upload_report_rejects_excessive_pow_difficulty_without_hanging() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock challenge server");
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let body = format!(
                r#"{{"nonce":"0123456789abcdef0123456789abcdef","issued_at":1764935885,"difficulty":{},"mac":"{}"}}"#,
                mandrake_common::report::MAX_CLIENT_POW_DIFFICULTY + 1,
                "00".repeat(32)
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let pending = sample_pending_report("myth2");
    let submission = build_report_submission(
        &SubmissionDraft {
            pending: &pending,
            description: "pow cap test",
            contact: "",
            include_log_and_config: false,
            film: None,
            screenshot: None,
        },
        &RedactionContext::default(),
    );

    let endpoint = format!("http://{addr}/api/v1/reports");
    let err = upload_report(&endpoint, submission).expect_err("must reject difficulty > 24");
    assert!(
        err.contains("exceeds client limit"),
        "unexpected error: {err}"
    );
    let _ = handle.join();
}
