use std::io;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use mandrake_common::report::{
    ArchiveDigest, BoundedTailBuffer, BuildInfo, EnvironmentInfo, FailureInfo,
    MAX_ARCHIVE_NAME_BYTES, MAX_BACKTRACE_BYTES, MAX_CONFIG_TOML_BYTES, MAX_FAILURE_MESSAGE_BYTES,
    MAX_LIST_ENTRIES, MAX_LOCATION_BYTES, MAX_LOG_TAIL_BYTES, MAX_SHORT_FIELD_BYTES,
    RedactionContext, RenderFlags, ReportKind, ReportSubmission, ReportSurface, SCHEMA_VERSION,
    SessionTelemetry, compute_signature, detect_os_version, redact_config_toml, redact_text,
    sanitize_cli_args, truncate_utf8_head, truncate_utf8_tail,
};
pub use mandrake_common::report::{crash_dir, last_session_path, logs_dir, running_lock_path};

#[cfg(not(target_arch = "wasm32"))]
use mandrake_common::report::{
    MAX_HASH_PREFIX_LEN, MAX_SCREENSHOT_BYTES, PendingCrashReport, Sha256, hex_encode,
    unix_timestamp_secs, write_pending_report, write_session_telemetry,
};

pub const MANUAL_BUNDLE_SAVED_NOTICE: &str = "Bug bundle saved — open Mandrake Launcher to submit.";
pub const MAX_LOG_FILE_BYTES: usize = 512 * 1024;
pub const WEB_LOG_RING_BYTES: usize = 64 * 1024;
pub const MAX_PENDING_REPORTS: usize = 5;
pub const ENV_LAUNCHED_BY_LAUNCHER: &str = "MANDRAKE_LAUNCHED_BY_LAUNCHER";
pub const ENV_NO_CRASH_LAUNCHER: &str = "MANDRAKE_NO_CRASH_LAUNCHER";

const FRAME_TIME_RING_CAP: usize = 600;
const PAUSE_THRESHOLD_MS: f32 = 2000.0;

const NO_TICK: u32 = u32::MAX;
const F12_MYTH_KEY: u8 = 0x0c;

static LIVE_TICK: AtomicU32 = AtomicU32::new(NO_TICK);
static HAS_CAMERA: AtomicBool = AtomicBool::new(false);
static LIVE_CAMERA: [AtomicU32; 6] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
#[cfg(not(target_arch = "wasm32"))]
static IS_HEADLESS: AtomicBool = AtomicBool::new(false);
#[cfg(not(target_arch = "wasm32"))]
static LAST_PENDING_TS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(target_arch = "wasm32"))]
static ARCHIVE_SCAN_GEN: AtomicU64 = AtomicU64::new(0);

#[cfg(not(target_arch = "wasm32"))]
struct RollingLogFile {
    file: std::fs::File,
    written: usize,
    max_bytes: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl RollingLogFile {
    fn open(logs_dir: &Path, max_bytes: usize) -> io::Result<Self> {
        std::fs::create_dir_all(logs_dir)?;
        let latest = logs_dir.join("latest.log");
        let previous = logs_dir.join("previous.log");
        if latest.is_file() {
            let _ = std::fs::remove_file(&previous);
            let _ = std::fs::rename(&latest, &previous);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&latest)?;
        Ok(Self {
            file,
            written: 0,
            max_bytes,
        })
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        use std::io::{Read, Seek, SeekFrom, Write};

        if self.max_bytes == 0 || bytes.is_empty() {
            return;
        }
        if self.written.saturating_add(bytes.len()) <= self.max_bytes {
            if self.file.write_all(bytes).is_ok() {
                self.written += bytes.len();
            }
            return;
        }
        if bytes.len() >= self.max_bytes {
            let tail = &bytes[bytes.len() - self.max_bytes..];
            if self.file.set_len(0).is_ok()
                && self.file.seek(SeekFrom::Start(0)).is_ok()
                && self.file.write_all(tail).is_ok()
            {
                self.written = tail.len();
            }
            return;
        }
        let keep_target = (self.max_bytes / 2).min(self.max_bytes.saturating_sub(bytes.len()));
        let keep_len = self.written.min(keep_target);
        let mut kept = Vec::new();
        if keep_len > 0 && self.file.seek(SeekFrom::End(-(keep_len as i64))).is_ok() {
            let mut buf = vec![0u8; keep_len];
            if let Ok(n) = self.file.read(&mut buf) {
                buf.truncate(n);
                let start = buf
                    .iter()
                    .take(256)
                    .position(|&b| b == b'\n')
                    .map_or(0, |p| p + 1);
                kept.extend_from_slice(&buf[start..]);
            }
        }
        if self.file.set_len(0).is_ok() && self.file.seek(SeekFrom::Start(0)).is_ok() {
            let ok1 = kept.is_empty() || self.file.write_all(&kept).is_ok();
            let ok2 = self.file.write_all(bytes).is_ok();
            if ok1 && ok2 {
                self.written = kept.len() + bytes.len();
            }
        }
    }
}

struct RollingLogSink {
    ring: BoundedTailBuffer,
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<RollingLogFile>,
}

impl RollingLogSink {
    fn new() -> Self {
        Self {
            ring: BoundedTailBuffer::new(MAX_LOG_TAIL_BYTES),
            #[cfg(not(target_arch = "wasm32"))]
            file: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_in(&mut self, logs_dir: &Path, max_bytes: usize) -> io::Result<()> {
        self.file = Some(RollingLogFile::open(logs_dir, max_bytes)?);
        Ok(())
    }

    fn push(&mut self, bytes: &[u8]) {
        self.ring.push_slice(bytes);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(file) = self.file.as_mut() {
            file.write_bytes(bytes);
        }
    }

    fn snapshot_redacted(&self, ctx: &RedactionContext) -> String {
        let raw = self.ring.snapshot_utf8();
        let redacted = redact_text(&raw, ctx);
        truncate_utf8_tail(&redacted, MAX_LOG_TAIL_BYTES)
    }
}

static LOG_SINK: OnceLock<Mutex<RollingLogSink>> = OnceLock::new();

fn log_sink() -> &'static Mutex<RollingLogSink> {
    LOG_SINK.get_or_init(|| Mutex::new(RollingLogSink::new()))
}

#[derive(Clone, Copy, Debug)]
pub struct TeeLogMakeWriter;

pub struct TeeLogWriter {
    buf: Vec<u8>,
}

impl TeeLogWriter {
    fn flush_buffer(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::io::Write;
            let _ = io::stderr().write_all(&self.buf);
        }
        let mut sink = log_sink().lock().unwrap_or_else(|e| e.into_inner());
        sink.push(&self.buf);
        self.buf.clear();
    }
}

impl io::Write for TeeLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_buffer();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = io::Write::flush(&mut io::stderr());
        }
        Ok(())
    }
}

impl Drop for TeeLogWriter {
    fn drop(&mut self) {
        self.flush_buffer();
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for TeeLogMakeWriter {
    type Writer = TeeLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeLogWriter {
            buf: Vec::with_capacity(256),
        }
    }
}

pub fn init_tee_log_writer() -> TeeLogMakeWriter {
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test)
        && let Some(config_dir) = crate::user_dirs::config_dir()
    {
        let mut sink = log_sink().lock().unwrap_or_else(|e| e.into_inner());
        let _ = sink.open_in(&logs_dir(&config_dir), MAX_LOG_FILE_BYTES);
    }
    TeeLogMakeWriter
}

#[derive(Clone, Debug)]
pub(crate) struct WebLogRing {
    ring: BoundedTailBuffer,
}

impl WebLogRing {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            ring: BoundedTailBuffer::new(cap),
        }
    }

    pub(crate) fn push_line(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        self.ring.push_slice(line.as_bytes());
        if !line.ends_with('\n') {
            self.ring.push_slice(b"\n");
        }
    }

    pub(crate) fn snapshot_redacted(&self, ctx: &RedactionContext) -> String {
        let raw = self.ring.snapshot_utf8();
        let redacted = redact_text(&raw, ctx);
        truncate_utf8_tail(&redacted, self.ring.max_len())
    }
}

static WEB_LOG_RING: OnceLock<Mutex<WebLogRing>> = OnceLock::new();

fn web_log_ring() -> &'static Mutex<WebLogRing> {
    WEB_LOG_RING.get_or_init(|| Mutex::new(WebLogRing::new(WEB_LOG_RING_BYTES)))
}

pub fn push_web_log_line(line: &str) {
    if let Ok(mut ring) = web_log_ring().try_lock() {
        ring.push_line(line);
    }
}

pub fn web_log_tail_snapshot() -> String {
    let ctx = RedactionContext::from_env();
    match web_log_ring().try_lock() {
        Ok(ring) => ring.snapshot_redacted(&ctx),
        Err(_) => String::new(),
    }
}

pub fn log_tail_snapshot() -> String {
    let ctx = RedactionContext::from_env();
    let sink = log_sink().lock().unwrap_or_else(|e| e.into_inner());
    sink.snapshot_redacted(&ctx)
}

struct FrameTimeTracker {
    samples: [f32; FRAME_TIME_RING_CAP],
    len: usize,
    next: usize,
    last_present: Option<crate::clock::Instant>,
    total_frames: u64,
    total_ms: f64,
    session_spikes_33: u64,
    session_spikes_50: u64,
    session_spikes_100: u64,
    session_spikes_250: u64,
    session_max_ms: f32,
    pauses: u64,
}

impl FrameTimeTracker {
    const fn new() -> Self {
        Self {
            samples: [0.0; FRAME_TIME_RING_CAP],
            len: 0,
            next: 0,
            last_present: None,
            total_frames: 0,
            total_ms: 0.0,
            session_spikes_33: 0,
            session_spikes_50: 0,
            session_spikes_100: 0,
            session_spikes_250: 0,
            session_max_ms: 0.0,
            pauses: 0,
        }
    }

    fn reset(&mut self) {
        self.len = 0;
        self.next = 0;
        self.last_present = None;
        self.total_frames = 0;
        self.total_ms = 0.0;
        self.session_spikes_33 = 0;
        self.session_spikes_50 = 0;
        self.session_spikes_100 = 0;
        self.session_spikes_250 = 0;
        self.session_max_ms = 0.0;
        self.pauses = 0;
    }

    fn record_present(&mut self, now: crate::clock::Instant) {
        if let Some(prev) = self.last_present {
            let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
            self.record_interval_ms(dt_ms);
        }
        self.last_present = Some(now);
    }

    fn record_interval_ms(&mut self, dt_ms: f32) {
        if !dt_ms.is_finite() || dt_ms < 0.0 {
            return;
        }
        if dt_ms > PAUSE_THRESHOLD_MS {
            self.pauses += 1;
            return;
        }
        self.samples[self.next] = dt_ms;
        self.next = (self.next + 1) % FRAME_TIME_RING_CAP;
        if self.len < FRAME_TIME_RING_CAP {
            self.len += 1;
        }
        self.total_frames += 1;
        self.total_ms += f64::from(dt_ms);
        if dt_ms > self.session_max_ms {
            self.session_max_ms = dt_ms;
        }
        if dt_ms > 33.0 {
            self.session_spikes_33 += 1;
        }
        if dt_ms > 50.0 {
            self.session_spikes_50 += 1;
        }
        if dt_ms > 100.0 {
            self.session_spikes_100 += 1;
        }
        if dt_ms > 250.0 {
            self.session_spikes_250 += 1;
        }
    }

    fn format_summary(&self) -> Option<String> {
        if self.len == 0 {
            return None;
        }
        let mut recent = Vec::with_capacity(self.len);
        let mut r33 = 0u64;
        let mut r50 = 0u64;
        let mut r100 = 0u64;
        let mut r250 = 0u64;
        for &ms in &self.samples[..self.len] {
            recent.push(ms);
            if ms > 33.0 {
                r33 += 1;
            }
            if ms > 50.0 {
                r50 += 1;
            }
            if ms > 100.0 {
                r100 += 1;
            }
            if ms > 250.0 {
                r250 += 1;
            }
        }
        recent.sort_by(f32::total_cmp);
        let p50 = nearest_rank_percentile(&recent, 50);
        let p95 = nearest_rank_percentile(&recent, 95);
        let p99 = nearest_rank_percentile(&recent, 99);
        let recent_max = *recent.last().unwrap_or(&0.0);
        let avg_fps = if self.total_ms > 0.0 {
            (self.total_frames as f64) * 1000.0 / self.total_ms
        } else {
            0.0
        };
        Some(format!(
            "[perf] frames={} avg_fps={:.1} recent(n={}): p50={:.1}ms p95={:.1}ms p99={:.1}ms max={:.1}ms session_max={:.1}ms | spikes(recent/session): >33ms={}/{} >50ms={}/{} >100ms={}/{} >250ms={}/{} pauses(>2s)={}",
            self.total_frames,
            avg_fps,
            self.len,
            p50,
            p95,
            p99,
            recent_max,
            self.session_max_ms,
            r33,
            self.session_spikes_33,
            r50,
            self.session_spikes_50,
            r100,
            self.session_spikes_100,
            r250,
            self.session_spikes_250,
            self.pauses,
        ))
    }
}

fn nearest_rank_percentile(sorted: &[f32], pct: usize) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

static FRAME_TIMES: OnceLock<Mutex<FrameTimeTracker>> = OnceLock::new();

fn frame_time_tracker() -> &'static Mutex<FrameTimeTracker> {
    FRAME_TIMES.get_or_init(|| Mutex::new(FrameTimeTracker::new()))
}

pub fn record_frame_present(now: crate::clock::Instant) {
    if let Ok(mut tracker) = frame_time_tracker().try_lock() {
        tracker.record_present(now);
    }
}

pub fn record_frame_interval_ms(dt_ms: f32) {
    if let Ok(mut tracker) = frame_time_tracker().try_lock() {
        tracker.record_interval_ms(dt_ms);
    }
}

pub fn reset_frame_timings() {
    match frame_time_tracker().try_lock() {
        Ok(mut tracker) => tracker.reset(),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().reset(),
        Err(std::sync::TryLockError::WouldBlock) => {}
    }
}

pub fn frame_time_summary() -> Option<String> {
    match frame_time_tracker().try_lock() {
        Ok(tracker) => tracker.format_summary(),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().format_summary(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

fn append_perf_line(mut base: String, perf: Option<String>, max_bytes: usize) -> String {
    let Some(perf) = perf else {
        return base;
    };
    if base.is_empty() {
        return truncate_utf8_tail(&perf, max_bytes);
    }
    if !base.ends_with('\n') {
        base.push('\n');
    }
    base.push_str(&perf);
    truncate_utf8_tail(&base, max_bytes)
}

#[cfg(any(target_arch = "wasm32", test))]
struct LiveWebRecording {
    recorder: mandrake_rec::writer::Recorder,
    synced_commands: usize,
    tick: u32,
}

#[cfg(any(target_arch = "wasm32", test))]
static WEB_LIVE_RECORDING: OnceLock<Mutex<Option<LiveWebRecording>>> = OnceLock::new();

#[cfg(any(target_arch = "wasm32", test))]
fn web_live_recording() -> &'static Mutex<Option<LiveWebRecording>> {
    WEB_LIVE_RECORDING.get_or_init(|| Mutex::new(None))
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn init_web_live_recording(recorder: mandrake_rec::writer::Recorder, tick: u32) {
    if let Ok(mut slot) = web_live_recording().try_lock() {
        *slot = Some(LiveWebRecording {
            recorder,
            synced_commands: 0,
            tick,
        });
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn sync_web_live_recording(commands: &[mandrake_rec::CommandPacket], tick: u32) {
    if let Ok(mut slot) = web_live_recording().try_lock()
        && let Some(live) = slot.as_mut()
    {
        if let Some(new_commands) = commands.get(live.synced_commands..) {
            for cmd in new_commands {
                live.recorder.record_packet(cmd);
            }
            live.synced_commands = commands.len();
        }
        live.tick = tick;
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn finish_web_live_recording(commands: &[mandrake_rec::CommandPacket], tick: u32) {
    sync_web_live_recording(commands, tick);
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn clear_web_live_recording() {
    if let Ok(mut slot) = web_live_recording().try_lock() {
        *slot = None;
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn snapshot_web_live_recording_bytes() -> Option<Vec<u8>> {
    let cloned = match web_live_recording().try_lock() {
        Ok(slot) => slot.as_ref().map(|live| (live.recorder.clone(), live.tick)),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned
            .into_inner()
            .as_ref()
            .map(|live| (live.recorder.clone(), live.tick)),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    cloned.map(|(recorder, tick)| recorder.finish(tick))
}

struct LiveState {
    build: BuildInfo,
    environment: EnvironmentInfo,
    session: SessionTelemetry,
    config_file: Option<PathBuf>,
    last_recording_path: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    session_started_at: std::time::SystemTime,
}

fn apply_atomic_telemetry(session: &mut SessionTelemetry) {
    let tick = LIVE_TICK.load(Ordering::Relaxed);
    if tick != NO_TICK {
        session.tick = Some(tick);
    }
    if HAS_CAMERA.load(Ordering::Relaxed) {
        let cam = [
            f32::from_bits(LIVE_CAMERA[0].load(Ordering::Relaxed)),
            f32::from_bits(LIVE_CAMERA[1].load(Ordering::Relaxed)),
            f32::from_bits(LIVE_CAMERA[2].load(Ordering::Relaxed)),
            f32::from_bits(LIVE_CAMERA[3].load(Ordering::Relaxed)),
            f32::from_bits(LIVE_CAMERA[4].load(Ordering::Relaxed)),
            f32::from_bits(LIVE_CAMERA[5].load(Ordering::Relaxed)),
        ];
        if cam.iter().all(|v| v.is_finite()) {
            session.camera = Some(cam);
        }
    }
}

fn fallback_atomic_session() -> SessionTelemetry {
    let mut session = SessionTelemetry::default();
    apply_atomic_telemetry(&mut session);
    session
}

impl LiveState {
    fn new() -> Self {
        Self {
            build: current_build_info(),
            environment: EnvironmentInfo {
                os_version: detect_os_version(),
                ..Default::default()
            },
            session: SessionTelemetry::default(),
            config_file: None,
            last_recording_path: None,
            #[cfg(not(target_arch = "wasm32"))]
            session_started_at: std::time::SystemTime::now(),
        }
    }

    fn snapshot_session(&self, ctx: &RedactionContext) -> SessionTelemetry {
        let mut session = self.session.clone();
        apply_atomic_telemetry(&mut session);
        sanitize_session(&mut session, ctx);
        session
    }

    fn snapshot_environment(&self, ctx: &RedactionContext) -> EnvironmentInfo {
        let mut env = self.environment.clone();
        if let Some(v) = env.os_version.as_mut() {
            *v = truncate_utf8_head(&redact_text(v, ctx), MAX_SHORT_FIELD_BYTES);
        }
        if let Some(v) = env.gpu_name.as_mut() {
            *v = truncate_utf8_head(&redact_text(v, ctx), MAX_SHORT_FIELD_BYTES);
        }
        if let Some(v) = env.gpu_backend.as_mut() {
            *v = truncate_utf8_head(v, MAX_SHORT_FIELD_BYTES);
        }
        if let Some(v) = env.gpu_driver.as_mut() {
            *v = truncate_utf8_head(&redact_text(v, ctx), MAX_SHORT_FIELD_BYTES);
        }
        if let Some(v) = env.audio_backend.as_mut() {
            *v = truncate_utf8_head(v, MAX_SHORT_FIELD_BYTES);
        }
        if let Some(sf) = env.scale_factor
            && (!sf.is_finite() || sf <= 0.0)
        {
            env.scale_factor = None;
        }
        env
    }
}

static LIVE_STATE: OnceLock<Mutex<LiveState>> = OnceLock::new();

fn live_state() -> &'static Mutex<LiveState> {
    LIVE_STATE.get_or_init(|| Mutex::new(LiveState::new()))
}

pub fn current_build_info() -> BuildInfo {
    let surface = if cfg!(target_arch = "wasm32") {
        ReportSurface::Web
    } else if env_flag_truthy(ENV_LAUNCHED_BY_LAUNCHER) {
        ReportSurface::DesktopLauncher
    } else {
        ReportSurface::DesktopStandalone
    };
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: truncate_utf8_head(crate::screenshot::COMMIT, MAX_SHORT_FIELD_BYTES),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
        .to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        surface,
    }
}

fn env_flag_truthy(name: &str) -> bool {
    if cfg!(target_arch = "wasm32") {
        return false;
    }
    std::env::var(name).is_ok_and(|v| is_truthy_env(&v))
}

fn is_truthy_env(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
}

pub fn should_spawn_crash_launcher(
    headless: bool,
    env_launched_by_launcher: bool,
    env_no_crash_launcher: bool,
    is_test: bool,
) -> bool {
    !headless && !env_launched_by_launcher && !env_no_crash_launcher && !is_test
}

pub(crate) fn is_bug_bundle_shortcut(
    key: crate::controls::MythKey,
    held: crate::controls::Modifiers,
) -> bool {
    key.0 == F12_MYTH_KEY && held.shift && !held.ctrl && !held.alt
}

pub fn update_tick_atomic(tick: Option<u32>) {
    LIVE_TICK.store(tick.unwrap_or(NO_TICK), Ordering::Relaxed);
}

pub fn update_camera_atomic(camera: [f32; 6]) {
    if !camera.iter().all(|v| v.is_finite()) {
        return;
    }
    for (slot, val) in LIVE_CAMERA.iter().zip(camera) {
        slot.store(val.to_bits(), Ordering::Relaxed);
    }
    HAS_CAMERA.store(true, Ordering::Relaxed);
}

pub fn clear_camera_atomic() {
    HAS_CAMERA.store(false, Ordering::Relaxed);
}

pub fn record_raw_cli_args(args: &[String]) {
    let ctx = RedactionContext::from_env();
    let redacted = sanitize_cli_args(args, &ctx);
    let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
    state.session.cli_args = redacted;
}

pub fn init_session_from_args(args: &crate::args::Args) {
    let (chosen_game, _game_dir) = crate::tfl_game::chosen_game(args);
    let game_name = match chosen_game {
        mandrake_tag::tfl::Game::Myth2 => "myth2",
        mandrake_tag::tfl::Game::Tfl => "tfl",
        mandrake_tag::tfl::Game::Myth3 => "myth3",
    };
    let mode = if args.is_headless() {
        "headless"
    } else if args.net_host.is_some() {
        "multiplayer_host"
    } else if args.net_join.is_some() {
        "multiplayer_join"
    } else if args.replay.is_some() {
        "film_replay"
    } else if crate::args::wants_menu(args) {
        "menu"
    } else {
        "solo"
    };

    let conf_path = args.conf.clone().or_else(crate::conf::in_use);
    let graphics_preset = conf_path
        .as_deref()
        .and_then(detect_graphics_preset_from_file);
    let (vsync, _) = crate::startup::vsync_wanted(args);
    let (hdr_mode, _) = crate::startup::hdr_wanted(args);
    let render_flags = RenderFlags {
        water: Some(match args.water {
            Some(crate::args::Water::Enhanced) => "enhanced".to_owned(),
            Some(crate::args::Water::Low) => "low".to_owned(),
            Some(crate::args::Water::Off) | None => "off".to_owned(),
        }),
        fire: Some(match args.fire.unwrap_or_default() {
            crate::args::Fire::Enhanced => "enhanced".to_owned(),
            crate::args::Fire::Off => "off".to_owned(),
        }),
        fog: Some(
            args.fog
                .map(|f| f.name().to_owned())
                .unwrap_or_else(|| "auto".to_owned()),
        ),
        resolution_scale: Some((args.resolution_scale * 100.0).round().clamp(25.0, 200.0) as u32),
        hdr: Some(match hdr_mode {
            crate::args::HdrMode::Auto => "auto".to_owned(),
            crate::args::HdrMode::On => "on".to_owned(),
            crate::args::HdrMode::Off => "off".to_owned(),
        }),
        vsync: Some(vsync),
    };

    let raw_cli: Vec<String> = if cfg!(target_arch = "wasm32") {
        Vec::new()
    } else {
        std::env::args().skip(1).collect()
    };
    let ctx = RedactionContext::from_env();
    let cli_args = sanitize_cli_args(&raw_cli, &ctx);

    #[cfg(not(target_arch = "wasm32"))]
    IS_HEADLESS.store(args.is_headless(), Ordering::Relaxed);

    {
        let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
        state.config_file = conf_path;
        state.session.game = Some(game_name.to_owned());
        state.session.mode = Some(mode.to_owned());
        state.session.graphics_preset = graphics_preset;
        state.session.render_flags = Some(render_flags);
        if !cli_args.is_empty() {
            state.session.cli_args = cli_args;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test) {
        let tags_dir = match chosen_game {
            mandrake_tag::tfl::Game::Myth2 => args.archive.parent().map(Path::to_path_buf),
            mandrake_tag::tfl::Game::Tfl | mandrake_tag::tfl::Game::Myth3 => {
                _game_dir.as_ref().map(|d| d.join("tags"))
            }
        };
        let plugins_dir = match chosen_game {
            mandrake_tag::tfl::Game::Myth2 => args
                .archive
                .parent()
                .and_then(Path::parent)
                .map(|d| d.join("plugins")),
            mandrake_tag::tfl::Game::Tfl | mandrake_tag::tfl::Game::Myth3 => {
                _game_dir.as_ref().map(|d| d.join("plugins"))
            }
        };
        let plugin_names: Vec<String> = args
            .plugin
            .iter()
            .chain(args.enhancement_packs.iter())
            .chain(args.enhancement_pack.iter())
            .cloned()
            .collect();
        schedule_archive_digest_scan(tags_dir, plugins_dir, plugin_names);
    }

    flush_session_telemetry();
}

pub fn set_gpu_info(
    gpu_name: &str,
    gpu_backend: &str,
    driver: &str,
    driver_info: &str,
    window_size: [u32; 2],
    scale_factor: f32,
) {
    let gpu_driver = match (driver.trim(), driver_info.trim()) {
        ("", "") => None,
        (d, "") => Some(d.to_owned()),
        ("", info) => Some(info.to_owned()),
        (d, info) => Some(format!("{d} ({info})")),
    };
    {
        let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
        state.environment.gpu_name = Some(gpu_name.to_owned());
        state.environment.gpu_backend = Some(gpu_backend.to_owned());
        state.environment.gpu_driver = gpu_driver;
        state.environment.window_size = Some(window_size);
        if scale_factor.is_finite() && scale_factor > 0.0 {
            state.environment.scale_factor = Some(scale_factor);
        }
    }
    flush_session_telemetry();
}

pub fn set_window_metrics(window_size: [u32; 2], scale_factor: Option<f32>) {
    let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
    state.environment.window_size = Some(window_size);
    if let Some(sf) = scale_factor
        && sf.is_finite()
        && sf > 0.0
    {
        state.environment.scale_factor = Some(sf);
    }
}

pub fn set_audio_info(backend: Option<String>, sample_rate: Option<u32>) {
    let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
    state.environment.audio_backend = backend;
    state.environment.audio_sample_rate = sample_rate;
}

pub fn enter_menu(game: &str) {
    reset_frame_timings();
    update_tick_atomic(None);
    clear_camera_atomic();
    {
        let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
        state.session.game = Some(game.to_owned());
        state.session.mode = Some("menu".to_owned());
        state.session.map_name = None;
        state.session.mesh_tag = None;
        state.session.difficulty = None;
        state.session.tick = None;
        state.session.is_paused = None;
        state.session.game_speed = None;
        state.session.camera = None;
    }
    flush_session_telemetry();
}

#[allow(clippy::too_many_arguments)]
pub fn enter_map(
    game: &str,
    mode: &str,
    map_name: &str,
    mesh_tag: &str,
    difficulty: Option<i16>,
    game_speed: Option<f32>,
    is_paused: bool,
    active_plugins: &[String],
) {
    reset_frame_timings();
    #[cfg(any(target_arch = "wasm32", test))]
    if game != "myth2" {
        clear_web_live_recording();
    }
    update_tick_atomic(Some(0));
    {
        let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
        state.session.game = Some(game.to_owned());
        state.session.mode = Some(mode.to_owned());
        state.session.map_name = Some(map_name.to_owned());
        state.session.mesh_tag = Some(mesh_tag.to_owned());
        state.session.difficulty = difficulty.map(|d| difficulty_label(d).to_owned());
        state.session.tick = Some(0);
        state.session.is_paused = Some(is_paused);
        state.session.game_speed = game_speed.filter(|s| s.is_finite());
        if !active_plugins.is_empty() && state.session.active_plugins.is_empty() {
            state.session.active_plugins = active_plugins
                .iter()
                .take(MAX_LIST_ENTRIES)
                .map(|name| ArchiveDigest {
                    name: truncate_utf8_head(name, MAX_ARCHIVE_NAME_BYTES),
                    size_bytes: 0,
                    sha256_prefix: String::new(),
                })
                .collect();
        }
    }
    flush_session_telemetry();
}

pub fn set_pause_and_speed(is_paused: bool, game_speed: Option<f32>) {
    let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
    state.session.is_paused = Some(is_paused);
    if let Some(speed) = game_speed.filter(|s| s.is_finite()) {
        state.session.game_speed = Some(speed);
    }
}

pub fn set_last_recording_path(path: Option<PathBuf>) {
    let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
    state.last_recording_path = path;
}

pub fn last_recording_path() -> Option<PathBuf> {
    live_state()
        .try_lock()
        .ok()
        .and_then(|s| s.last_recording_path.clone())
}

pub fn set_web_build_commit(commit: &str) {
    let trimmed = commit.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(mut state) = live_state().try_lock() {
        state.build.commit = truncate_utf8_head(trimmed, MAX_SHORT_FIELD_BYTES);
    }
}

pub fn build_web_report_submission(
    kind: ReportKind,
    failure: Option<FailureInfo>,
    log_tail_override: Option<String>,
) -> ReportSubmission {
    let ctx = RedactionContext::from_env();
    // Use try_lock so a panic while holding state locks never deadlocks the hook.
    let (mut build, environment, session, config_file) = match live_state().try_lock() {
        Ok(state) => (
            state.build.clone(),
            state.snapshot_environment(&ctx),
            state.snapshot_session(&ctx),
            state.config_file.clone(),
        ),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            let state = poisoned.into_inner();
            (
                state.build.clone(),
                state.snapshot_environment(&ctx),
                state.snapshot_session(&ctx),
                state.config_file.clone(),
            )
        }
        Err(std::sync::TryLockError::WouldBlock) => (
            current_build_info(),
            EnvironmentInfo::default(),
            fallback_atomic_session(),
            None,
        ),
    };
    build.surface = ReportSurface::Web;

    let failure = failure.map(|f| redact_failure_info(f, &ctx));
    let max_log_bytes = WEB_LOG_RING_BYTES.min(MAX_LOG_TAIL_BYTES);
    let base_log = match log_tail_override {
        Some(raw) => truncate_utf8_tail(&redact_text(&raw, &ctx), max_log_bytes),
        None => web_log_tail_snapshot(),
    };
    let log_tail_text = append_perf_line(base_log, frame_time_summary(), max_log_bytes);
    let log_tail = (!log_tail_text.is_empty()).then_some(log_tail_text);

    let config_toml = config_file
        .or_else(crate::conf::in_use)
        .as_deref()
        .and_then(|p| read_redacted_config_toml(p, &ctx));

    let signature = compute_signature(
        kind,
        session.game.as_deref(),
        failure.as_ref().and_then(|f| f.location.as_deref()),
        failure.as_ref().and_then(|f| f.message.as_deref()),
    );

    ReportSubmission {
        schema_version: SCHEMA_VERSION,
        challenge: None,
        kind,
        signature,
        build,
        environment,
        session,
        failure,
        user: None,
        log_tail,
        config_toml,
        attachments: None,
    }
}

pub fn difficulty_label(difficulty: i16) -> &'static str {
    match difficulty {
        0 => "timid",
        1 => "simple",
        2 => "normal",
        3 => "heroic",
        4 => "legendary",
        _ => "unknown",
    }
}

pub fn flush_session_telemetry() {
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test)
        && let Some(config_dir) = crate::user_dirs::config_dir()
    {
        let _ = flush_session_telemetry_in(&config_dir);
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn flush_session_telemetry_in(config_dir: &Path) -> io::Result<PathBuf> {
    let ctx = RedactionContext::from_env();
    let session = {
        let state = live_state().lock().unwrap_or_else(|e| e.into_inner());
        state.snapshot_session(&ctx)
    };
    let path = last_session_path(config_dir);
    write_session_telemetry(&path, &session).map_err(io::Error::other)?;
    Ok(path)
}

#[cfg(not(target_arch = "wasm32"))]
pub struct RunningSentinel {
    path: Option<PathBuf>,
}

#[cfg(target_arch = "wasm32")]
pub struct RunningSentinel;

impl RunningSentinel {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn acquire() -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let config_dir = crate::user_dirs::config_dir()?;
        Self::acquire_in(&config_dir).ok()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn acquire() -> Option<Self> {
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn acquire_in(config_dir: &Path) -> io::Result<Self> {
        let path = running_lock_path(config_dir);
        let payload = format!(
            "pid={}\nstarted_at={}\n",
            std::process::id(),
            unix_timestamp_secs()
        );
        mandrake_common::desktop::write_replacing(&path, payload)?;
        Ok(Self { path: Some(path) })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for RunningSentinel {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn has_stale_running_sentinel(config_dir: &Path) -> bool {
    running_lock_path(config_dir).is_file()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn clear_running_sentinel(config_dir: &Path) {
    let _ = std::fs::remove_file(running_lock_path(config_dir));
}

#[cfg(not(target_arch = "wasm32"))]
pub fn install_panic_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            thread_local! {
                static IN_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            }
            let reentered = IN_HOOK.with(|flag| flag.replace(true));
            if reentered {
                prev(info);
                return;
            }
            let message = panic_payload_message(info);
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();

            let pending_path = if !cfg!(test) {
                crate::user_dirs::config_dir().and_then(|dir| {
                    write_failure_report_in(
                        &dir,
                        ReportKind::Panic,
                        FailureInfo {
                            message: Some(message),
                            location,
                            exit_code: Some(101),
                            signal: None,
                            backtrace: Some(backtrace),
                        },
                        None,
                        None,
                    )
                    .ok()
                })
            } else {
                None
            };

            prev(info);

            if let Some(path) = pending_path {
                handoff_to_launcher_or_fallback(&path, ReportKind::Panic);
            }
            IN_HOOK.with(|flag| flag.set(false));
        }));
    });
}

#[cfg(target_arch = "wasm32")]
pub fn install_panic_hook() {}

pub fn is_user_setup_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.is::<crate::IncompleteGameDataError>())
}

pub fn should_record_fatal_error(err: &anyhow::Error) -> bool {
    !is_user_setup_error(err)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn record_fatal_error(err: &anyhow::Error) {
    if cfg!(test) {
        return;
    }
    if !should_record_fatal_error(err) {
        let headless = IS_HEADLESS.load(Ordering::Relaxed);
        let launched_by_launcher = env_flag_truthy(ENV_LAUNCHED_BY_LAUNCHER);
        if !headless && !launched_by_launcher {
            mandrake_common::desktop::show_message_dialog(
                "Mandrake — Incomplete Game Data",
                &format!("{err:#}"),
                mandrake_common::desktop::DialogKind::Error,
            );
        }
        return;
    }
    let message = format!("{err:#}");
    let backtrace = match err.backtrace().status() {
        std::backtrace::BacktraceStatus::Captured => Some(err.backtrace().to_string()),
        _ => None,
    };
    let Some(config_dir) = crate::user_dirs::config_dir() else {
        return;
    };
    if let Ok(path) = write_failure_report_in(
        &config_dir,
        ReportKind::FatalError,
        FailureInfo {
            message: Some(message),
            location: None,
            exit_code: Some(1),
            signal: None,
            backtrace,
        },
        None,
        None,
    ) {
        handoff_to_launcher_or_fallback(&path, ReportKind::FatalError);
    }
}

#[cfg(target_arch = "wasm32")]
pub fn record_fatal_error(_err: &anyhow::Error) {}

pub fn record_hang(tick: Option<u32>, silent_ms: u64, phase: Option<&str>) {
    if let Some(t) = tick {
        update_tick_atomic(Some(t));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test)
        && let Some(config_dir) = crate::user_dirs::config_dir()
    {
        let _ = record_hang_in(&config_dir, tick, silent_ms, phase);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (silent_ms, phase);
}

#[cfg(not(target_arch = "wasm32"))]
pub fn record_hang_in(
    config_dir: &Path,
    tick: Option<u32>,
    silent_ms: u64,
    phase: Option<&str>,
) -> io::Result<PathBuf> {
    if let Some(t) = tick {
        update_tick_atomic(Some(t));
    }
    let phase_suffix = phase
        .filter(|p| !p.is_empty())
        .map(|p| format!(" (phase: {p})"))
        .unwrap_or_default();
    let detail = match tick {
        Some(t) => format!(
            "Window unresponsive for {} s at game tick {t}{phase_suffix}",
            silent_ms / 1000
        ),
        None => format!(
            "Window unresponsive for {} s with no active map{phase_suffix}",
            silent_ms / 1000
        ),
    };
    write_failure_report_in(
        config_dir,
        ReportKind::Hang,
        FailureInfo {
            message: Some(detail),
            location: None,
            exit_code: None,
            signal: None,
            backtrace: None,
        },
        None,
        None,
    )
}

pub fn record_sim_stop(reason: &str, detail: &str, film_path: Option<&Path>) -> Option<PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test)
        && let Some(config_dir) = crate::user_dirs::config_dir()
    {
        return record_sim_stop_in(&config_dir, reason, detail, film_path).ok();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = film_path;
        crate::web::notify_sim_stop(reason, detail);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (reason, detail, film_path);
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn record_sim_stop_in(
    config_dir: &Path,
    reason: &str,
    detail: &str,
    film_path: Option<&Path>,
) -> io::Result<PathBuf> {
    write_failure_report_in(
        config_dir,
        ReportKind::SimStop,
        FailureInfo {
            message: Some(format!("{reason}: {detail}")),
            location: None,
            exit_code: None,
            signal: None,
            backtrace: None,
        },
        film_path.map(Path::to_path_buf),
        None,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn record_manual_bundle(
    size: (u32, u32),
    pixels: &crate::screenshot::Pixels,
    film_path: Option<&Path>,
) -> io::Result<PathBuf> {
    let config_dir = crate::user_dirs::config_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "config directory unavailable"))?;
    record_manual_bundle_in(&config_dir, size, pixels, film_path)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn record_manual_bundle_in(
    config_dir: &Path,
    size: (u32, u32),
    pixels: &crate::screenshot::Pixels,
    film_path: Option<&Path>,
) -> io::Result<PathBuf> {
    let dir = crash_dir(config_dir);
    std::fs::create_dir_all(&dir)?;
    let ts = next_pending_timestamp_ms();
    let shot_path = dir.join(format!("shot-{ts}.png"));
    let written_shot = match write_bounded_png(&shot_path, size, pixels) {
        Ok(()) => Some(shot_path),
        Err(e) => {
            tracing::warn!("bug bundle screenshot write failed: {e}");
            None
        }
    };
    let pending = write_failure_report_in(
        config_dir,
        ReportKind::Manual,
        FailureInfo {
            message: Some("User-triggered in-game bug report".to_owned()),
            location: None,
            exit_code: None,
            signal: None,
            backtrace: None,
        },
        film_path.map(Path::to_path_buf),
        written_shot,
    )?;
    prune_old_crash_files(&dir, "shot-", ".png", MAX_PENDING_REPORTS);
    Ok(pending)
}

#[cfg(not(target_arch = "wasm32"))]
fn write_bounded_png(
    path: &Path,
    (width, height): (u32, u32),
    pixels: &crate::screenshot::Pixels,
) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty screenshot dimensions",
        ));
    }
    let rgba = pixels.to_rgba8();
    let base = image::RgbaImage::from_raw(width, height, rgba.into_owned())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pixel buffer mismatch"))?;

    let caps = [(1920u32, 1080u32), (1280, 720), (960, 540), (640, 360)];
    let mut last_bytes = Vec::new();
    for (max_w, max_h) in caps {
        let img = fit_within(&base, max_w, max_h);
        let mut encoded = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut encoded,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        );
        image::ImageEncoder::write_image(
            encoder,
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(io::Error::other)?;
        if encoded.len() <= MAX_SCREENSHOT_BYTES {
            mandrake_common::desktop::write_replacing(path, encoded)?;
            return Ok(());
        }
        last_bytes = encoded;
    }
    Err(io::Error::other(format!(
        "encoded screenshot ({} bytes) exceeds {} byte budget",
        last_bytes.len(),
        MAX_SCREENSHOT_BYTES
    )))
}

#[cfg(not(target_arch = "wasm32"))]
fn fit_within(
    img: &image::RgbaImage,
    max_w: u32,
    max_h: u32,
) -> std::borrow::Cow<'_, image::RgbaImage> {
    let (w, h) = (img.width(), img.height());
    if w <= max_w && h <= max_h {
        return std::borrow::Cow::Borrowed(img);
    }
    let scale = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h));
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    std::borrow::Cow::Owned(image::imageops::resize(
        img,
        nw,
        nh,
        image::imageops::FilterType::Triangle,
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_failure_report_in(
    config_dir: &Path,
    kind: ReportKind,
    failure: FailureInfo,
    explicit_film_path: Option<PathBuf>,
    screenshot_path: Option<PathBuf>,
) -> io::Result<PathBuf> {
    let ctx = RedactionContext::from_env();
    // Use try_lock so a panic or hang while holding LIVE_STATE or LOG_SINK never deadlocks.
    let (build, environment, session, config_file, candidate_film, started_at) =
        match live_state().try_lock() {
            Ok(state) => (
                state.build.clone(),
                state.snapshot_environment(&ctx),
                state.snapshot_session(&ctx),
                state.config_file.clone(),
                state.last_recording_path.clone(),
                state.session_started_at,
            ),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                let state = poisoned.into_inner();
                (
                    state.build.clone(),
                    state.snapshot_environment(&ctx),
                    state.snapshot_session(&ctx),
                    state.config_file.clone(),
                    state.last_recording_path.clone(),
                    state.session_started_at,
                )
            }
            Err(std::sync::TryLockError::WouldBlock) => (
                current_build_info(),
                EnvironmentInfo::default(),
                fallback_atomic_session(),
                None,
                None,
                std::time::SystemTime::now(),
            ),
        };

    let _ = write_session_telemetry(&last_session_path(config_dir), &session);

    let failure = redact_failure_info(failure, &ctx);
    let log_tail = match log_sink().try_lock() {
        Ok(sink) => {
            let text = sink.snapshot_redacted(&ctx);
            (!text.is_empty()).then_some(text)
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            let text = poisoned.into_inner().snapshot_redacted(&ctx);
            (!text.is_empty()).then_some(text)
        }
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    let config_toml = config_file
        .as_deref()
        .and_then(|p| read_redacted_config_toml(p, &ctx));
    let film_path = explicit_film_path
        .or_else(|| resolve_recent_film(candidate_film.as_deref(), started_at))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned());
    let screenshot_path = screenshot_path
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned());

    let report = PendingCrashReport {
        schema_version: SCHEMA_VERSION,
        created_at: unix_timestamp_secs(),
        kind,
        build,
        environment,
        session,
        failure: Some(failure),
        log_tail,
        config_toml,
        film_path,
        screenshot_path,
    };

    let dir = crash_dir(config_dir);
    let ts = next_pending_timestamp_ms();
    let pending_path = dir.join(format!("pending-{ts}.json"));
    write_pending_report(&pending_path, &report).map_err(io::Error::other)?;
    prune_old_crash_files(&dir, "pending-", ".json", MAX_PENDING_REPORTS);

    Ok(pending_path)
}

#[cfg(not(target_arch = "wasm32"))]
fn handoff_to_launcher_or_fallback(pending_path: &Path, kind: ReportKind) {
    let headless = IS_HEADLESS.load(Ordering::Relaxed);
    let launched_by_launcher = env_flag_truthy(ENV_LAUNCHED_BY_LAUNCHER);
    let no_crash_launcher = env_flag_truthy(ENV_NO_CRASH_LAUNCHER);

    eprintln!("mandrake: crash report saved to {}", pending_path.display());

    if should_spawn_crash_launcher(
        headless,
        launched_by_launcher,
        no_crash_launcher,
        cfg!(test),
    ) && let Some(launcher) = mandrake_common::desktop::resolve_mandrake_launcher_binary()
        && spawn_crash_launcher(&launcher, pending_path).is_ok()
    {
        return;
    }

    if !headless && !launched_by_launcher && !cfg!(test) {
        let title = match kind {
            ReportKind::Panic => "Mandrake Crashed",
            _ => "Mandrake Encountered a Fatal Error",
        };
        let body = format!(
            "A redacted crash report was saved to:\n{}\n\nOpen Mandrake Launcher to review and submit it.",
            pending_path.display()
        );
        mandrake_common::desktop::show_message_dialog(
            title,
            &body,
            mandrake_common::desktop::DialogKind::Error,
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_crash_launcher(launcher: &Path, pending_path: &Path) -> io::Result<()> {
    use std::process::{Command, Stdio};

    Command::new(launcher)
        .arg("--report-crash")
        .arg(pending_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(not(target_arch = "wasm32"))]
fn prune_old_crash_files(dir: &Path, prefix: &str, suffix: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut matching: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            (name.starts_with(prefix) && name.ends_with(suffix)).then(|| (name, e.path()))
        })
        .collect();
    if matching.len() <= keep {
        return;
    }
    matching.sort_by(|a, b| a.0.cmp(&b.0));
    let remove_count = matching.len() - keep;
    for (_, path) in matching.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_recent_film(
    candidate: Option<&Path>,
    session_started_at: std::time::SystemTime,
) -> Option<PathBuf> {
    let path = candidate?;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    let slack = session_started_at
        .checked_sub(std::time::Duration::from_secs(2))
        .unwrap_or(session_started_at);
    (modified >= slack).then(|| path.to_path_buf())
}

fn read_redacted_config_toml(path: &Path, ctx: &RedactionContext) -> Option<String> {
    let text = crate::config_store::read_to_string(path).ok()?;
    let redacted = redact_config_toml(&text, ctx);
    Some(truncate_utf8_head(&redacted, MAX_CONFIG_TOML_BYTES))
}

#[cfg(not(target_arch = "wasm32"))]
const ARCHIVE_DIGEST_CACHE_VERSION: u64 = 1;
#[cfg(not(target_arch = "wasm32"))]
const ARCHIVE_DIGEST_CACHE_MAX_ENTRIES: usize = 512;

#[cfg(not(target_arch = "wasm32"))]
pub fn archive_digest_cache_path(config_dir: &Path) -> PathBuf {
    crash_dir(config_dir).join("archive-digests.json")
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
struct ArchiveDigestCache {
    entries: std::collections::BTreeMap<(String, u64, u64), String>,
    dirty: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl ArchiveDigestCache {
    fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        parse_digest_cache_json(&text).unwrap_or_default()
    }

    fn get(&self, name: &str, size_bytes: u64, mtime_secs: u64) -> Option<&str> {
        self.entries
            .get(&(name.to_owned(), size_bytes, mtime_secs))
            .map(String::as_str)
    }

    fn insert(&mut self, name: String, size_bytes: u64, mtime_secs: u64, sha256_prefix: String) {
        let key = (name, size_bytes, mtime_secs);
        if self.entries.get(&key).map(String::as_str) == Some(sha256_prefix.as_str()) {
            return;
        }
        while self.entries.len() >= ARCHIVE_DIGEST_CACHE_MAX_ENTRIES {
            let Some(first_key) = self.entries.keys().next().cloned() else {
                break;
            };
            self.entries.remove(&first_key);
        }
        self.entries.insert(key, sha256_prefix);
        self.dirty = true;
    }

    fn save_if_dirty(&mut self, path: &Path) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serialize_digest_cache_json(&self.entries);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive-digests.json");
        let tmp = path.with_file_name(format!("{file_name}.tmp.{}", std::process::id()));
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(payload.as_bytes())?;
            let _ = f.sync_all();
        }
        #[cfg(windows)]
        let rename_res = std::fs::rename(&tmp, path).or_else(|err| {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp, path).map_err(|_| err)
        });
        #[cfg(not(windows))]
        let rename_res = std::fs::rename(&tmp, path);
        if let Err(err) = rename_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        self.dirty = false;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(not(target_arch = "wasm32"))]
fn serialize_digest_cache_json(
    entries: &std::collections::BTreeMap<(String, u64, u64), String>,
) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(64 + entries.len() * 96);
    let _ = write!(
        out,
        "{{\"version\":{ARCHIVE_DIGEST_CACHE_VERSION},\"entries\":["
    );
    for (idx, ((name, size_bytes, mtime_secs), sha256_prefix)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        write_json_string(&mut out, name);
        let _ = write!(
            out,
            ",\"size_bytes\":{size_bytes},\"mtime_secs\":{mtime_secs},\"sha256_prefix\":"
        );
        write_json_string(&mut out, sha256_prefix);
        out.push('}');
    }
    out.push_str("]}\n");
    out
}

#[cfg(not(target_arch = "wasm32"))]
struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> JsonCursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, expected: u8) -> Option<()> {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_u64(&mut self) -> Option<u64> {
        self.skip_ws();
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse::<u64>()
            .ok()
    }

    fn parse_string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex =
                            std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?).ok()?;
                        self.pos += 4;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                let ch = rest.chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }

    fn skip_value(&mut self) -> Option<()> {
        match self.peek()? {
            b'"' => {
                self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.eat(b'{')?;
                if self.peek() == Some(b'}') {
                    self.eat(b'}')?;
                    return Some(());
                }
                loop {
                    self.parse_string()?;
                    self.eat(b':')?;
                    self.skip_value()?;
                    if self.peek() == Some(b',') {
                        self.eat(b',')?;
                    } else {
                        break;
                    }
                }
                self.eat(b'}')
            }
            b'[' => {
                self.eat(b'[')?;
                if self.peek() == Some(b']') {
                    self.eat(b']')?;
                    return Some(());
                }
                loop {
                    self.skip_value()?;
                    if self.peek() == Some(b',') {
                        self.eat(b',')?;
                    } else {
                        break;
                    }
                }
                self.eat(b']')
            }
            _ => {
                while let Some(&b) = self.bytes.get(self.pos) {
                    if matches!(b, b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t') {
                        break;
                    }
                    self.pos += 1;
                }
                Some(())
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_digest_cache_json(text: &str) -> Option<ArchiveDigestCache> {
    let mut cur = JsonCursor::new(text);
    cur.eat(b'{')?;
    let mut version = None;
    let mut entries = std::collections::BTreeMap::new();
    if cur.peek() != Some(b'}') {
        loop {
            let key = cur.parse_string()?;
            cur.eat(b':')?;
            match key.as_str() {
                "version" => version = Some(cur.parse_u64()?),
                "entries" => {
                    cur.eat(b'[')?;
                    if cur.peek() != Some(b']') {
                        loop {
                            cur.eat(b'{')?;
                            let mut name = None;
                            let mut size_bytes = None;
                            let mut mtime_secs = None;
                            let mut sha256_prefix = None;
                            if cur.peek() != Some(b'}') {
                                loop {
                                    let field = cur.parse_string()?;
                                    cur.eat(b':')?;
                                    match field.as_str() {
                                        "name" => name = Some(cur.parse_string()?),
                                        "size_bytes" => size_bytes = Some(cur.parse_u64()?),
                                        "mtime_secs" => mtime_secs = Some(cur.parse_u64()?),
                                        "sha256_prefix" => {
                                            sha256_prefix = Some(cur.parse_string()?)
                                        }
                                        _ => cur.skip_value()?,
                                    }
                                    if cur.peek() == Some(b',') {
                                        cur.eat(b',')?;
                                    } else {
                                        break;
                                    }
                                }
                            }
                            cur.eat(b'}')?;
                            if let (Some(n), Some(sz), Some(mt), Some(h)) =
                                (name, size_bytes, mtime_secs, sha256_prefix)
                                && entries.len() < ARCHIVE_DIGEST_CACHE_MAX_ENTRIES
                            {
                                entries.insert((n, sz, mt), h);
                            }
                            if cur.peek() == Some(b',') {
                                cur.eat(b',')?;
                            } else {
                                break;
                            }
                        }
                    }
                    cur.eat(b']')?;
                }
                _ => cur.skip_value()?,
            }
            if cur.peek() == Some(b',') {
                cur.eat(b',')?;
            } else {
                break;
            }
        }
    }
    cur.eat(b'}')?;
    if version != Some(ARCHIVE_DIGEST_CACHE_VERSION) {
        return None;
    }
    Some(ArchiveDigestCache {
        entries,
        dirty: false,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn schedule_archive_digest_scan(
    tags_dir: Option<PathBuf>,
    plugins_dir: Option<PathBuf>,
    plugin_names: Vec<String>,
) {
    let scan_gen = ARCHIVE_SCAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let cache_path = crate::user_dirs::config_dir().map(|d| archive_digest_cache_path(&d));
    let _ = std::thread::Builder::new()
        .name("m2-archive-digest".to_owned())
        .spawn(move || {
            let mut cache = cache_path
                .as_deref()
                .map(ArchiveDigestCache::load)
                .unwrap_or_default();
            let archives = tags_dir
                .as_deref()
                .map(|dir| scan_archive_dir(dir, &mut cache))
                .unwrap_or_default();
            let plugins = plugins_dir
                .as_deref()
                .map(|dir| scan_plugin_names(dir, &plugin_names, &mut cache))
                .unwrap_or_default();
            if let Some(path) = cache_path.as_deref() {
                let _ = cache.save_if_dirty(path);
            }
            if ARCHIVE_SCAN_GEN.load(Ordering::SeqCst) != scan_gen {
                return;
            }
            {
                let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
                state.session.tag_archives = archives;
                if !plugins.is_empty() {
                    state.session.active_plugins = plugins;
                }
            }
            flush_session_telemetry();
        });
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_archive_dir(dir: &Path, cache: &mut ArchiveDigestCache) -> Vec<ArchiveDigest> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
        .into_iter()
        .take(MAX_LIST_ENTRIES)
        .filter_map(|p| digest_archive_file_with_cache(&p, cache, hash_archive_file_prefix))
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_plugin_names(
    plugins_dir: &Path,
    names: &[String],
    cache: &mut ArchiveDigestCache,
) -> Vec<ArchiveDigest> {
    let mut out = Vec::new();
    for name in names.iter().take(MAX_LIST_ENTRIES) {
        let direct = plugins_dir.join(name);
        let with_tag = plugins_dir.join(format!("{name}.tag"));
        if let Some(d) = digest_archive_file_with_cache(&direct, cache, hash_archive_file_prefix)
            .or_else(|| digest_archive_file_with_cache(&with_tag, cache, hash_archive_file_prefix))
        {
            out.push(d);
        } else {
            out.push(ArchiveDigest {
                name: truncate_utf8_head(name, MAX_ARCHIVE_NAME_BYTES),
                size_bytes: 0,
                sha256_prefix: String::new(),
            });
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn hash_archive_file_prefix(path: &Path) -> Option<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let digest = hasher.finalize();
    let hex = hex_encode(&digest);
    Some(hex[..MAX_HASH_PREFIX_LEN.min(hex.len())].to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn digest_archive_file_with_cache<F>(
    path: &Path,
    cache: &mut ArchiveDigestCache,
    hash_fn: F,
) -> Option<ArchiveDigest>
where
    F: FnOnce(&Path) -> Option<String>,
{
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let size_bytes = meta.len();
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let sha256_prefix = if let Some(mtime) = mtime_secs
        && let Some(cached) = cache.get(&name, size_bytes, mtime)
    {
        cached.to_owned()
    } else {
        let computed = hash_fn(path)?;
        if let Some(mtime) = mtime_secs {
            cache.insert(name.clone(), size_bytes, mtime, computed.clone());
        }
        computed
    };
    Some(ArchiveDigest {
        name: truncate_utf8_head(&name, MAX_ARCHIVE_NAME_BYTES),
        size_bytes,
        sha256_prefix,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub fn digest_archive_file(path: &Path) -> Option<ArchiveDigest> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let sha256_prefix = hash_archive_file_prefix(path)?;
    Some(ArchiveDigest {
        name: truncate_utf8_head(&name, MAX_ARCHIVE_NAME_BYTES),
        size_bytes: meta.len(),
        sha256_prefix,
    })
}

fn detect_graphics_preset_from_file(path: &Path) -> Option<String> {
    let text = crate::config_store::read_to_string(path).ok()?;
    let state = mandrake_conf::read_preferences(&text).ok()?;
    let label = match state.preset() {
        mandrake_conf::PreferencesPreset::ModernRetro => "modern_retro",
        mandrake_conf::PreferencesPreset::TwiceBornHd => "twice_born_hd",
        mandrake_conf::PreferencesPreset::Original => "original",
        mandrake_conf::PreferencesPreset::Custom => "custom",
    };
    Some(label.to_owned())
}

pub(crate) fn panic_payload_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "panic occurred".to_owned()
    }
}

fn redact_failure_info(mut failure: FailureInfo, ctx: &RedactionContext) -> FailureInfo {
    if let Some(msg) = failure.message.as_mut() {
        *msg = truncate_utf8_head(&redact_text(msg, ctx), MAX_FAILURE_MESSAGE_BYTES);
    }
    if let Some(loc) = failure.location.as_mut() {
        *loc = truncate_utf8_head(&redact_text(loc, ctx), MAX_LOCATION_BYTES);
    }
    if let Some(bt) = failure.backtrace.as_mut() {
        *bt = truncate_utf8_head(&redact_text(bt, ctx), MAX_BACKTRACE_BYTES);
    }
    failure
}

fn sanitize_session(session: &mut SessionTelemetry, ctx: &RedactionContext) {
    for opt in [
        &mut session.game,
        &mut session.mode,
        &mut session.map_name,
        &mut session.mesh_tag,
        &mut session.difficulty,
        &mut session.graphics_preset,
    ] {
        if let Some(v) = opt.as_mut() {
            *v = truncate_utf8_head(&redact_text(v, ctx), MAX_SHORT_FIELD_BYTES);
        }
    }
    if let Some(speed) = session.game_speed
        && !speed.is_finite()
    {
        session.game_speed = None;
    }
    if let Some(cam) = session.camera
        && !cam.iter().all(|v| v.is_finite())
    {
        session.camera = None;
    }
    session.cli_args = sanitize_cli_args(&session.cli_args, ctx);
    session.tag_archives.truncate(MAX_LIST_ENTRIES);
    session.active_plugins.truncate(MAX_LIST_ENTRIES);
}

#[cfg(not(target_arch = "wasm32"))]
fn next_pending_timestamp_ms() -> u64 {
    let now_ms = crate::clock::SystemTime::now()
        .duration_since(crate::clock::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut prev = LAST_PENDING_TS.load(Ordering::Relaxed);
    loop {
        let next = now_ms.max(prev.saturating_add(1));
        match LAST_PENDING_TS.compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::Relaxed)
        {
            Ok(_) => return next,
            Err(actual) => prev = actual,
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use mandrake_common::report::{
        read_pending_report, read_session_telemetry, validate_submission,
    };

    static TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

    fn unique_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mandrake-crash-report-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rolling_log_rotates_and_enforces_disk_and_ring_caps() {
        let dir = unique_temp_dir("rolling-log");
        let logs = logs_dir(&dir);

        let mut sink1 = RollingLogSink::new();
        sink1.open_in(&logs, 1024).unwrap();
        sink1.push(b"session-1 line A\n");
        drop(sink1);

        assert_eq!(
            std::fs::read_to_string(logs.join("latest.log")).unwrap(),
            "session-1 line A\n"
        );
        assert!(!logs.join("previous.log").exists());

        let mut sink2 = RollingLogSink::new();
        sink2.open_in(&logs, 1024).unwrap();
        assert_eq!(
            std::fs::read_to_string(logs.join("previous.log")).unwrap(),
            "session-1 line A\n"
        );

        let player_home = concat!("/", "home", "/player");
        for i in 0..120 {
            let line = format!("session-2 log entry {i:04} from {player_home}/secret\n");
            sink2.push(line.as_bytes());
        }

        let on_disk = std::fs::read(logs.join("latest.log")).unwrap();
        assert!(on_disk.len() <= 1024, "disk log grew to {}", on_disk.len());
        let disk_text = String::from_utf8_lossy(&on_disk);
        assert!(disk_text.contains("session-2 log entry 0119"));

        let ctx = RedactionContext::default()
            .with_home_dir(player_home)
            .with_username("player");
        let tail = sink2.snapshot_redacted(&ctx);
        assert!(tail.len() <= MAX_LOG_TAIL_BYTES);
        assert!(tail.contains("session-2 log entry 0119"));
        assert!(!tail.contains("player"));

        let mut huge_ring = BoundedTailBuffer::new(64);
        for i in 0..20 {
            huge_ring.push_slice(format!("line-{i:02}\n").as_bytes());
        }
        let ring_text = huge_ring.snapshot_utf8();
        assert!(ring_text.len() <= 64);
        assert!(ring_text.contains("line-19"));
        assert!(!ring_text.contains("line-00"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_sentinel_created_on_acquire_and_removed_on_clean_drop() {
        let dir = unique_temp_dir("sentinel");
        assert!(!has_stale_running_sentinel(&dir));

        {
            let _guard = RunningSentinel::acquire_in(&dir).unwrap();
            assert!(has_stale_running_sentinel(&dir));
            let content = std::fs::read_to_string(running_lock_path(&dir)).unwrap();
            assert!(content.contains(&format!("pid={}", std::process::id())));
        }

        assert!(!has_stale_running_sentinel(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_telemetry_atomic_round_trip_and_redaction() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("telemetry");
        record_raw_cli_args(&[
            "--game".to_owned(),
            "myth2".to_owned(),
            "--net-join".to_owned(),
            "203.0.113.42:3453".to_owned(),
            "--net-password".to_owned(),
            "LobbyPass99".to_owned(),
            "--net-name".to_owned(),
            "HiddenAlias".to_owned(),
            "--conf".to_owned(),
            concat!("/", "home", "/player/.config/mandrake/mandrake.toml").to_owned(),
        ]);
        enter_map(
            "myth2",
            "solo",
            "Willow Creek",
            "02wi",
            Some(2),
            Some(1.0),
            false,
            &[],
        );
        update_tick_atomic(Some(4321));
        update_camera_atomic([10.0, 20.0, 3.0, 15.0, 0.5, 0.4]);

        let written = flush_session_telemetry_in(&dir).unwrap();
        let loaded = read_session_telemetry(&written).unwrap();
        assert_eq!(loaded.game.as_deref(), Some("myth2"));
        assert_eq!(loaded.mode.as_deref(), Some("solo"));
        assert_eq!(loaded.map_name.as_deref(), Some("Willow Creek"));
        assert_eq!(loaded.mesh_tag.as_deref(), Some("02wi"));
        assert_eq!(loaded.difficulty.as_deref(), Some("normal"));
        assert_eq!(loaded.tick, Some(4321));
        assert_eq!(loaded.camera, Some([10.0, 20.0, 3.0, 15.0, 0.5, 0.4]));
        assert!(loaded.cli_args.iter().any(|a| a == "<IP>"));
        assert!(loaded.cli_args.iter().any(|a| a == "<REDACTED>"));
        assert!(loaded.cli_args.iter().any(|a| a == "<PLAYER>"));
        assert!(!loaded.cli_args.iter().any(|a| a.contains("203.0.113.42")));
        assert!(!loaded.cli_args.iter().any(|a| a.contains("LobbyPass99")));
        assert!(!loaded.cli_args.iter().any(|a| a.contains("HiddenAlias")));
        assert!(!loaded.cli_args.iter().any(|a| a.contains("player")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_reports_redact_validate_and_prune_to_five() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("pending-prune");
        let fake_conf = dir.join("mandrake.toml");
        let player_home = concat!("/", "home", "/player");
        std::fs::write(
            &fake_conf,
            format!(
                "[net]\nname = \"SecretPlayer\"\nteam = \"SecretTeam\"\naddress = \"198.51.100.7:3453\"\n\
                 [net.metaserver]\nlogin = \"meta_account\"\npassword = \"deadbeef0123\"\nhost_override = \"meta.private.example:6321\"\n\
                 [game]\nmyth2_data = \"{player_home}/Myth2\"\n"
            ),
        )
        .unwrap();
        let prev_conf = {
            let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
            state.config_file.replace(fake_conf)
        };

        let mut written_paths = Vec::new();
        for i in 0..7 {
            let p = write_failure_report_in(
                &dir,
                if i % 2 == 0 {
                    ReportKind::Panic
                } else {
                    ReportKind::FatalError
                },
                FailureInfo {
                    message: Some(format!(
                        "boom #{i} at {player_home}/path connecting 198.51.100.9"
                    )),
                    location: Some(format!("{player_home}/src/main.rs:42:7")),
                    exit_code: Some(101),
                    signal: None,
                    backtrace: Some(format!("0: {player_home}/bin/mandrake")),
                },
                None,
                None,
            )
            .unwrap();
            written_paths.push(p);
        }

        let remaining: Vec<PathBuf> = std::fs::read_dir(crash_dir(&dir))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pending-") && n.ends_with(".json"))
            })
            .collect();
        assert_eq!(remaining.len(), MAX_PENDING_REPORTS);
        assert!(!written_paths[0].exists());
        assert!(!written_paths[1].exists());
        assert!(written_paths[6].exists());

        let latest = read_pending_report(&written_paths[6]).unwrap();
        assert_eq!(latest.schema_version, SCHEMA_VERSION);
        let failure = latest.failure.as_ref().unwrap();
        let msg = failure.message.as_deref().unwrap();
        assert!(!msg.contains("player"));
        assert!(!msg.contains("198.51.100.9"));
        assert!(msg.contains("<IP>"));
        let conf_text = latest.config_toml.as_deref().unwrap();
        for leaked in [
            "SecretPlayer",
            "SecretTeam",
            "198.51.100.7",
            "meta_account",
            "deadbeef0123",
            "meta.private.example",
            "player",
        ] {
            assert!(!conf_text.contains(leaked), "leaked {leaked}");
        }
        assert!(conf_text.contains("<PLAYER>"));
        assert!(conf_text.contains("<TEAM>"));
        assert!(conf_text.contains("<LOGIN>"));
        assert!(conf_text.contains("<REDACTED>"));

        let sub = latest.into_submission(None, None, None);
        assert!(validate_submission(&sub).is_ok());

        {
            let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
            state.config_file = prev_conf;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hang_sim_stop_and_manual_bundle_write_valid_pending_reports() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("hang-manual");
        let hang_path = record_hang_in(&dir, Some(900), 21_000, Some("queue_present")).unwrap();
        let hang = read_pending_report(&hang_path).unwrap();
        assert_eq!(hang.kind, ReportKind::Hang);
        assert_eq!(hang.session.tick, Some(900));
        assert_eq!(
            hang.failure.as_ref().and_then(|f| f.message.as_deref()),
            Some("Window unresponsive for 21 s at game tick 900 (phase: queue_present)")
        );
        assert!(validate_submission(&hang.into_submission(None, None, None)).is_ok());

        let idle_hang_path = record_hang_in(&dir, None, 20_000, None).unwrap();
        let idle_hang = read_pending_report(&idle_hang_path).unwrap();
        assert_eq!(
            idle_hang
                .failure
                .as_ref()
                .and_then(|f| f.message.as_deref()),
            Some("Window unresponsive for 20 s with no active map")
        );
        assert!(validate_submission(&idle_hang.into_submission(None, None, None)).is_ok());

        let stop_path =
            record_sim_stop_in(&dir, "out_of_sync", "tick 1024 mismatch", None).unwrap();
        let stop = read_pending_report(&stop_path).unwrap();
        assert_eq!(stop.kind, ReportKind::SimStop);
        assert!(
            stop.failure
                .as_ref()
                .and_then(|f| f.message.as_deref())
                .is_some_and(|m| m.contains("out_of_sync"))
        );
        assert!(validate_submission(&stop.into_submission(None, None, None)).is_ok());

        let film_file = dir.join("LAST RECORDING");
        std::fs::write(&film_file, b"synthetic-film-bytes").unwrap();
        let pixels = crate::screenshot::Pixels::Rgba8(vec![128u8; 32 * 24 * 4]);
        let manual_path =
            record_manual_bundle_in(&dir, (32, 24), &pixels, Some(&film_file)).unwrap();
        let manual = read_pending_report(&manual_path).unwrap();
        assert_eq!(manual.kind, ReportKind::Manual);
        assert_eq!(
            manual.film_path.as_deref(),
            Some(film_file.to_string_lossy().as_ref())
        );
        let shot = PathBuf::from(manual.screenshot_path.as_deref().unwrap());
        assert!(shot.is_file());
        let shot_bytes = std::fs::read(&shot).unwrap();
        assert!(shot_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launcher_handoff_gating_respects_headless_and_env_flags() {
        assert!(should_spawn_crash_launcher(false, false, false, false));
        assert!(!should_spawn_crash_launcher(true, false, false, false));
        assert!(!should_spawn_crash_launcher(false, true, false, false));
        assert!(!should_spawn_crash_launcher(false, false, true, false));
        assert!(!should_spawn_crash_launcher(false, false, false, true));
    }

    #[test]
    fn shift_f12_shortcut_is_disjoint_from_f12_alt_f12_and_f13() {
        let f12 = crate::app::input::myth_key(winit::keyboard::KeyCode::F12).unwrap();
        let f13 = crate::app::input::myth_key(winit::keyboard::KeyCode::F13).unwrap();
        let shift = crate::controls::Modifiers {
            ctrl: false,
            shift: true,
            alt: false,
        };
        let plain = crate::controls::Modifiers {
            ctrl: false,
            shift: false,
            alt: false,
        };
        let alt = crate::controls::Modifiers {
            ctrl: false,
            shift: false,
            alt: true,
        };
        let ctrl_shift = crate::controls::Modifiers {
            ctrl: true,
            shift: true,
            alt: false,
        };

        assert!(is_bug_bundle_shortcut(f12, shift));
        assert!(!is_bug_bundle_shortcut(f12, plain));
        assert!(!is_bug_bundle_shortcut(f12, alt));
        assert!(!is_bug_bundle_shortcut(f12, ctrl_shift));
        assert!(!is_bug_bundle_shortcut(f13, shift));
        assert!(!is_bug_bundle_shortcut(f13, plain));
    }

    #[test]
    fn digest_archive_file_computes_name_size_and_sha256_prefix() {
        let dir = unique_temp_dir("digest");
        let file = dir.join("small install");
        std::fs::write(&file, b"abc").unwrap();

        let digest = digest_archive_file(&file).unwrap();
        assert_eq!(digest.name, "small install");
        assert_eq!(digest.size_bytes, 3);
        assert_eq!(digest.sha256_prefix, "ba7816bf8f01cfea");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tee_log_writer_feeds_redacted_ring_snapshot() {
        use std::io::Write;
        use tracing_subscriber::fmt::MakeWriter;

        let marker = format!("tee-marker-{}-203.0.113.77", std::process::id());
        {
            let mut w = TeeLogMakeWriter.make_writer();
            writeln!(w, "{marker}").unwrap();
        }
        let snap = log_tail_snapshot();
        assert!(snap.contains(&format!("tee-marker-{}-<IP>", std::process::id())));
        assert!(!snap.contains("203.0.113.77"));
    }

    #[test]
    fn enter_menu_clears_map_telemetry_fields() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("menu-clear");
        enter_map(
            "tfl",
            "solo",
            "Crow's Bridge",
            "01cb",
            Some(3),
            Some(2.0),
            true,
            &[],
        );
        set_pause_and_speed(false, Some(0.5));
        let in_map = read_session_telemetry(&flush_session_telemetry_in(&dir).unwrap()).unwrap();
        assert_eq!(in_map.game.as_deref(), Some("tfl"));
        assert_eq!(in_map.is_paused, Some(false));
        assert_eq!(in_map.game_speed, Some(0.5));

        enter_menu("tfl");
        let in_menu = read_session_telemetry(&flush_session_telemetry_in(&dir).unwrap()).unwrap();
        assert_eq!(in_menu.mode.as_deref(), Some("menu"));
        assert_eq!(in_menu.map_name, None);
        assert_eq!(in_menu.mesh_tag, None);
        assert_eq!(in_menu.tick, None);
        assert_eq!(in_menu.camera, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_log_ring_bounds_at_64k_and_redacts_pii() {
        let player_home = concat!("/", "home", "/player");
        let mut ring = WebLogRing::new(WEB_LOG_RING_BYTES);
        for i in 0..1600 {
            ring.push_line(&format!(
                "INFO tick={i:04} user={player_home}/myth2 peer=198.51.100.42 local=127.0.0.1"
            ));
        }

        let ctx = RedactionContext::default()
            .with_home_dir(player_home)
            .with_username("player");
        let snap = ring.snapshot_redacted(&ctx);
        assert!(snap.len() <= WEB_LOG_RING_BYTES);
        assert!(snap.contains("tick=1599"));
        assert!(!snap.contains("tick=0000"));
        assert!(!snap.contains("player"));
        assert!(!snap.contains("198.51.100.42"));
        assert!(snap.contains("<IP>"));
        assert!(snap.contains("127.0.0.1"));
    }

    #[test]
    fn web_report_submission_redacts_and_passes_validation() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("web-payload");
        let conf_path = dir.join("mandrake.toml");
        std::fs::write(
            &conf_path,
            "[net]\nname = \"SecretPlayer\"\nteam = \"SecretSquad\"\n\
             [net.metaserver]\nlogin = \"meta_user\"\npassword = \"cafebabe1234\"\n\
             [graphics]\nwater = \"enhanced\"\n",
        )
        .unwrap();
        {
            let mut state = live_state().lock().unwrap_or_else(|e| e.into_inner());
            state.config_file = Some(conf_path);
        }

        set_web_build_commit("abcdef123");
        set_gpu_info(
            "WebGPU Adapter",
            "BrowserWebGpu",
            "dawn",
            "",
            [1280, 720],
            2.0,
        );
        set_audio_info(Some("webaudio".to_owned()), Some(48_000));
        enter_map(
            "myth2",
            "solo",
            "Willow Creek",
            "02wi",
            Some(2),
            Some(1.0),
            false,
            &[],
        );
        update_tick_atomic(Some(4242));
        record_raw_cli_args(&[
            "--archive".to_owned(),
            "/game/tags/small install".to_owned(),
            "--net-join".to_owned(),
            "203.0.113.99:3453".to_owned(),
        ]);

        let carol_home = concat!("/", "home", "/carol");
        let sub = build_web_report_submission(
            ReportKind::Panic,
            Some(FailureInfo {
                message: Some(format!("boom from {carol_home}/data at 203.0.113.5")),
                location: Some(format!(
                    "{carol_home}/repo/crates/mandrake-sim/src/lib.rs:99:1"
                )),
                exit_code: Some(101),
                signal: None,
                backtrace: None,
            }),
            Some("INFO connected 198.51.100.7\nWARN /Users/carol/tmp".to_owned()),
        );

        assert_eq!(sub.schema_version, SCHEMA_VERSION);
        assert_eq!(sub.build.surface, ReportSurface::Web);
        assert_eq!(sub.build.commit, "abcdef123");
        assert_eq!(sub.kind, ReportKind::Panic);
        assert_eq!(sub.session.game.as_deref(), Some("myth2"));
        assert_eq!(sub.session.map_name.as_deref(), Some("Willow Creek"));
        assert_eq!(sub.session.tick, Some(4242));
        assert_eq!(sub.session.cli_args[3], "<IP>");

        let failure = sub.failure.as_ref().unwrap();
        assert!(!failure.message.as_deref().unwrap().contains("203.0.113.5"));
        assert!(!failure.message.as_deref().unwrap().contains(carol_home));
        assert!(!failure.location.as_deref().unwrap().contains(carol_home));

        let log_tail = sub.log_tail.as_deref().unwrap();
        assert!(!log_tail.contains("198.51.100.7"));
        assert!(!log_tail.contains("carol"));

        let config = sub.config_toml.as_deref().unwrap();
        assert!(config.contains("<PLAYER>"));
        assert!(config.contains("<TEAM>"));
        assert!(config.contains("<LOGIN>"));
        assert!(config.contains("<REDACTED>"));
        assert!(!config.contains("SecretPlayer"));
        assert!(!config.contains("SecretSquad"));
        assert!(!config.contains("meta_user"));
        assert!(!config.contains("cafebabe1234"));

        validate_submission(&sub).unwrap();

        let bundle = mandrake_common::report::LocalReportBundle {
            created_at: 1,
            report: sub.clone(),
        };
        let json = bundle.to_json_pretty().unwrap();
        let parsed = mandrake_common::report::LocalReportBundle::from_json_str(&json).unwrap();
        assert_eq!(parsed.report, sub);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_failure_report_does_not_deadlock_when_state_or_log_sink_is_locked() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_temp_dir("no-deadlock");
        update_tick_atomic(Some(777));

        let state_lock = live_state().lock().unwrap_or_else(|e| e.into_inner());
        let log_lock = log_sink().lock().unwrap_or_else(|e| e.into_inner());

        let path = write_failure_report_in(
            &dir,
            ReportKind::Panic,
            FailureInfo {
                message: Some("panic while holding locks 203.0.113.10".to_owned()),
                location: Some("crates/mandrake-client/src/crash_report.rs:1:1".to_owned()),
                exit_code: Some(101),
                signal: None,
                backtrace: None,
            },
            None,
            None,
        )
        .expect("write_failure_report_in must not deadlock when locks are held");
        handoff_to_launcher_or_fallback(&path, ReportKind::Panic);

        drop(log_lock);
        drop(state_lock);

        let pending = read_pending_report(&path).unwrap();
        assert_eq!(pending.kind, ReportKind::Panic);
        assert_eq!(pending.session.tick, Some(777));
        assert!(pending.log_tail.is_none());
        let msg = pending
            .failure
            .as_ref()
            .and_then(|f| f.message.as_deref())
            .unwrap();
        assert!(msg.contains("<IP>"));
        assert!(!msg.contains("203.0.113.10"));
        assert!(validate_submission(&pending.into_submission(None, None, None)).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_digest_cache_avoids_rehashing_and_invalidates_on_size_or_mtime_change() {
        use std::sync::atomic::AtomicUsize;
        use std::time::{Duration, UNIX_EPOCH};

        let dir = unique_temp_dir("digest-cache");
        let cache_path = archive_digest_cache_path(&dir);
        let tags_dir = dir.join("tags");
        std::fs::create_dir_all(&tags_dir).unwrap();
        let archive = tags_dir.join("small install");
        std::fs::write(&archive, b"original-archive-bytes").unwrap();
        let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&archive)
            .unwrap()
            .set_modified(t1)
            .unwrap();

        let hash_calls = AtomicUsize::new(0);
        let counting_hash = |p: &Path| {
            hash_calls.fetch_add(1, Ordering::SeqCst);
            hash_archive_file_prefix(p)
        };

        let mut cache = ArchiveDigestCache::load(&cache_path);
        let d1 = digest_archive_file_with_cache(&archive, &mut cache, counting_hash).unwrap();
        assert_eq!(hash_calls.load(Ordering::SeqCst), 1);
        assert!(cache.dirty);
        cache.save_if_dirty(&cache_path).unwrap();
        assert!(!cache.dirty);
        assert!(cache_path.is_file());

        let mut reloaded = ArchiveDigestCache::load(&cache_path);
        let d2 = digest_archive_file_with_cache(&archive, &mut reloaded, counting_hash).unwrap();
        assert_eq!(d2, d1);
        assert_eq!(
            hash_calls.load(Ordering::SeqCst),
            1,
            "unchanged archive must hit cache without re-hashing"
        );
        assert!(!reloaded.dirty);

        std::fs::write(&archive, b"different-content-same").unwrap();
        let t2 = UNIX_EPOCH + Duration::from_secs(1_700_000_123);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&archive)
            .unwrap()
            .set_modified(t2)
            .unwrap();
        let d3 = digest_archive_file_with_cache(&archive, &mut reloaded, counting_hash).unwrap();
        assert_eq!(
            hash_calls.load(Ordering::SeqCst),
            2,
            "mtime change must invalidate cache entry"
        );
        assert_ne!(d3.sha256_prefix, d1.sha256_prefix);
        assert_eq!(d3.size_bytes, d1.size_bytes);

        std::fs::write(&archive, b"resized-archive-bytes-123456").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&archive)
            .unwrap()
            .set_modified(t2)
            .unwrap();
        let d4 = digest_archive_file_with_cache(&archive, &mut reloaded, counting_hash).unwrap();
        assert_eq!(
            hash_calls.load(Ordering::SeqCst),
            3,
            "size change must invalidate cache entry"
        );
        assert_ne!(d4.sha256_prefix, d3.sha256_prefix);
        assert_ne!(d4.size_bytes, d3.size_bytes);
        reloaded.entries.insert(
            ("small \"install\" \\path".to_owned(), 42, 123),
            "deadbeef".to_owned(),
        );
        reloaded.dirty = true;
        reloaded.save_if_dirty(&cache_path).unwrap();
        let escaped = ArchiveDigestCache::load(&cache_path);
        assert_eq!(
            escaped
                .entries
                .get(&("small \"install\" \\path".to_owned(), 42, 123))
                .map(String::as_str),
            Some("deadbeef")
        );

        std::fs::write(&cache_path, "{corrupt json").unwrap();
        let corrupt = ArchiveDigestCache::load(&cache_path);
        assert!(corrupt.entries.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_time_tracker_percentiles_wraparound_spikes_and_pauses() {
        let mut tracker = FrameTimeTracker::new();
        assert!(tracker.format_summary().is_none());

        let t0 = crate::clock::Instant::now();
        tracker.record_present(t0);
        assert!(tracker.format_summary().is_none());
        tracker.record_present(t0 + std::time::Duration::from_millis(20));
        assert!(tracker.format_summary().is_some());

        tracker.reset();
        assert!(tracker.format_summary().is_none());

        for i in 1..=100 {
            tracker.record_interval_ms(i as f32);
        }
        tracker.record_interval_ms(f32::NAN);
        tracker.record_interval_ms(-5.0);
        tracker.record_interval_ms(2500.0);

        let line = tracker.format_summary().unwrap();
        assert!(line.contains("frames=100 "), "{line}");
        assert!(line.contains("recent(n=100): "), "{line}");
        assert!(
            line.contains("p50=50.0ms p95=95.0ms p99=99.0ms max=100.0ms session_max=100.0ms"),
            "{line}"
        );
        assert!(
            line.contains(">33ms=67/67 >50ms=50/50 >100ms=0/0 >250ms=0/0 pauses(>2s)=1"),
            "{line}"
        );

        for _ in 0..FRAME_TIME_RING_CAP {
            tracker.record_interval_ms(16.0);
        }
        let wrapped = tracker.format_summary().unwrap();
        assert!(wrapped.contains("frames=700 "), "{wrapped}");
        assert!(wrapped.contains("recent(n=600): "), "{wrapped}");
        assert!(
            wrapped.contains("p50=16.0ms p95=16.0ms p99=16.0ms max=16.0ms session_max=100.0ms"),
            "{wrapped}"
        );
        assert!(
            wrapped.contains(">33ms=0/67 >50ms=0/50 >100ms=0/0 >250ms=0/0 pauses(>2s)=1"),
            "{wrapped}"
        );

        tracker.record_interval_ms(300.0);
        let spiked = tracker.format_summary().unwrap();
        assert!(spiked.contains("frames=701 "), "{spiked}");
        assert!(
            spiked.contains("max=300.0ms session_max=300.0ms"),
            "{spiked}"
        );
        assert!(
            spiked.contains(">33ms=1/68 >50ms=1/51 >100ms=1/1 >250ms=1/1 pauses(>2s)=1"),
            "{spiked}"
        );

        tracker.reset();
        assert!(tracker.format_summary().is_none());
    }

    #[test]
    fn web_report_submission_preserves_perf_line_at_tail() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        enter_map(
            "myth2",
            "solo",
            "Willow Creek",
            "02wi",
            Some(2),
            Some(1.0),
            false,
            &[],
        );
        for _ in 0..20 {
            record_frame_interval_ms(16.5);
        }
        record_frame_interval_ms(60.0);

        let huge_log = "x".repeat(WEB_LOG_RING_BYTES + 4096);
        let sub = build_web_report_submission(ReportKind::Manual, None, Some(huge_log));
        let log_tail = sub.log_tail.as_deref().unwrap();
        assert!(log_tail.len() <= MAX_LOG_TAIL_BYTES);
        let last_line = log_tail.lines().last().unwrap();
        assert!(last_line.starts_with("[perf] frames=21 "), "{last_line}");
        assert!(last_line.contains(">50ms=1/1"), "{last_line}");
        validate_submission(&sub).unwrap();

        enter_menu("myth2");
        assert!(frame_time_summary().is_none());
    }

    #[test]
    fn web_live_recording_syncs_incrementally_and_snapshots_valid_myth2_film() {
        use mandrake_common::FourCC;
        use mandrake_common::report::validate_film_bytes;
        use mandrake_rec::command::{CommandPacket, CommandPayload, CommandType, GeneralCommand};
        use mandrake_rec::writer::{NewGameData, Recorder, SoloNewGame};

        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_web_live_recording();
        assert!(snapshot_web_live_recording_bytes().is_none());

        let game = NewGameData::solo(&SoloNewGame {
            mesh: FourCC(*b"02wi"),
            difficulty: 2,
            seed: 0x1234_5678,
            options: 0,
            plugins: Vec::new(),
        });
        init_web_live_recording(Recorder::new(game, &[]), 0);

        let commands = vec![
            CommandPacket {
                tick: 10,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: 1,
                    unit_ids: vec![1, 2],
                }),
                raw_payload: Vec::new(),
            },
            CommandPacket {
                tick: 30,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: 2,
                    unit_ids: vec![3],
                }),
                raw_payload: Vec::new(),
            },
        ];

        sync_web_live_recording(&commands[..1], 15);
        sync_web_live_recording(&commands, 40);
        sync_web_live_recording(&commands, 40);
        finish_web_live_recording(&commands, 60);

        let bytes = snapshot_web_live_recording_bytes().expect("live recording bytes");
        validate_film_bytes("myth2", &bytes).unwrap();
        let parsed = mandrake_rec::Recording::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.iter_commands().count(), 2);

        enter_menu("myth2");
        assert!(
            snapshot_web_live_recording_bytes().is_some(),
            "finished recording must remain available from postgame/menu"
        );

        enter_map(
            "tfl",
            "solo",
            "Crow's Bridge",
            "01cb",
            Some(2),
            Some(1.0),
            false,
            &[],
        );
        assert!(snapshot_web_live_recording_bytes().is_none());
    }

    #[test]
    fn incomplete_game_data_error_formats_cleanly_and_suppresses_crash_report() {
        let files = mandrake_tag::EngineTagFiles {
            paths: vec![PathBuf::from("/game/tags/small install")],
            missing_patches: vec![
                "Patch 1.4".to_owned(),
                "Patch 1.5".to_owned(),
                "Patch 1.8 Interface".to_owned(),
            ],
            missing_plugins: Vec::new(),
        };
        let err =
            crate::IncompleteGameDataError::from_tag_files(Path::new("/game/Myth II"), &files);
        let msg = err.to_string();
        assert!(msg.contains("Myth II 1.8.5"), "{msg}");
        assert!(msg.contains("Project Magma"), "{msg}");
        assert!(
            msg.contains("Patch 1.4, Patch 1.5, Patch 1.8 Interface"),
            "{msg}"
        );
        assert!(!msg.contains("EngineTagFiles"), "{msg}");
        assert!(!msg.contains("missing_patches"), "{msg}");

        let direct: anyhow::Error = err.clone().into();
        assert!(is_user_setup_error(&direct));
        assert!(!should_record_fatal_error(&direct));

        let wrapped = anyhow::Error::from(err).context("failed to open menu");
        assert!(is_user_setup_error(&wrapped));
        assert!(!should_record_fatal_error(&wrapped));

        let normal = anyhow::anyhow!("unexpected GPU device loss");
        assert!(!is_user_setup_error(&normal));
        assert!(should_record_fatal_error(&normal));
    }
}
