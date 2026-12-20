use std::borrow::Cow;
use std::ffi::OsStr;
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use mandrake_common::report::{
    BuildInfo, EnvironmentInfo, FailureInfo, FilmAttachment, LocalReportBundle, MAX_BODY_BYTES,
    MAX_CONFIG_TOML_BYTES, MAX_CONTACT_BYTES, MAX_DESCRIPTION_BYTES, MAX_FAILURE_MESSAGE_BYTES,
    MAX_FILM_BYTES, MAX_LOG_TAIL_BYTES, MAX_SCREENSHOT_BYTES, MAX_SHORT_FIELD_BYTES,
    MAX_UNCOMPRESSED_BYTES, PendingCrashReport, PowChallenge, RedactionContext, ReportAttachments,
    ReportKind, ReportSubmission, ReportSurface, SCHEMA_VERSION, ScreenshotAttachment,
    SessionTelemetry, UserNote, base64_encode, read_pending_report, read_session_telemetry,
    redact_config_toml, redact_submission, redact_text, sanitize_cli_args, validate_film_bytes,
    validate_screenshot_magic, validate_submission, write_bundle,
};
pub use mandrake_common::report::{
    crash_dir, detect_os_version, last_session_path, logs_dir, running_lock_path,
    truncate_utf8_head, truncate_utf8_tail, unix_timestamp_secs,
};
use mandrake_tag::tfl::Game;

use crate::folders::GlobalGameFolders;
use crate::launch::LaunchOutcome;

pub const RECENT_SCREENSHOT_MAX_AGE: Duration = Duration::from_secs(10 * 60);
pub const RECENT_MANUAL_BUNDLE_MAX_AGE: Duration = Duration::from_secs(10 * 60);

const MAX_RAW_SCREENSHOT_INPUT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_LOG_READ_BYTES: usize = 1024 * 1024;
const MAX_CHALLENGE_RESPONSE_BYTES: u64 = 16 * 1024;
const MAX_UPLOAD_RESPONSE_BYTES: u64 = 32 * 1024;
const MAX_PREVIEW_BASE64_CHARS: usize = 2048;
const GZIP_RATIO_FLOOR_BYTES: usize = 64 * 1024;
const MAX_GZIP_RATIO: usize = 64;
const MTIME_SLACK: Duration = Duration::from_secs(2);

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8; 3] = b"\xff\xd8\xff";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedFilm {
    pub attachment: FilmAttachment,
    pub source_label: String,
    pub raw_bytes: usize,
    pub wire_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedScreenshot {
    pub attachment: ScreenshotAttachment,
    pub source_label: String,
    pub wire_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadSuccess {
    pub report_id: String,
    pub deduplicated: bool,
}

#[derive(Clone, Debug)]
pub struct SubmissionDraft<'a> {
    pub pending: &'a PendingCrashReport,
    pub description: &'a str,
    pub contact: &'a str,
    pub include_log_and_config: bool,
    pub film: Option<&'a FilmAttachment>,
    pub screenshot: Option<&'a ScreenshotAttachment>,
}

pub fn latest_log_path(config_dir: &Path) -> PathBuf {
    logs_dir(config_dir).join("latest.log")
}

pub fn previous_log_path(config_dir: &Path) -> PathBuf {
    logs_dir(config_dir).join("previous.log")
}

pub fn report_game_slug(game: Game) -> &'static str {
    match game {
        Game::Myth2 => "myth2",
        Game::Tfl => "tfl",
        Game::Myth3 => "myth3",
    }
}

pub fn report_game_display_name(slug: Option<&str>) -> &'static str {
    match slug.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("myth2" | "soulblighter") => "Myth II: Soulblighter",
        Some("tfl") => "Myth: The Fallen Lords",
        Some("myth3") => "Myth III: The Wolf Age",
        _ => "Unknown",
    }
}

pub fn report_kind_title(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Panic => "Panic",
        ReportKind::FatalError => "Fatal Error",
        ReportKind::AbnormalExit => "Abnormal Exit",
        ReportKind::Hang => "Hang",
        ReportKind::SimStop => "Game Stop",
        ReportKind::Manual => "Manual Bug Report",
    }
}

pub fn format_byte_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        if kb >= 10.0 {
            format!("{} KB", (kb.round() as usize).max(1))
        } else {
            format!("{kb:.1} KB")
        }
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn launcher_build_info() -> BuildInfo {
    let commit = option_env!("M2_CLIENT_COMMIT").unwrap_or(if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    });
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: truncate_utf8_head(commit, MAX_SHORT_FIELD_BYTES),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
        .to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        surface: ReportSurface::DesktopLauncher,
    }
}

pub fn find_recent_pending_report(
    config_dir: &Path,
    since: SystemTime,
) -> Option<(PathBuf, PendingCrashReport)> {
    let cutoff = since.checked_sub(MTIME_SLACK).unwrap_or(since);
    let cutoff_unix = cutoff.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());

    for path in list_pending_files_newest_first(&crash_dir(config_dir)) {
        let mtime_ok = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|mtime| mtime >= cutoff);
        let Ok(report) = read_pending_report(&path) else {
            continue;
        };
        if mtime_ok || report.created_at >= cutoff_unix {
            return Some((path, report));
        }
    }
    None
}

pub fn find_recent_manual_pending_report(
    config_dir: &Path,
    max_age: Duration,
) -> Option<(PathBuf, PendingCrashReport)> {
    let now = SystemTime::now();
    let cutoff = now.checked_sub(max_age).unwrap_or(UNIX_EPOCH);
    let cutoff_unix = cutoff.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());

    for path in list_pending_files_newest_first(&crash_dir(config_dir)) {
        let Ok(report) = read_pending_report(&path) else {
            continue;
        };
        if report.kind != ReportKind::Manual {
            continue;
        }
        let mtime_ok = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|mtime| mtime >= cutoff);
        if mtime_ok || report.created_at >= cutoff_unix {
            return Some((path, report));
        }
    }
    None
}

fn list_pending_files_newest_first(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(SystemTime, String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if !path.is_file() {
                return None;
            }
            let name = e.file_name().to_str()?.to_owned();
            if !(name.starts_with("pending-") && name.ends_with(".json")) {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            Some((mtime, name, path))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    candidates.into_iter().map(|(_, _, p)| p).collect()
}

#[derive(Clone, Debug)]
pub struct AbnormalExitInput<'a> {
    pub config_dir: &'a Path,
    pub game: Game,
    pub preset_label: &'a str,
    pub active_config_toml: Option<&'a str>,
    pub cli_args: &'a [String],
    pub outcome: &'a LaunchOutcome,
    pub folders: &'a GlobalGameFolders,
    pub launched_at: Option<SystemTime>,
}

pub const WINDOWS_STATUS_APPLICATION_HANG: i32 = 0xCFFF_FFFF_u32 as i32;

pub fn is_windows_app_hang_exit_code(code: i32) -> bool {
    code == WINDOWS_STATUS_APPLICATION_HANG
}

pub fn format_abnormal_exit_summary(outcome: &LaunchOutcome) -> String {
    if let Some(err) = &outcome.spawn_error {
        err.clone()
    } else if let Some(sig) = outcome.signal {
        format!("Mandrake terminated unexpectedly (signal {sig}).")
    } else if let Some(code) = outcome.exit_code {
        if is_windows_app_hang_exit_code(code) {
            format!(
                "Mandrake stopped responding and was closed by Windows (STATUS_APPLICATION_HANG, exit code {code} / 0xCFFFFFFF)."
            )
        } else {
            format!("Mandrake exited with non-zero status (exit code {code}).")
        }
    } else {
        "Mandrake terminated unexpectedly.".to_owned()
    }
}

pub fn synthesize_abnormal_exit_report(
    input: &AbnormalExitInput<'_>,
    ctx: &RedactionContext,
) -> PendingCrashReport {
    let config_dir = input.config_dir;
    let game = input.game;
    let preset_label = input.preset_label;
    let active_config_toml = input.active_config_toml;
    let cli_args = input.cli_args;
    let outcome = input.outcome;
    let folders = input.folders;
    let launched_at = input.launched_at;
    let stale_lock = running_lock_path(config_dir);
    let had_stale_lock = stale_lock.is_file();
    if had_stale_lock {
        let _ = std::fs::remove_file(&stale_lock);
    }

    let mut session = load_redacted_last_session(config_dir, ctx).unwrap_or_default();
    if session.game.is_none() {
        session.game = Some(report_game_slug(game).to_owned());
    }
    if session.graphics_preset.is_none() && !preset_label.is_empty() {
        session.graphics_preset = Some(truncate_utf8_head(preset_label, MAX_SHORT_FIELD_BYTES));
    }
    if session.cli_args.is_empty() && !cli_args.is_empty() {
        session.cli_args = sanitize_cli_args(cli_args, ctx);
    }

    let mut message = if let Some(err) = &outcome.spawn_error {
        err.clone()
    } else if let Some(sig) = outcome.signal {
        format!("Mandrake terminated by signal {sig}.")
    } else if let Some(code) = outcome.exit_code {
        if is_windows_app_hang_exit_code(code) {
            format!(
                "Mandrake stopped responding and was closed as hung by Windows (STATUS_APPLICATION_HANG, exit code {code} / 0xCFFFFFFF)."
            )
        } else {
            format!("Mandrake exited unexpectedly with exit code {code}.")
        }
    } else {
        "Mandrake terminated unexpectedly.".to_owned()
    };
    if had_stale_lock {
        message.push_str(" (Crash sentinel running.lock remained on disk.)");
    }
    let message = truncate_utf8_head(&redact_text(&message, ctx), MAX_FAILURE_MESSAGE_BYTES);

    let log_tail = read_session_log_tail(config_dir, Some(&outcome.stderr_tail), ctx);
    let config_toml = active_config_toml.map(|raw| redact_and_cap_config(raw, ctx));

    let mut pending = PendingCrashReport {
        schema_version: SCHEMA_VERSION,
        created_at: unix_timestamp_secs(),
        kind: ReportKind::AbnormalExit,
        build: launcher_build_info(),
        environment: EnvironmentInfo {
            os_version: detect_os_version().map(|v| redact_text(&v, ctx)),
            ..Default::default()
        },
        session,
        failure: Some(FailureInfo {
            message: Some(message),
            location: None,
            exit_code: outcome.exit_code,
            signal: outcome.signal,
            backtrace: None,
        }),
        log_tail,
        config_toml,
        film_path: None,
        screenshot_path: None,
    };

    if let Some((film_path, _)) =
        discover_last_recording(&pending, config_dir, folders, game, launched_at)
    {
        pending.film_path = Some(film_path.to_string_lossy().into_owned());
    }
    pending
}

pub fn build_manual_report(
    config_dir: &Path,
    game: Game,
    preset_label: &str,
    active_config_toml: Option<&str>,
    folders: &GlobalGameFolders,
    ctx: &RedactionContext,
) -> (PendingCrashReport, Option<PathBuf>) {
    if let Some((path, mut recent)) =
        find_recent_manual_pending_report(config_dir, RECENT_MANUAL_BUNDLE_MAX_AGE)
    {
        if recent.log_tail.is_none() {
            recent.log_tail = read_session_log_tail(config_dir, None, ctx);
        }
        if recent.config_toml.is_none() {
            recent.config_toml = active_config_toml.map(|raw| redact_and_cap_config(raw, ctx));
        }
        return (recent, Some(path));
    }

    let mut session = load_redacted_last_session(config_dir, ctx).unwrap_or_default();
    if session.game.is_none() {
        session.game = Some(report_game_slug(game).to_owned());
    }
    if session.graphics_preset.is_none() && !preset_label.is_empty() {
        session.graphics_preset = Some(truncate_utf8_head(preset_label, MAX_SHORT_FIELD_BYTES));
    }

    let log_tail = read_session_log_tail(config_dir, None, ctx);
    let config_toml = active_config_toml.map(|raw| redact_and_cap_config(raw, ctx));

    let mut pending = PendingCrashReport {
        schema_version: SCHEMA_VERSION,
        created_at: unix_timestamp_secs(),
        kind: ReportKind::Manual,
        build: launcher_build_info(),
        environment: EnvironmentInfo {
            os_version: detect_os_version().map(|v| redact_text(&v, ctx)),
            ..Default::default()
        },
        session,
        failure: None,
        log_tail,
        config_toml,
        film_path: None,
        screenshot_path: None,
    };

    if let Some((film_path, _)) = discover_last_recording(&pending, config_dir, folders, game, None)
    {
        pending.film_path = Some(film_path.to_string_lossy().into_owned());
    }

    (pending, None)
}

pub fn load_redacted_last_session(
    config_dir: &Path,
    ctx: &RedactionContext,
) -> Option<SessionTelemetry> {
    let mut session = read_session_telemetry(&last_session_path(config_dir)).ok()?;
    session.cli_args = sanitize_cli_args(&session.cli_args, ctx);
    if let Some(m) = session.map_name.as_mut() {
        *m = truncate_utf8_head(&redact_text(m, ctx), MAX_SHORT_FIELD_BYTES);
    }
    Some(session)
}

pub fn read_session_log_tail(
    config_dir: &Path,
    extra_stderr: Option<&str>,
    ctx: &RedactionContext,
) -> Option<String> {
    let mut combined = read_tail_file(&latest_log_path(config_dir), MAX_LOG_READ_BYTES)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            read_tail_file(&previous_log_path(config_dir), MAX_LOG_READ_BYTES)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();

    if let Some(stderr) = extra_stderr.map(str::trim).filter(|s| !s.is_empty()) {
        if combined.is_empty() {
            combined = stderr.to_owned();
        } else if !combined.contains(stderr) {
            if !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str("--- stderr ---\n");
            combined.push_str(stderr);
        }
    }

    if combined.trim().is_empty() {
        return None;
    }
    let redacted = redact_text(&combined, ctx);
    Some(truncate_utf8_tail(&redacted, MAX_LOG_TAIL_BYTES))
}

fn read_tail_file(path: &Path, max_read: usize) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    if len > max_read as u64 {
        use std::io::{Seek as _, SeekFrom};
        let _ = file.seek(SeekFrom::End(-(max_read as i64)));
    }
    let mut buf = Vec::new();
    let _ = file.take(max_read as u64).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    if len > max_read as u64
        && let Some(pos) = text.find('\n')
        && pos < 512
        && pos + 1 < text.len()
    {
        return Some(text[pos + 1..].to_owned());
    }
    Some(text.into_owned())
}

pub fn redact_and_cap_config(raw: &str, ctx: &RedactionContext) -> String {
    let redacted = redact_config_toml(raw, ctx);
    truncate_utf8_head(&redacted, MAX_CONFIG_TOML_BYTES)
}

pub fn discover_last_recording(
    pending: &PendingCrashReport,
    config_dir: &Path,
    folders: &GlobalGameFolders,
    fallback_game: Game,
    modified_since: Option<SystemTime>,
) -> Option<(PathBuf, String)> {
    let game_slug = normalized_report_game(pending.session.game.as_deref(), fallback_game);

    if let Some(raw_path) = pending.film_path.as_deref().filter(|p| !p.is_empty()) {
        let candidate = PathBuf::from(raw_path);
        if candidate.is_file() {
            return Some((candidate, game_slug.to_owned()));
        }
    }

    let cutoff = modified_since.map(|t| t.checked_sub(MTIME_SLACK).unwrap_or(t));
    let is_fresh = |p: &Path| -> bool {
        if !p.is_file() {
            return false;
        }
        match cutoff {
            None => true,
            Some(c) => std::fs::metadata(p)
                .and_then(|m| m.modified())
                .is_ok_and(|mtime| mtime >= c),
        }
    };

    let found = match game_slug {
        "myth2" => folders.effective_dir(Game::Myth2).and_then(|dir| {
            [
                dir.join("recordings").join("LAST RECORDING"),
                dir.join("recordings").join("Last Recording"),
                dir.join("Recordings").join("LAST RECORDING"),
            ]
            .into_iter()
            .find(|p| is_fresh(p))
        }),
        "tfl" => {
            let primary = config_dir.join("tfl").join("RECO").join("LAST RECORDING");
            if is_fresh(&primary) {
                Some(primary)
            } else {
                folders
                    .effective_dir(Game::Tfl)
                    .map(|dir| dir.join("recordings").join("LAST RECORDING"))
                    .filter(|p| is_fresh(p))
            }
        }
        "myth3" => {
            let m3_dir = config_dir.join("m3-recordings");
            let exact = m3_dir.join("LAST RECORDING");
            if is_fresh(&exact) {
                Some(exact)
            } else {
                newest_file_in_dir(&m3_dir, cutoff)
            }
        }
        _ => None,
    };

    found.map(|p| (p, game_slug.to_owned()))
}

fn normalized_report_game(session_game: Option<&str>, fallback_game: Game) -> &'static str {
    match session_game.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("myth2" | "soulblighter") => "myth2",
        Some("tfl") => "tfl",
        Some("myth3") => "myth3",
        _ => report_game_slug(fallback_game),
    }
}

fn newest_file_in_dir(dir: &Path, cutoff: Option<SystemTime>) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if let Some(c) = cutoff
            && mtime < c
        {
            continue;
        }
        if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, p)| p)
}

pub fn prepare_film_attachment(path: &Path, game: &str) -> Result<PreparedFilm, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Cannot access recording {}: {e}", file_label(path)))?;
    if !meta.is_file() {
        return Err(format!("Recording is not a file: {}", file_label(path)));
    }
    if meta.len() == 0 {
        return Err("Recording file is empty.".to_owned());
    }
    if meta.len() > MAX_FILM_BYTES as u64 {
        return Err(format!(
            "Last recording is {} (exceeds {} limit) and cannot be attached.",
            format_byte_size(meta.len() as usize),
            format_byte_size(MAX_FILM_BYTES)
        ));
    }

    let raw = std::fs::read(path)
        .map_err(|e| format!("Failed to read recording {}: {e}", file_label(path)))?;
    validate_film_bytes(game, &raw)
        .map_err(|e| format!("Last recording could not be validated ({e})."))?;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .and_then(|()| encoder.finish())
        .map_err(|e| format!("Failed to compress recording: {e}"))
        .map(|gz| {
            let ratio_ok = raw.len()
                <= gz
                    .len()
                    .saturating_mul(MAX_GZIP_RATIO)
                    .max(GZIP_RATIO_FLOOR_BYTES);
            let (encoding, encoded_bytes) = if gz.len() <= MAX_FILM_BYTES && ratio_ok {
                ("gzip+base64", gz)
            } else {
                ("base64", raw.clone())
            };
            let wire_bytes = encoded_bytes.len();
            PreparedFilm {
                attachment: FilmAttachment {
                    game: game.to_owned(),
                    encoding: encoding.to_owned(),
                    data: base64_encode(&encoded_bytes),
                },
                source_label: file_label(path),
                raw_bytes: raw.len(),
                wire_bytes,
            }
        })
}

pub fn user_screenshot_dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = mandrake_common::user_dirs::pictures_home();
    let user_dirs = mandrake_common::user_dirs::os_config_base()
        .and_then(|c| std::fs::read_to_string(c.join("user-dirs.dirs")).ok());

    let primary = screenshot_dir_from(
        var("XDG_PICTURES_DIR").as_deref(),
        user_dirs.as_deref(),
        home.as_deref(),
    );
    let mut dirs = vec![primary];
    if let Some(h) = home.as_deref() {
        let alt = Path::new(h).join("Screenshots");
        if !dirs.contains(&alt) {
            dirs.push(alt);
        }
    }
    dirs
}

fn screenshot_dir_from(
    env_pictures: Option<&str>,
    user_dirs: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    let from_file = user_dirs.and_then(|text| {
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("XDG_PICTURES_DIR="))?;
        let value = line["XDG_PICTURES_DIR=".len()..].trim_matches('"');
        let expanded = match (value.strip_prefix("$HOME"), home) {
            (Some(rest), Some(home)) => format!("{home}{rest}"),
            (Some(_), None) => return None,
            (None, _) => value.to_owned(),
        };
        (Path::new(&expanded) != Path::new(home.unwrap_or(""))).then_some(expanded)
    });
    let pictures = env_pictures
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| from_file.map(PathBuf::from))
        .or_else(|| home.map(|h| Path::new(h).join("Pictures")))
        .unwrap_or_else(std::env::temp_dir);
    pictures.join("Screenshots")
}

pub fn discover_recent_screenshot(dirs: &[PathBuf], max_age: Duration) -> Option<PathBuf> {
    let cutoff = SystemTime::now().checked_sub(max_age).unwrap_or(UNIX_EPOCH);
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_supported_image_ext(&path) {
                continue;
            }
            let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if mtime < cutoff {
                continue;
            }
            if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
                best = Some((mtime, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn is_supported_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
}

pub fn prepare_screenshot_attachment(path: &Path) -> Result<PreparedScreenshot, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Cannot access image {}: {e}", file_label(path)))?;
    if !meta.is_file() {
        return Err(format!("Image path is not a file: {}", file_label(path)));
    }
    if meta.len() == 0 {
        return Err("Selected image file is empty.".to_owned());
    }
    if meta.len() > MAX_RAW_SCREENSHOT_INPUT_BYTES {
        return Err("Selected image file is larger than 32 MB.".to_owned());
    }

    let raw = std::fs::read(path)
        .map_err(|e| format!("Failed to read image {}: {e}", file_label(path)))?;
    let detected_format = if raw.starts_with(PNG_MAGIC) {
        "png"
    } else if raw.starts_with(JPEG_MAGIC) {
        "jpeg"
    } else {
        return Err("Unsupported image format (please choose a PNG or JPEG file).".to_owned());
    };

    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .map_err(|e| format!("Could not read image header: {e}"))?;
    let (orig_w, orig_h) = reader
        .into_dimensions()
        .map_err(|e| format!("Could not read image dimensions: {e}"))?;
    if orig_w == 0 || orig_h == 0 {
        return Err("Image has zero width or height.".to_owned());
    }

    if orig_w <= 1920 && orig_h <= 1080 && raw.len() <= MAX_SCREENSHOT_BYTES {
        validate_screenshot_magic(detected_format, &raw)
            .map_err(|e| format!("Invalid screenshot: {e}"))?;
        let wire_bytes = raw.len();
        return Ok(PreparedScreenshot {
            attachment: ScreenshotAttachment {
                format: detected_format.to_owned(),
                width: orig_w,
                height: orig_h,
                encoding: "base64".to_owned(),
                data: base64_encode(&raw),
            },
            source_label: file_label(path),
            wire_bytes,
        });
    }

    let decoded = image::load_from_memory(&raw)
        .map_err(|e| format!("Failed to decode image for resizing: {e}"))?
        .to_rgba8();

    let caps = [(1920u32, 1080u32), (1280, 720), (960, 540), (640, 360)];
    for (max_w, max_h) in caps {
        let resized = fit_within(&decoded, max_w, max_h);
        let mut encoded = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut encoded,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        );
        image::ImageEncoder::write_image(
            encoder,
            resized.as_raw(),
            resized.width(),
            resized.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("Failed to encode resized screenshot: {e}"))?;

        if encoded.len() <= MAX_SCREENSHOT_BYTES {
            validate_screenshot_magic("png", &encoded)
                .map_err(|e| format!("Invalid resized screenshot: {e}"))?;
            let wire_bytes = encoded.len();
            return Ok(PreparedScreenshot {
                attachment: ScreenshotAttachment {
                    format: "png".to_owned(),
                    width: resized.width(),
                    height: resized.height(),
                    encoding: "base64".to_owned(),
                    data: base64_encode(&encoded),
                },
                source_label: file_label(path),
                wire_bytes,
            });
        }
    }

    Err(format!(
        "Image could not be resized under the {} limit.",
        format_byte_size(MAX_SCREENSHOT_BYTES)
    ))
}

fn fit_within(img: &image::RgbaImage, max_w: u32, max_h: u32) -> Cow<'_, image::RgbaImage> {
    let (w, h) = (img.width(), img.height());
    if w <= max_w && h <= max_h {
        return Cow::Borrowed(img);
    }
    let scale = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h));
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    Cow::Owned(image::imageops::resize(
        img,
        nw,
        nh,
        image::imageops::FilterType::Triangle,
    ))
}

pub fn build_report_submission(
    draft: &SubmissionDraft<'_>,
    ctx: &RedactionContext,
) -> ReportSubmission {
    let mut pending = draft.pending.clone();
    if !draft.include_log_and_config {
        pending.log_tail = None;
        pending.config_toml = None;
    }

    let description = sanitize_description(draft.description);
    let contact = sanitize_contact(draft.contact);
    let user = if description.is_some() || contact.is_some() {
        Some(UserNote {
            description,
            contact,
        })
    } else {
        None
    };

    let attachments = if draft.film.is_some() || draft.screenshot.is_some() {
        Some(ReportAttachments {
            film: draft.film.cloned(),
            screenshot: draft.screenshot.cloned(),
        })
    } else {
        None
    };

    let mut submission = pending.into_submission(user, attachments, None);
    redact_submission(&mut submission, ctx);
    enforce_submission_field_caps(&mut submission);
    submission
}

pub fn build_local_bundle(
    draft: &SubmissionDraft<'_>,
    ctx: &RedactionContext,
) -> LocalReportBundle {
    LocalReportBundle {
        created_at: unix_timestamp_secs(),
        report: build_report_submission(draft, ctx),
    }
}

pub fn save_offline_bundle(path: &Path, bundle: &LocalReportBundle) -> Result<(), String> {
    write_bundle(path, bundle).map_err(|e| format!("Failed to save bundle: {e}"))
}

pub fn format_preview_json(submission: &ReportSubmission) -> String {
    let mut preview = submission.clone();
    if let Some(att) = preview.attachments.as_mut() {
        if let Some(film) = att.film.as_mut()
            && film.data.len() > MAX_PREVIEW_BASE64_CHARS
        {
            let head = truncate_utf8_head(&film.data, 120);
            film.data = format!(
                "{head}... [{} base64 chars; full payload included on upload]",
                film.data.len()
            );
        }
        if let Some(shot) = att.screenshot.as_mut()
            && shot.data.len() > MAX_PREVIEW_BASE64_CHARS
        {
            let head = truncate_utf8_head(&shot.data, 120);
            shot.data = format!(
                "{head}... [{} base64 chars; full payload included on upload]",
                shot.data.len()
            );
        }
    }
    serde_json::to_string_pretty(&preview)
        .unwrap_or_else(|e| format!("{{\"error\": \"Failed to format preview: {e}\"}}"))
}

pub fn upload_report(
    endpoint: &str,
    mut submission: ReportSubmission,
) -> Result<UploadSuccess, String> {
    validate_submission(&submission).map_err(|e| format!("Invalid report payload: {e}"))?;

    let base = endpoint.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Report endpoint URL is empty.".to_owned());
    }
    let challenge_url = format!("{base}/challenge");

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_send_body(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(15)))
        .user_agent(format!("mandrake-launcher/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    let mut challenge_resp = agent
        .get(&challenge_url)
        .call()
        .map_err(|e| format!("Could not reach report server: {e}"))?;
    let challenge_status = challenge_resp.status().as_u16();
    let challenge_body = read_response_bytes(&mut challenge_resp, MAX_CHALLENGE_RESPONSE_BYTES)?;
    if challenge_status != 200 {
        return Err(format_http_error(
            challenge_status,
            challenge_resp.headers(),
            &challenge_body,
            "challenge",
        ));
    }

    let challenge: PowChallenge = serde_json::from_slice(&challenge_body)
        .map_err(|e| format!("Invalid challenge response from server: {e}"))?;
    let solved = challenge
        .solve_checked()
        .map_err(|e| format!("Server challenge rejected: {e}"))?;
    submission.challenge = Some(solved);

    let json_bytes =
        serde_json::to_vec(&submission).map_err(|e| format!("Failed to serialize report: {e}"))?;
    if json_bytes.len() > MAX_UNCOMPRESSED_BYTES {
        return Err(format!(
            "Uncompressed report ({}) exceeds {} limit. Try unchecking optional attachments.",
            format_byte_size(json_bytes.len()),
            format_byte_size(MAX_UNCOMPRESSED_BYTES)
        ));
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&json_bytes)
        .and_then(|()| encoder.finish())
        .map_err(|e| format!("Failed to compress report payload: {e}"))
        .and_then(|gz_bytes| {
            if gz_bytes.len() > MAX_BODY_BYTES {
                return Err(format!(
                    "Compressed report ({}) exceeds {} upload limit. Try unchecking optional attachments.",
                    format_byte_size(gz_bytes.len()),
                    format_byte_size(MAX_BODY_BYTES)
                ));
            }

            let mut resp = agent
                .post(base)
                .header("Content-Type", "application/json")
                .header("Content-Encoding", "gzip")
                .header("Content-Length", &gz_bytes.len().to_string())
                .send(gz_bytes.as_slice())
                .map_err(|e| format!("Upload failed: {e}"))?;

            let status = resp.status().as_u16();
            let body = read_response_bytes(&mut resp, MAX_UPLOAD_RESPONSE_BYTES)?;

            if status == 201 || status == 202 {
                let parsed: serde_json::Value = serde_json::from_slice(&body)
                    .map_err(|e| format!("Server returned invalid JSON ({status}): {e}"))?;
                let report_id = parsed
                    .get("report_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Server response missing report_id.".to_owned())?
                    .to_owned();
                let deduplicated = parsed
                    .get("deduplicated")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(status == 202);
                Ok(UploadSuccess {
                    report_id,
                    deduplicated,
                })
            } else {
                Err(format_http_error(status, resp.headers(), &body, "upload"))
            }
        })
}

fn read_response_bytes(
    resp: &mut ureq::http::Response<ureq::Body>,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(max_bytes)
        .read_to_end(&mut out)
        .map_err(|e| format!("Failed to read server response: {e}"))?;
    Ok(out)
}

fn format_http_error(
    status: u16,
    headers: &ureq::http::HeaderMap,
    body: &[u8],
    stage: &str,
) -> String {
    let server_msg = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });

    match status {
        429 => {
            if let Some(retry) = headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!(
                    "Rate limit reached (429). Please wait {retry} s and try again, or save an offline bundle."
                )
            } else {
                "Rate limit reached (429). Please wait a few minutes and try again, or save an offline bundle."
                    .to_owned()
            }
        }
        413 => "Report payload is too large for the server (413). Try unchecking the screenshot or film attachment, or save an offline bundle.".to_owned(),
        507 => "Report server storage is temporarily full (507). Please save an offline bundle instead.".to_owned(),
        503 => "Report server is temporarily busy (503). Please try again shortly.".to_owned(),
        403 => match server_msg {
            Some(msg) => format!("Server rejected the submission (403): {msg}"),
            None => "Server rejected the submission (403).".to_owned(),
        },
        400 | 422 => match server_msg {
            Some(msg) => format!("Report could not be accepted ({status}): {msg}"),
            None => format!("Report could not be accepted ({status})."),
        },
        other => match server_msg {
            Some(msg) => format!("Server returned HTTP {other} during {stage}: {msg}"),
            None => format!("Server returned HTTP {other} during {stage}."),
        },
    }
}

pub fn sanitize_description(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_utf8_head(trimmed, MAX_DESCRIPTION_BYTES))
    }
}

pub fn sanitize_contact(raw: &str) -> Option<String> {
    let single_line: String = raw
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
        .collect();
    let trimmed = single_line.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_utf8_head(trimmed, MAX_CONTACT_BYTES))
    }
}

pub fn enforce_byte_limit(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

pub fn strip_newlines_in_place(text: &mut String) {
    if text
        .chars()
        .any(|c| matches!(c, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        text.retain(|c| !matches!(c, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}'));
    }
}

fn enforce_submission_field_caps(sub: &mut ReportSubmission) {
    if let Some(log) = sub.log_tail.as_mut()
        && log.len() > MAX_LOG_TAIL_BYTES
    {
        *log = truncate_utf8_tail(log, MAX_LOG_TAIL_BYTES);
    }
    if let Some(cfg) = sub.config_toml.as_mut()
        && cfg.len() > MAX_CONFIG_TOML_BYTES
    {
        *cfg = truncate_utf8_head(cfg, MAX_CONFIG_TOML_BYTES);
    }
    if let Some(failure) = sub.failure.as_mut()
        && let Some(msg) = failure.message.as_mut()
        && msg.len() > MAX_FAILURE_MESSAGE_BYTES
    {
        *msg = truncate_utf8_head(msg, MAX_FAILURE_MESSAGE_BYTES);
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .map_or_else(|| "file".to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_app_hang_exit_code_formats_clear_summary_and_report_message() {
        assert_eq!(WINDOWS_STATUS_APPLICATION_HANG, -805_306_369);
        assert!(is_windows_app_hang_exit_code(-805_306_369));
        assert!(!is_windows_app_hang_exit_code(1));

        let hang_outcome = LaunchOutcome {
            success: false,
            exit_code: Some(WINDOWS_STATUS_APPLICATION_HANG),
            signal: None,
            stderr_tail: String::new(),
            spawn_error: None,
        };
        let summary = format_abnormal_exit_summary(&hang_outcome);
        assert!(summary.contains("stopped responding"), "{summary}");
        assert!(summary.contains("STATUS_APPLICATION_HANG"), "{summary}");
        assert!(summary.contains("-805306369"), "{summary}");
        assert!(summary.contains("0xCFFFFFFF"), "{summary}");

        let normal_fail = LaunchOutcome {
            success: false,
            exit_code: Some(1),
            signal: None,
            stderr_tail: String::new(),
            spawn_error: None,
        };
        assert_eq!(
            format_abnormal_exit_summary(&normal_fail),
            "Mandrake exited with non-zero status (exit code 1)."
        );

        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-win-hang-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let folders = GlobalGameFolders::load(&dir);
        let report = synthesize_abnormal_exit_report(
            &AbnormalExitInput {
                config_dir: &dir,
                game: Game::Tfl,
                preset_label: "Custom 2",
                active_config_toml: None,
                cli_args: &[],
                outcome: &hang_outcome,
                folders: &folders,
                launched_at: None,
            },
            &RedactionContext::default(),
        );
        let msg = report
            .failure
            .as_ref()
            .and_then(|f| f.message.as_deref())
            .unwrap();
        assert!(msg.contains("stopped responding"), "{msg}");
        assert!(msg.contains("STATUS_APPLICATION_HANG"), "{msg}");
        assert!(msg.contains("-805306369"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
