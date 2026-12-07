use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mandrake_common::report::{
    BuildInfo, EnvironmentInfo, FailureInfo, ReportKind, ReportSubmission, SessionTelemetry,
    UserNote, hex_encode, sanitize_log_field,
};
use serde::{Deserialize, Serialize};

use crate::config::ReportsConfig;
use crate::limits::{DedupKey, DedupTracker};
use crate::sys::{DiskSpaceProbe, FileLock, LogSink, UtcDateTime, fill_random};

const QUOTA_WARN_COOLDOWN_SECS: u64 = 3_600;
const MAX_LOG_FIELD_CHARS: usize = 160;
const INDEX_LOCK_FILE: &str = ".index.lock";

#[derive(Debug)]
pub struct DecodedAttachments {
    pub film: Option<DecodedFilm>,
    pub screenshot: Option<DecodedScreenshot>,
}

#[derive(Debug)]
pub struct DecodedFilm {
    pub game: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct DecodedScreenshot {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum StoreOutcome {
    Stored { report_id: String, log_line: String },
    Deduplicated { report_id: String, log_line: String },
}

#[derive(Debug)]
pub enum StorageError {
    QuotaExceeded(String),
    Io(io::Error),
}

impl From<io::Error> for StorageError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

#[derive(Serialize)]
struct StoredReportJson<'a> {
    report_id: &'a str,
    received_at: u64,
    received_at_utc: String,
    schema_version: u32,
    kind: ReportKind,
    signature: &'a str,
    build: &'a BuildInfo,
    environment: &'a EnvironmentInfo,
    session: &'a SessionTelemetry,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<&'a FailureInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<&'a UserNote>,
    stored_files: StoredFilesMeta,
}

#[derive(Serialize)]
struct StoredFilesMeta {
    has_log: bool,
    has_config: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    film_game: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    film_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screenshot_file: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screenshot_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screenshot_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screenshot_bytes: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct IndexEntry {
    report_id: String,
    received_at: u64,
    date: String,
    game: String,
    kind: String,
    version: String,
    commit: String,
    os: String,
    arch: String,
    surface: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    map_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tick: Option<u32>,
    signature: String,
    has_film: bool,
    has_screenshot: bool,
    bytes: u64,
}

#[derive(Serialize)]
struct DedupEntry {
    report_id: String,
    received_at: u64,
    game: String,
    kind: String,
    version: String,
    commit: String,
    signature: String,
    count_24h: usize,
}

pub struct StorageManager {
    data_dir: PathBuf,
    max_storage_bytes: u64,
    max_reports: usize,
    min_free_bytes: u64,
    max_dupes_per_sig_24h: usize,
    total_bytes: u64,
    report_count: usize,
    dedup: DedupTracker,
    last_quota_warn_unix: Option<u64>,
    disk_probe: Arc<dyn DiskSpaceProbe>,
    log_sink: Arc<dyn LogSink>,
}

impl StorageManager {
    pub fn open(
        config: &ReportsConfig,
        disk_probe: Arc<dyn DiskSpaceProbe>,
        log_sink: Arc<dyn LogSink>,
        now_unix: u64,
    ) -> io::Result<Self> {
        ensure_dir_0700(&config.data_dir)?;
        let tmp_root = config.data_dir.join(".tmp");
        ensure_dir_0700(&tmp_root)?;
        cleanup_tmp_dir(&tmp_root);

        let (total_bytes, report_count) = scan_volume(&config.data_dir)?;
        let mut dedup = DedupTracker::new();
        {
            let _lock = FileLock::acquire(&config.data_dir.join(INDEX_LOCK_FILE))?;
            seed_dedup_from_index(&config.data_dir.join("index.jsonl"), &mut dedup, now_unix);
        }

        Ok(Self {
            data_dir: config.data_dir.clone(),
            max_storage_bytes: config.max_storage_bytes,
            max_reports: config.max_reports,
            min_free_bytes: config.min_free_bytes,
            max_dupes_per_sig_24h: config.max_dupes_per_sig_24h,
            total_bytes,
            report_count,
            dedup,
            last_quota_warn_unix: None,
            disk_probe,
            log_sink,
        })
    }

    fn refresh_volume_usage(&mut self) -> io::Result<()> {
        let (total_bytes, report_count) = scan_volume(&self.data_dir)?;
        self.total_bytes = total_bytes;
        self.report_count = report_count;
        Ok(())
    }

    pub fn persist(
        &mut self,
        sub: &ReportSubmission,
        attachments: &DecodedAttachments,
        now_unix: u64,
    ) -> Result<StoreOutcome, StorageError> {
        let free = self.disk_probe.free_bytes(&self.data_dir)?;
        if free < self.min_free_bytes {
            let reason = format!(
                "free space {} bytes below floor {} bytes",
                free, self.min_free_bytes
            );
            self.warn_quota_throttled(now_unix, &reason);
            return Err(StorageError::QuotaExceeded(reason));
        }

        let mut rescanned = false;
        if self.report_count >= self.max_reports {
            self.refresh_volume_usage()?;
            rescanned = true;
        }
        if self.report_count >= self.max_reports {
            let reason = format!(
                "report count limit reached ({} >= {})",
                self.report_count, self.max_reports
            );
            self.warn_quota_throttled(now_unix, &reason);
            return Err(StorageError::QuotaExceeded(reason));
        }

        if self.total_bytes >= self.max_storage_bytes && !rescanned {
            self.refresh_volume_usage()?;
            rescanned = true;
        }
        if self.total_bytes >= self.max_storage_bytes {
            let reason = format!(
                "storage quota reached ({} >= {} bytes)",
                self.total_bytes, self.max_storage_bytes
            );
            self.warn_quota_throttled(now_unix, &reason);
            return Err(StorageError::QuotaExceeded(reason));
        }

        let game_raw = sub.session.game.as_deref().unwrap_or("unknown");
        let dedup_key = DedupKey {
            game: sanitize_token(game_raw),
            version: sanitize_token(&sub.build.version),
            commit: sanitize_token(&sub.build.commit),
            signature: sanitize_token(&sub.signature),
        };

        let existing_dupes = self.dedup.count_24h(&dedup_key, now_unix);
        let is_duplicate =
            self.max_dupes_per_sig_24h > 0 && existing_dupes >= self.max_dupes_per_sig_24h;

        let utc = UtcDateTime::from_unix(now_unix);
        let report_id = generate_report_id(utc)?;

        if is_duplicate {
            let count_24h = self.dedup.record(dedup_key.clone(), now_unix);
            let entry = DedupEntry {
                report_id: report_id.clone(),
                received_at: now_unix,
                game: dedup_key.game.clone(),
                kind: sub.kind.as_str().to_owned(),
                version: dedup_key.version.clone(),
                commit: dedup_key.commit.clone(),
                signature: dedup_key.signature.clone(),
                count_24h,
            };
            let line = serialize_jsonl(&entry)?;
            let line_len = line.len() as u64;
            if self.total_bytes.saturating_add(line_len) > self.max_storage_bytes && !rescanned {
                self.refresh_volume_usage()?;
            }
            if self.total_bytes.saturating_add(line_len) > self.max_storage_bytes {
                let reason = format!(
                    "storage quota exceeded ({} + {} > {} bytes)",
                    self.total_bytes, line_len, self.max_storage_bytes
                );
                self.warn_quota_throttled(now_unix, &reason);
                return Err(StorageError::QuotaExceeded(reason));
            }
            append_line_0600(&self.data_dir.join("dedup.jsonl"), &line)?;
            self.total_bytes = self.total_bytes.saturating_add(line_len);
            let log_line = format_dedup_log(&report_id, sub, count_24h);
            return Ok(StoreOutcome::Deduplicated {
                report_id,
                log_line,
            });
        }

        let log_bytes = sub
            .log_tail
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::as_bytes);
        let config_bytes = sub
            .config_toml
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::as_bytes);

        let screenshot_file = attachments.screenshot.as_ref().map(|s| {
            if s.format == "jpeg" {
                "screenshot.jpg"
            } else {
                "screenshot.png"
            }
        });

        let stored_doc = StoredReportJson {
            report_id: &report_id,
            received_at: now_unix,
            received_at_utc: utc.format_iso8601(),
            schema_version: sub.schema_version,
            kind: sub.kind,
            signature: &sub.signature,
            build: &sub.build,
            environment: &sub.environment,
            session: &sub.session,
            failure: sub.failure.as_ref(),
            user: sub.user.as_ref(),
            stored_files: StoredFilesMeta {
                has_log: log_bytes.is_some(),
                has_config: config_bytes.is_some(),
                film_game: attachments.film.as_ref().map(|f| f.game.clone()),
                film_bytes: attachments.film.as_ref().map(|f| f.bytes.len()),
                screenshot_file,
                screenshot_width: attachments.screenshot.as_ref().map(|s| s.width),
                screenshot_height: attachments.screenshot.as_ref().map(|s| s.height),
                screenshot_bytes: attachments.screenshot.as_ref().map(|s| s.bytes.len()),
            },
        };
        let report_json = serde_json::to_vec_pretty(&stored_doc)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let mut dir_bytes = report_json.len() as u64;
        if let Some(b) = log_bytes {
            dir_bytes = dir_bytes.saturating_add(b.len() as u64);
        }
        if let Some(b) = config_bytes {
            dir_bytes = dir_bytes.saturating_add(b.len() as u64);
        }
        if let Some(f) = &attachments.film {
            dir_bytes = dir_bytes.saturating_add(f.bytes.len() as u64);
        }
        if let Some(s) = &attachments.screenshot {
            dir_bytes = dir_bytes.saturating_add(s.bytes.len() as u64);
        }

        let date_str = utc.format_yyyy_mm_dd();
        let index_entry = IndexEntry {
            report_id: report_id.clone(),
            received_at: now_unix,
            date: date_str.clone(),
            game: sanitize_log_field(game_raw, MAX_LOG_FIELD_CHARS),
            kind: sub.kind.as_str().to_owned(),
            version: sanitize_log_field(&sub.build.version, MAX_LOG_FIELD_CHARS),
            commit: sanitize_log_field(&sub.build.commit, MAX_LOG_FIELD_CHARS),
            os: sanitize_log_field(&sub.build.os, MAX_LOG_FIELD_CHARS),
            arch: sanitize_log_field(&sub.build.arch, MAX_LOG_FIELD_CHARS),
            surface: sub.build.surface.as_str().to_owned(),
            map_name: sub
                .session
                .map_name
                .as_deref()
                .map(|m| sanitize_log_field(m, MAX_LOG_FIELD_CHARS)),
            tick: sub.session.tick,
            signature: sanitize_log_field(&sub.signature, MAX_LOG_FIELD_CHARS),
            has_film: attachments.film.is_some(),
            has_screenshot: attachments.screenshot.is_some(),
            bytes: dir_bytes,
        };
        let index_line = serialize_jsonl(&index_entry)?;
        let incoming_total = dir_bytes.saturating_add(index_line.len() as u64);

        if self.total_bytes.saturating_add(incoming_total) > self.max_storage_bytes && !rescanned {
            self.refresh_volume_usage()?;
        }
        if self.total_bytes.saturating_add(incoming_total) > self.max_storage_bytes {
            let reason = format!(
                "storage quota exceeded ({} + {} > {} bytes)",
                self.total_bytes, incoming_total, self.max_storage_bytes
            );
            self.warn_quota_throttled(now_unix, &reason);
            return Err(StorageError::QuotaExceeded(reason));
        }

        let tmp_dir = self.data_dir.join(".tmp").join(&report_id);
        let date_dir = self.data_dir.join(&date_str);
        let final_dir = date_dir.join(&report_id);
        let lock_path = self.data_dir.join(INDEX_LOCK_FILE);
        let index_path = self.data_dir.join("index.jsonl");
        let mut renamed = false;

        let write_result: io::Result<()> = (|| {
            create_dir_0700(&tmp_dir)?;
            write_file_0600(&tmp_dir.join("report.json"), &report_json)?;
            if let Some(b) = log_bytes {
                write_file_0600(&tmp_dir.join("log.txt"), b)?;
            }
            if let Some(b) = config_bytes {
                write_file_0600(&tmp_dir.join("config.toml"), b)?;
            }
            if let Some(f) = &attachments.film {
                write_file_0600(&tmp_dir.join("film.bin"), &f.bytes)?;
            }
            if let (Some(s), Some(fname)) = (&attachments.screenshot, screenshot_file) {
                write_file_0600(&tmp_dir.join(fname), &s.bytes)?;
            }
            sync_dir(&tmp_dir)?;
            ensure_dir_0700(&date_dir)?;
            fs::rename(&tmp_dir, &final_dir)?;
            renamed = true;
            sync_dir(&date_dir)?;
            let _lock = FileLock::acquire(&lock_path)?;
            append_line_0600(&index_path, &index_line)?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_dir_all(&tmp_dir);
            if renamed {
                let _ = fs::remove_dir_all(&final_dir);
                let _ = fs::remove_dir(&date_dir);
                let _ = sync_dir(&date_dir);
            }
            return Err(StorageError::Io(err));
        }

        self.total_bytes = self.total_bytes.saturating_add(incoming_total);
        self.report_count += 1;
        self.dedup.record(dedup_key, now_unix);

        let log_line = format_accepted_log(&report_id, sub, attachments);
        Ok(StoreOutcome::Stored {
            report_id,
            log_line,
        })
    }

    fn warn_quota_throttled(&mut self, now_unix: u64, reason: &str) {
        let should_log = self
            .last_quota_warn_unix
            .is_none_or(|prev| now_unix.saturating_sub(prev) >= QUOTA_WARN_COOLDOWN_SECS);
        if should_log {
            self.last_quota_warn_unix = Some(now_unix);
            let clean = sanitize_log_field(reason, MAX_LOG_FIELD_CHARS);
            self.log_sink
                .log_line(&format!("mandrake_reports: WARN storage full: {clean}"));
        }
    }
}

fn generate_report_id(utc: UtcDateTime) -> io::Result<String> {
    let mut rand_bytes = [0u8; 8];
    fill_random(&mut rand_bytes)?;
    Ok(format!(
        "RPT-{}-{}",
        utc.format_yyyymmdd(),
        hex_encode(&rand_bytes)
    ))
}

fn sanitize_token(raw: &str) -> String {
    let clean = sanitize_log_field(raw, MAX_LOG_FIELD_CHARS);
    if clean.is_empty() {
        "-".to_owned()
    } else {
        clean
            .chars()
            .map(|c| if c.is_whitespace() { '_' } else { c })
            .collect()
    }
}

fn format_accepted_log(
    report_id: &str,
    sub: &ReportSubmission,
    attachments: &DecodedAttachments,
) -> String {
    let game = sanitize_token(sub.session.game.as_deref().unwrap_or("unknown"));
    let kind = sub.kind.as_str();
    let ver = sanitize_token(&sub.build.version);
    let commit = sanitize_token(&sub.build.commit);
    let os = sanitize_token(&sub.build.os);
    let map = sanitize_token(sub.session.map_name.as_deref().unwrap_or("-"));
    let tick = sub
        .session
        .tick
        .map_or_else(|| "-".to_owned(), |t| t.to_string());
    let film = u8::from(attachments.film.is_some());
    let shot = u8::from(attachments.screenshot.is_some());
    let sig = sanitize_token(&sub.signature);

    format!(
        "mandrake_reports: accepted {report_id} game={game} kind={kind} ver={ver} commit={commit} os={os} map={map} tick={tick} film={film} shot={shot} sig={sig}"
    )
}

fn format_dedup_log(report_id: &str, sub: &ReportSubmission, count_24h: usize) -> String {
    let game = sanitize_token(sub.session.game.as_deref().unwrap_or("unknown"));
    let kind = sub.kind.as_str();
    let ver = sanitize_token(&sub.build.version);
    let commit = sanitize_token(&sub.build.commit);
    let sig = sanitize_token(&sub.signature);

    format!(
        "mandrake_reports: deduplicated {report_id} game={game} kind={kind} ver={ver} commit={commit} sig={sig} count_24h={count_24h}"
    )
}

fn serialize_jsonl<T: Serialize>(value: &T) -> io::Result<String> {
    let mut s =
        serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    s.push('\n');
    Ok(s)
}

fn ensure_dir_0700(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    set_mode(path, 0o700)
}

fn create_dir_0700(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    set_mode(path, 0o700)
}

fn write_file_0600(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    set_mode(path, 0o600)?;
    Ok(())
}

fn append_line_0600(path: &Path, line: &str) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(line.as_bytes())?;
    file.sync_all()?;
    set_mode(path, 0o600)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    let dir = fs::File::open(path)?;
    dir.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn cleanup_tmp_dir(tmp_root: &Path) {
    if let Ok(entries) = fs::read_dir(tmp_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn scan_volume(data_dir: &Path) -> io::Result<(u64, usize)> {
    let mut total_bytes = 0u64;
    let mut report_count = 0usize;

    for entry in fs::read_dir(data_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".tmp" || name == INDEX_LOCK_FILE {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_file() {
            total_bytes = total_bytes.saturating_add(meta.len());
        } else if meta.is_dir() {
            for child in fs::read_dir(&path)? {
                let child = child?;
                let child_meta = child.metadata()?;
                if child_meta.is_dir() {
                    if child.file_name().to_string_lossy().starts_with("RPT-") {
                        report_count += 1;
                    }
                    total_bytes = total_bytes.saturating_add(dir_size(&child.path())?);
                } else if child_meta.is_file() {
                    total_bytes = total_bytes.saturating_add(child_meta.len());
                }
            }
        }
    }

    Ok((total_bytes, report_count))
}

fn dir_size(dir: &Path) -> io::Result<u64> {
    let mut sum = 0u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_file() {
            sum = sum.saturating_add(meta.len());
        } else if meta.is_dir() {
            sum = sum.saturating_add(dir_size(&entry.path())?);
        }
    }
    Ok(sum)
}

fn seed_dedup_from_index(index_path: &Path, dedup: &mut DedupTracker, now_unix: u64) {
    let Ok(content) = fs::read_to_string(index_path) else {
        return;
    };
    let cutoff = now_unix.saturating_sub(86_400);
    for line in content.lines() {
        let Ok(entry) = serde_json::from_str::<IndexEntry>(line) else {
            continue;
        };
        if entry.received_at > cutoff {
            let key = DedupKey {
                game: sanitize_token(&entry.game),
                version: sanitize_token(&entry.version),
                commit: sanitize_token(&entry.commit),
                signature: sanitize_token(&entry.signature),
            };
            dedup.record(key, entry.received_at);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use mandrake_common::report::{ReportSurface, SCHEMA_VERSION, compute_signature};

    use super::*;

    struct FixedDiskProbe(u64);

    impl DiskSpaceProbe for FixedDiskProbe {
        fn free_bytes(&self, _path: &Path) -> io::Result<u64> {
            Ok(self.0)
        }
    }

    struct NullLogSink;

    impl LogSink for NullLogSink {
        fn log_line(&self, _line: &str) {}
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "mandrake-reports-storage-{}-{id}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_submission(tag: &str) -> ReportSubmission {
        ReportSubmission {
            schema_version: SCHEMA_VERSION,
            challenge: None,
            kind: ReportKind::Panic,
            signature: compute_signature(
                ReportKind::Panic,
                Some("myth2"),
                Some(&format!("src/{tag}.rs:1:1")),
                Some(tag),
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

    fn empty_attachments() -> DecodedAttachments {
        DecodedAttachments {
            film: None,
            screenshot: None,
        }
    }

    #[test]
    fn external_delete_refreshes_quota_without_restart() {
        let dir = TestDir::new("rescan-count");
        let cfg = ReportsConfig {
            data_dir: dir.path().to_path_buf(),
            max_reports: 2,
            min_free_bytes: 1,
            ..ReportsConfig::default()
        };
        let now = 1_796_474_101;
        let mut mgr = StorageManager::open(
            &cfg,
            Arc::new(FixedDiskProbe(10 * 1024 * 1024)),
            Arc::new(NullLogSink),
            now,
        )
        .unwrap();

        let id1 = match mgr
            .persist(&make_submission("a"), &empty_attachments(), now)
            .unwrap()
        {
            StoreOutcome::Stored { report_id, .. } => report_id,
            StoreOutcome::Deduplicated { .. } => panic!("expected stored"),
        };
        assert!(matches!(
            mgr.persist(&make_submission("b"), &empty_attachments(), now),
            Ok(StoreOutcome::Stored { .. })
        ));
        assert!(matches!(
            mgr.persist(&make_submission("c"), &empty_attachments(), now),
            Err(StorageError::QuotaExceeded(_))
        ));

        fs::remove_dir_all(dir.path().join("2026-12-05").join(&id1)).unwrap();

        assert!(matches!(
            mgr.persist(&make_submission("c"), &empty_attachments(), now),
            Ok(StoreOutcome::Stored { .. })
        ));
    }

    #[test]
    fn external_delete_refreshes_byte_quota_without_restart() {
        let dir = TestDir::new("rescan-bytes");
        let cfg = ReportsConfig {
            data_dir: dir.path().to_path_buf(),
            max_reports: 100,
            max_storage_bytes: 1_400,
            min_free_bytes: 1,
            ..ReportsConfig::default()
        };
        let now = 1_796_474_101;
        let mut mgr = StorageManager::open(
            &cfg,
            Arc::new(FixedDiskProbe(10 * 1024 * 1024)),
            Arc::new(NullLogSink),
            now,
        )
        .unwrap();

        let id1 = match mgr
            .persist(&make_submission("bytes-a"), &empty_attachments(), now)
            .unwrap()
        {
            StoreOutcome::Stored { report_id, .. } => report_id,
            StoreOutcome::Deduplicated { .. } => panic!("expected stored"),
        };
        assert!(matches!(
            mgr.persist(&make_submission("bytes-b"), &empty_attachments(), now),
            Err(StorageError::QuotaExceeded(_))
        ));

        fs::remove_dir_all(dir.path().join("2026-12-05").join(&id1)).unwrap();

        assert!(matches!(
            mgr.persist(&make_submission("bytes-b"), &empty_attachments(), now),
            Ok(StoreOutcome::Stored { .. })
        ));
    }

    #[test]
    fn index_append_failure_rolls_back_renamed_report_dir() {
        let dir = TestDir::new("rollback");
        let cfg = ReportsConfig {
            data_dir: dir.path().to_path_buf(),
            min_free_bytes: 1,
            ..ReportsConfig::default()
        };
        let now = 1_796_474_101;
        let mut mgr = StorageManager::open(
            &cfg,
            Arc::new(FixedDiskProbe(10 * 1024 * 1024)),
            Arc::new(NullLogSink),
            now,
        )
        .unwrap();

        fs::create_dir(dir.path().join("index.jsonl")).unwrap();

        let err = mgr.persist(&make_submission("fail-idx"), &empty_attachments(), now);
        assert!(matches!(err, Err(StorageError::Io(_))));

        let date_dir = dir.path().join("2026-12-05");
        assert!(!date_dir.exists() || fs::read_dir(&date_dir).unwrap().count() == 0);
        assert_eq!(fs::read_dir(dir.path().join(".tmp")).unwrap().count(), 0);
    }
}
