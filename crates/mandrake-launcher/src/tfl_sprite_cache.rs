use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use mandrake_common::desktop::{
    ENV_LAUNCHED_BY_LAUNCHER, LaunchCommand, STDERR_RING_CAPACITY, read_bounded_tail,
    truncate_stderr_tail,
};
use serde_json::Value;

pub use crate::format_bytes;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TflCacheStatus {
    pub total: usize,
    pub cached: usize,
    pub missing: usize,
    pub bytes: u64,
    pub cache_dir: PathBuf,
    pub weights_present: bool,
}

impl TflCacheStatus {
    pub fn is_complete(&self) -> bool {
        self.total > 0 && self.missing == 0
    }

    pub fn is_partial(&self) -> bool {
        self.cached > 0 && self.missing > 0
    }

    pub fn is_empty(&self) -> bool {
        self.total > 0 && self.cached == 0
    }

    pub fn has_cached_files(&self) -> bool {
        self.cached > 0 || self.bytes > 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TflCacheProgress {
    pub phase: String,
    pub fraction: f32,
    pub done: usize,
    pub total: usize,
    pub adapter: Option<String>,
    pub integrated_or_cpu: bool,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TflCacheDone {
    pub generated: usize,
    pub total: usize,
    pub cached: usize,
    pub bytes: u64,
    pub cache_dir: PathBuf,
    pub elapsed_secs: f64,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TflCacheCliEvent {
    Status(TflCacheStatus),
    Progress(TflCacheProgress),
    Done(TflCacheDone),
    Error { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TflCacheJobKind {
    Build,
    Rebuild,
    Clear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TflCacheState {
    Unconfigured,
    Checking,
    Ready(TflCacheStatus),
    Error(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TflCacheNotice {
    pub status: Option<String>,
    pub error: Option<String>,
}

pub fn parse_cache_event_line(line: &str) -> Option<TflCacheCliEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let kind = val.get("kind")?.as_str()?;
    match kind {
        "status" => {
            let total = val.get("total")?.as_u64()? as usize;
            let cached = val.get("cached")?.as_u64()? as usize;
            let missing = val.get("missing")?.as_u64()? as usize;
            let bytes = val.get("bytes")?.as_u64()?;
            let cache_dir = PathBuf::from(val.get("cache_dir")?.as_str()?);
            let weights_present = val
                .get("weights_present")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(TflCacheCliEvent::Status(TflCacheStatus {
                total,
                cached,
                missing,
                bytes,
                cache_dir,
                weights_present,
            }))
        }
        "progress" => {
            let phase = val.get("phase")?.as_str()?.to_owned();
            let raw_fraction = val.get("fraction")?.as_f64()? as f32;
            let fraction = if raw_fraction.is_finite() {
                raw_fraction.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let done = val.get("done").and_then(Value::as_u64).unwrap_or(0) as usize;
            let total = val.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            let adapter = val
                .get("adapter")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let integrated_or_cpu = val
                .get("integrated_or_cpu")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some(TflCacheCliEvent::Progress(TflCacheProgress {
                phase,
                fraction,
                done,
                total,
                adapter,
                integrated_or_cpu,
                message,
            }))
        }
        "done" => {
            let generated = val.get("generated").and_then(Value::as_u64).unwrap_or(0) as usize;
            let total = val.get("total")?.as_u64()? as usize;
            let cached = val.get("cached")?.as_u64()? as usize;
            let bytes = val.get("bytes").and_then(Value::as_u64).unwrap_or(0);
            let cache_dir =
                PathBuf::from(val.get("cache_dir").and_then(Value::as_str).unwrap_or(""));
            let elapsed_secs = val
                .get("elapsed_secs")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some(TflCacheCliEvent::Done(TflCacheDone {
                generated,
                total,
                cached,
                bytes,
                cache_dir,
                elapsed_secs,
                message,
            }))
        }
        "error" => {
            let message = val.get("message")?.as_str()?.to_owned();
            Some(TflCacheCliEvent::Error { message })
        }
        _ => None,
    }
}

pub fn format_status_summary(status: &TflCacheStatus) -> String {
    if status.total == 0 {
        "No TFL sprite collections found".to_owned()
    } else if status.is_complete() {
        format!(
            "Ready — {}/{} cached ({})",
            status.cached,
            status.total,
            format_bytes(status.bytes)
        )
    } else if status.is_partial() {
        format!(
            "Partial — {}/{} cached ({} remaining, {})",
            status.cached,
            status.total,
            status.missing,
            format_bytes(status.bytes)
        )
    } else {
        format!("Not built — 0/{} cached", status.total)
    }
}

fn build_cache_command(mandrake_bin: &Path, tfl_dir: &Path, action_flag: &str) -> LaunchCommand {
    LaunchCommand {
        program: mandrake_bin.to_path_buf(),
        args: vec![
            OsString::from("--tfl-data"),
            tfl_dir.as_os_str().to_owned(),
            OsString::from(action_flag),
        ],
    }
}

pub fn build_status_command(mandrake_bin: &Path, tfl_dir: &Path) -> LaunchCommand {
    build_cache_command(mandrake_bin, tfl_dir, "--tfl-sprite-cache-status")
}

pub fn build_generate_command(mandrake_bin: &Path, tfl_dir: &Path) -> LaunchCommand {
    build_cache_command(mandrake_bin, tfl_dir, "--build-tfl-sprite-cache")
}

pub fn build_rebuild_command(mandrake_bin: &Path, tfl_dir: &Path) -> LaunchCommand {
    build_cache_command(mandrake_bin, tfl_dir, "--rebuild-tfl-sprite-cache")
}

pub fn build_clear_command(mandrake_bin: &Path, tfl_dir: &Path) -> LaunchCommand {
    build_cache_command(mandrake_bin, tfl_dir, "--clear-tfl-sprite-cache")
}

fn build_process_command(cmd: &LaunchCommand) -> Command {
    let mut command = Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .env(ENV_LAUNCHED_BY_LAUNCHER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

enum WorkerWake {
    StdoutClosed,
    Cancelled,
}

struct ChildSlotInner {
    child: Option<Child>,
    cancelled: bool,
    cancel_wake: Option<mpsc::Sender<WorkerWake>>,
}

type ChildSlot = Arc<Mutex<ChildSlotInner>>;

fn new_child_slot() -> ChildSlot {
    Arc::new(Mutex::new(ChildSlotInner {
        child: None,
        cancelled: false,
        cancel_wake: None,
    }))
}

fn cancel_child_nonblocking(slot: &ChildSlot) {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    guard.cancelled = true;
    if let Some(child) = guard.child.as_mut() {
        let _ = child.kill();
    }
    if let Some(wake) = guard.cancel_wake.take() {
        let _ = wake.send(WorkerWake::Cancelled);
    }
}

fn cancel_and_wait_child(slot: &ChildSlot) {
    let child = {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        guard.cancelled = true;
        if let Some(wake) = guard.cancel_wake.take() {
            let _ = wake.send(WorkerWake::Cancelled);
        }
        guard.child.take()
    };
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn is_slot_cancelled(slot: &ChildSlot) -> bool {
    slot.lock().unwrap_or_else(|e| e.into_inner()).cancelled
}

struct ChildPipes {
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

fn spawn_tracked_child(
    cmd: &LaunchCommand,
    slot: &ChildSlot,
    cancel_wake: Option<mpsc::Sender<WorkerWake>>,
) -> Result<Option<ChildPipes>, String> {
    if is_slot_cancelled(slot) {
        return Ok(None);
    }

    let mut child = build_process_command(cmd)
        .spawn()
        .map_err(|e| format!("Failed to run {}: {e}", cmd.program.display()))?;

    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if guard.cancelled {
        drop(guard);
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    guard.child = Some(child);
    guard.cancel_wake = cancel_wake;
    Ok(Some(ChildPipes { stdout, stderr }))
}

fn wait_tracked_child(slot: &ChildSlot) -> Option<ExitStatus> {
    let child = slot.lock().unwrap_or_else(|e| e.into_inner()).child.take();
    child.and_then(|mut c| c.wait().ok())
}

fn format_command_failure(exit_code: Option<i32>, stderr_tail: &str) -> String {
    let trimmed = stderr_tail.trim();
    if trimmed.contains("unexpected argument") && trimmed.contains("tfl-sprite-cache") {
        return "The installed mandrake binary does not support TFL sprite cache commands."
            .to_owned();
    }
    if let Some(first_line) = trimmed.lines().map(str::trim).find(|line| !line.is_empty()) {
        return first_line.to_owned();
    }
    match exit_code {
        Some(code) => format!("TFL sprite cache command failed (exit code {code})."),
        None => "TFL sprite cache command terminated unexpectedly.".to_owned(),
    }
}

enum JobEvent {
    Cli(TflCacheCliEvent),
    SpawnError(String),
    Exited {
        success: bool,
        exit_code: Option<i32>,
        stderr_tail: String,
    },
}

struct ActiveStatusCheck {
    child: ChildSlot,
    rx: Receiver<Result<TflCacheStatus, String>>,
}

struct ActiveCacheJob {
    kind: TflCacheJobKind,
    progress: Option<TflCacheProgress>,
    child: ChildSlot,
    rx: Receiver<JobEvent>,
    saw_status: Option<TflCacheStatus>,
    saw_done: Option<TflCacheDone>,
    saw_error: Option<String>,
}

struct CancellingJob {
    child: ChildSlot,
    rx: Receiver<JobEvent>,
    refresh_after_exit: bool,
}

pub struct TflSpriteCacheManager {
    last_checked_dir: Option<PathBuf>,
    status: TflCacheState,
    status_check: Option<ActiveStatusCheck>,
    active_job: Option<ActiveCacheJob>,
    cancelling_job: Option<CancellingJob>,
    pending_cancel_notice: bool,
}

impl Default for TflSpriteCacheManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TflSpriteCacheManager {
    pub fn new() -> Self {
        Self {
            last_checked_dir: None,
            status: TflCacheState::Unconfigured,
            status_check: None,
            active_job: None,
            cancelling_job: None,
            pending_cancel_notice: false,
        }
    }

    pub fn state(&self) -> &TflCacheState {
        &self.status
    }

    pub fn status(&self) -> Option<&TflCacheStatus> {
        match &self.status {
            TflCacheState::Ready(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.active_job.is_some()
    }

    pub fn is_building(&self) -> bool {
        self.active_job.as_ref().is_some_and(|job| {
            matches!(job.kind, TflCacheJobKind::Build | TflCacheJobKind::Rebuild)
        })
    }

    pub fn is_checking(&self) -> bool {
        self.status_check.is_some() || self.cancelling_job.is_some()
    }

    pub fn active_job_kind(&self) -> Option<TflCacheJobKind> {
        self.active_job.as_ref().map(|job| job.kind)
    }

    pub fn active_progress(&self) -> Option<&TflCacheProgress> {
        self.active_job
            .as_ref()
            .and_then(|job| job.progress.as_ref())
    }

    pub fn invalidate(&mut self) {
        self.last_checked_dir = None;
    }

    pub fn ensure_status_checked(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) {
        let Some(dir) = tfl_dir else {
            self.last_checked_dir = None;
            if let Some(check) = self.status_check.take() {
                cancel_child_nonblocking(&check.child);
            }
            if let Some(cancelling) = self.cancelling_job.as_mut() {
                cancelling.refresh_after_exit = false;
            }
            if self.active_job.is_none() {
                self.status = TflCacheState::Unconfigured;
            }
            return;
        };
        if self.active_job.is_some() || self.cancelling_job.is_some() {
            return;
        }
        if self.last_checked_dir.as_deref() != Some(dir)
            || matches!(self.status, TflCacheState::Unconfigured)
        {
            self.refresh_status_internal(mandrake_bin, Some(dir), ctx, false);
        }
    }

    pub fn refresh_status(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) {
        self.refresh_status_internal(mandrake_bin, tfl_dir, ctx, false);
    }

    pub fn refresh_status_quiet(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) {
        self.refresh_status_internal(mandrake_bin, tfl_dir, ctx, true);
    }

    fn refresh_status_internal(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
        quiet: bool,
    ) {
        if self.active_job.is_some() || self.cancelling_job.is_some() {
            return;
        }
        if let Some(prev) = self.status_check.take() {
            cancel_child_nonblocking(&prev.child);
        }
        let Some(dir) = tfl_dir else {
            self.last_checked_dir = None;
            self.status = TflCacheState::Unconfigured;
            return;
        };

        self.last_checked_dir = Some(dir.to_path_buf());
        if !quiet || !matches!(self.status, TflCacheState::Ready(_)) {
            self.status = TflCacheState::Checking;
        }

        let cmd = build_status_command(mandrake_bin, dir);
        let child_slot = new_child_slot();
        let worker_slot = Arc::clone(&child_slot);
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.cloned();

        std::thread::spawn(move || {
            let result = run_status_check(&cmd, &worker_slot);
            let _ = tx.send(result);
            if let Some(c) = repaint_ctx {
                c.request_repaint();
            }
        });

        self.status_check = Some(ActiveStatusCheck {
            child: child_slot,
            rx,
        });
    }

    pub fn start_build(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: &Path,
        ctx: Option<&egui::Context>,
    ) {
        let cmd = build_generate_command(mandrake_bin, tfl_dir);
        self.start_job(TflCacheJobKind::Build, cmd, tfl_dir, ctx);
    }

    pub fn start_rebuild(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: &Path,
        ctx: Option<&egui::Context>,
    ) {
        let cmd = build_rebuild_command(mandrake_bin, tfl_dir);
        self.start_job(TflCacheJobKind::Rebuild, cmd, tfl_dir, ctx);
    }

    pub fn start_clear(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: &Path,
        ctx: Option<&egui::Context>,
    ) {
        let cmd = build_clear_command(mandrake_bin, tfl_dir);
        self.start_job(TflCacheJobKind::Clear, cmd, tfl_dir, ctx);
    }

    fn start_job(
        &mut self,
        kind: TflCacheJobKind,
        cmd: LaunchCommand,
        tfl_dir: &Path,
        ctx: Option<&egui::Context>,
    ) {
        if self.active_job.is_some() || self.cancelling_job.is_some() {
            return;
        }
        if let Some(prev_check) = self.status_check.take() {
            cancel_child_nonblocking(&prev_check.child);
        }
        self.pending_cancel_notice = false;
        self.last_checked_dir = Some(tfl_dir.to_path_buf());

        let child_slot = new_child_slot();
        let worker_slot = Arc::clone(&child_slot);
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.cloned();

        std::thread::spawn(move || {
            run_streaming_job(&cmd, &worker_slot, &tx, repaint_ctx.as_ref());
        });

        self.active_job = Some(ActiveCacheJob {
            kind,
            progress: None,
            child: child_slot,
            rx,
            saw_status: None,
            saw_done: None,
            saw_error: None,
        });
    }

    pub fn cancel(
        &mut self,
        _mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        _ctx: Option<&egui::Context>,
    ) -> Option<TflCacheNotice> {
        let job = self.active_job.take()?;
        cancel_child_nonblocking(&job.child);
        if let Some(prev_check) = self.status_check.take() {
            cancel_child_nonblocking(&prev_check.child);
        }

        let was_build = matches!(job.kind, TflCacheJobKind::Build | TflCacheJobKind::Rebuild);
        self.pending_cancel_notice = was_build && tfl_dir.is_some();
        let refresh_after_exit = tfl_dir.is_some();
        if refresh_after_exit {
            self.status = TflCacheState::Checking;
        } else {
            self.last_checked_dir = None;
            self.status = TflCacheState::Unconfigured;
        }
        self.cancelling_job = Some(CancellingJob {
            child: job.child,
            rx: job.rx,
            refresh_after_exit,
        });

        Some(TflCacheNotice {
            status: Some(if was_build {
                "TFL sprite cache build cancelled.".to_owned()
            } else {
                "TFL sprite cache operation cancelled.".to_owned()
            }),
            error: None,
        })
    }

    pub fn poll(
        &mut self,
        mandrake_bin: &Path,
        tfl_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) -> Option<TflCacheNotice> {
        let mut notice = TflCacheNotice::default();
        let mut has_notice = false;

        let mut cancelling_finished = None;
        if let Some(cancelling) = self.cancelling_job.as_ref() {
            loop {
                match cancelling.rx.try_recv() {
                    Ok(JobEvent::Cli(_)) => {}
                    Ok(JobEvent::Exited { .. } | JobEvent::SpawnError(_))
                    | Err(TryRecvError::Disconnected) => {
                        cancelling_finished = Some(cancelling.refresh_after_exit);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if let Some(refresh_after_exit) = cancelling_finished {
            self.cancelling_job = None;
            if refresh_after_exit && tfl_dir.is_some() {
                self.refresh_status_internal(mandrake_bin, tfl_dir, ctx, false);
            } else {
                self.pending_cancel_notice = false;
            }
        }

        let mut finish_job = false;
        let mut trigger_quiet_refresh = false;

        if let Some(job) = self.active_job.as_mut() {
            loop {
                match job.rx.try_recv() {
                    Ok(JobEvent::Cli(event)) => match event {
                        TflCacheCliEvent::Status(status) => {
                            job.saw_status = Some(status.clone());
                            self.status = TflCacheState::Ready(status);
                        }
                        TflCacheCliEvent::Progress(progress) => {
                            job.progress = Some(progress);
                        }
                        TflCacheCliEvent::Done(done) => {
                            let cache_dir = if done.cache_dir.as_os_str().is_empty() {
                                match &self.status {
                                    TflCacheState::Ready(prev) => prev.cache_dir.clone(),
                                    _ => PathBuf::new(),
                                }
                            } else {
                                done.cache_dir.clone()
                            };
                            let missing = done.total.saturating_sub(done.cached);
                            self.status = TflCacheState::Ready(TflCacheStatus {
                                total: done.total,
                                cached: done.cached,
                                missing,
                                bytes: done.bytes,
                                cache_dir,
                                weights_present: true,
                            });
                            job.saw_done = Some(done);
                        }
                        TflCacheCliEvent::Error { message } => {
                            job.saw_error = Some(message);
                        }
                    },
                    Ok(JobEvent::SpawnError(err)) => {
                        self.status = TflCacheState::Error(err.clone());
                        notice.error = Some(err);
                        has_notice = true;
                        finish_job = true;
                        break;
                    }
                    Ok(JobEvent::Exited {
                        success,
                        exit_code,
                        stderr_tail,
                    }) => {
                        if is_slot_cancelled(&job.child) {
                            finish_job = true;
                            break;
                        }
                        if let Some(err_msg) = job.saw_error.take() {
                            self.status = TflCacheState::Error(err_msg.clone());
                            notice.error = Some(err_msg);
                            has_notice = true;
                        } else if success {
                            match job.kind {
                                TflCacheJobKind::Clear => {
                                    notice.status = Some("Cleared TFL sprite cache.".to_owned());
                                    has_notice = true;
                                    if job.saw_status.is_none() {
                                        trigger_quiet_refresh = true;
                                    }
                                }
                                TflCacheJobKind::Build | TflCacheJobKind::Rebuild => {
                                    let msg = match &job.saw_done {
                                        Some(done) if !done.message.is_empty() => {
                                            done.message.clone()
                                        }
                                        Some(done) => format!(
                                            "TFL sprite cache ready ({}/{}).",
                                            done.cached, done.total
                                        ),
                                        None => "TFL sprite cache updated.".to_owned(),
                                    };
                                    notice.status = Some(msg);
                                    has_notice = true;
                                    trigger_quiet_refresh = true;
                                }
                            }
                        } else {
                            let err_msg = format_command_failure(exit_code, &stderr_tail);
                            self.status = TflCacheState::Error(err_msg.clone());
                            notice.error = Some(err_msg);
                            has_notice = true;
                        }
                        finish_job = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finish_job = true;
                        break;
                    }
                }
            }
        }

        if finish_job {
            self.active_job = None;
            if trigger_quiet_refresh && tfl_dir.is_some() {
                self.refresh_status_internal(mandrake_bin, tfl_dir, ctx, true);
            }
        }

        if let Some(check) = &self.status_check {
            match check.rx.try_recv() {
                Ok(result) => {
                    self.status_check = None;
                    match result {
                        Ok(status) => {
                            if self.pending_cancel_notice {
                                self.pending_cancel_notice = false;
                                notice.status = Some(format!(
                                    "TFL sprite cache build cancelled ({}/{} cached).",
                                    status.cached, status.total
                                ));
                                has_notice = true;
                            }
                            self.status = TflCacheState::Ready(status);
                        }
                        Err(err) => {
                            self.pending_cancel_notice = false;
                            self.status = TflCacheState::Error(err);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.status_check = None;
                    self.pending_cancel_notice = false;
                }
            }
        }

        has_notice.then_some(notice)
    }

    #[cfg(test)]
    pub fn set_busy_for_test(&mut self, kind: TflCacheJobKind) {
        let (_tx, rx) = mpsc::channel();
        self.active_job = Some(ActiveCacheJob {
            kind,
            progress: None,
            child: new_child_slot(),
            rx,
            saw_status: None,
            saw_done: None,
            saw_error: None,
        });
    }
}

impl Drop for TflSpriteCacheManager {
    fn drop(&mut self) {
        if let Some(job) = self.active_job.take() {
            cancel_and_wait_child(&job.child);
        }
        if let Some(cancelling) = self.cancelling_job.take() {
            cancel_and_wait_child(&cancelling.child);
        }
        if let Some(check) = self.status_check.take() {
            cancel_and_wait_child(&check.child);
        }
    }
}

fn run_status_check(cmd: &LaunchCommand, child_slot: &ChildSlot) -> Result<TflCacheStatus, String> {
    let Some(ChildPipes { stdout, stderr }) = spawn_tracked_child(cmd, child_slot, None)? else {
        return Err("TFL sprite cache status check cancelled.".to_owned());
    };

    let stderr_handle = std::thread::spawn(move || {
        stderr
            .and_then(|s| read_bounded_tail(s, STDERR_RING_CAPACITY).ok())
            .unwrap_or_default()
    });

    let mut parsed_status: Option<TflCacheStatus> = None;
    let mut parsed_error: Option<String> = None;
    if let Some(out) = stdout {
        let reader = BufReader::new(out);
        for line in reader.lines().map_while(Result::ok) {
            match parse_cache_event_line(&line) {
                Some(TflCacheCliEvent::Status(s)) => parsed_status = Some(s),
                Some(TflCacheCliEvent::Error { message }) => parsed_error = Some(message),
                _ => {}
            }
        }
    }

    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    let stderr_tail = truncate_stderr_tail(stderr_text.trim());

    let wait_status = wait_tracked_child(child_slot);

    if let Some(err) = parsed_error {
        return Err(err);
    }
    if let Some(status) = parsed_status {
        return Ok(status);
    }
    let exit_code = wait_status.and_then(|s| s.code());
    Err(format_command_failure(exit_code, &stderr_tail))
}

fn run_streaming_job(
    cmd: &LaunchCommand,
    child_slot: &ChildSlot,
    tx: &mpsc::Sender<JobEvent>,
    repaint_ctx: Option<&egui::Context>,
) {
    let (wake_tx, wake_rx) = mpsc::channel();
    let ChildPipes { stdout, stderr } =
        match spawn_tracked_child(cmd, child_slot, Some(wake_tx.clone())) {
            Ok(Some(pipes)) => pipes,
            Ok(None) => {
                let _ = tx.send(JobEvent::Exited {
                    success: false,
                    exit_code: None,
                    stderr_tail: String::new(),
                });
                if let Some(c) = repaint_ctx {
                    c.request_repaint();
                }
                return;
            }
            Err(err) => {
                let _ = tx.send(JobEvent::SpawnError(err));
                if let Some(c) = repaint_ctx {
                    c.request_repaint();
                }
                return;
            }
        };

    let stderr_handle = std::thread::spawn(move || {
        stderr
            .and_then(|s| read_bounded_tail(s, STDERR_RING_CAPACITY).ok())
            .unwrap_or_default()
    });

    let stdout_tx = tx.clone();
    let stdout_repaint = repaint_ctx.cloned();
    let stdout_handle = std::thread::spawn(move || {
        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(event) = parse_cache_event_line(&line) {
                    if stdout_tx.send(JobEvent::Cli(event)).is_err() {
                        break;
                    }
                    if let Some(c) = stdout_repaint.as_ref() {
                        c.request_repaint();
                    }
                }
            }
        }
        let _ = wake_tx.send(WorkerWake::StdoutClosed);
    });

    match wake_rx.recv() {
        Ok(WorkerWake::Cancelled) => {
            let _ = wait_tracked_child(child_slot);
            let _ = tx.send(JobEvent::Exited {
                success: false,
                exit_code: None,
                stderr_tail: String::new(),
            });
        }
        Ok(WorkerWake::StdoutClosed) | Err(_) => {
            let _ = stdout_handle.join();
            let stderr_bytes = stderr_handle.join().unwrap_or_default();
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            let stderr_tail = truncate_stderr_tail(stderr_text.trim());

            let wait_status = wait_tracked_child(child_slot);
            let (success, exit_code) = match wait_status {
                Some(status) => (status.success(), status.code()),
                None => (false, None),
            };
            let _ = tx.send(JobEvent::Exited {
                success,
                exit_code,
                stderr_tail,
            });
        }
    }

    if let Some(c) = repaint_ctx {
        c.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_json_event_kinds_and_ignores_noise() {
        let status_line = r#"{"kind":"status","total":19,"cached":12,"missing":7,"bytes":48123456,"cache_dir":"/path/to/cache/tfl","weights_present":true}"#;
        assert_eq!(
            parse_cache_event_line(status_line),
            Some(TflCacheCliEvent::Status(TflCacheStatus {
                total: 19,
                cached: 12,
                missing: 7,
                bytes: 48_123_456,
                cache_dir: PathBuf::from("/path/to/cache/tfl"),
                weights_present: true,
            }))
        );

        let progress_line = r#"{"kind":"progress","phase":"downloading","fraction":0.42,"done":0,"total":19,"adapter":"Intel(R) UHD Graphics 630","integrated_or_cpu":true,"message":"Downloading RIFE v4.6 weights (9.1 / 21.6 MB)..."}"#;
        assert_eq!(
            parse_cache_event_line(progress_line),
            Some(TflCacheCliEvent::Progress(TflCacheProgress {
                phase: "downloading".to_owned(),
                fraction: 0.42,
                done: 0,
                total: 19,
                adapter: Some("Intel(R) UHD Graphics 630".to_owned()),
                integrated_or_cpu: true,
                message: "Downloading RIFE v4.6 weights (9.1 / 21.6 MB)...".to_owned(),
            }))
        );

        let done_line = r#"{"kind":"done","generated":19,"total":19,"cached":19,"bytes":92451200,"cache_dir":"/path/to/cache/tfl","elapsed_secs":14.2,"message":"TFL sprite cache ready (19/19)."}"#;
        assert_eq!(
            parse_cache_event_line(done_line),
            Some(TflCacheCliEvent::Done(TflCacheDone {
                generated: 19,
                total: 19,
                cached: 19,
                bytes: 92_451_200,
                cache_dir: PathBuf::from("/path/to/cache/tfl"),
                elapsed_secs: 14.2,
                message: "TFL sprite cache ready (19/19).".to_owned(),
            }))
        );

        let err_line = r#"{"kind":"error","message":"No compatible GPU adapter found."}"#;
        assert_eq!(
            parse_cache_event_line(err_line),
            Some(TflCacheCliEvent::Error {
                message: "No compatible GPU adapter found.".to_owned(),
            })
        );

        assert_eq!(parse_cache_event_line(""), None);
        assert_eq!(parse_cache_event_line("wgpu info: using Vulkan"), None);
        assert_eq!(parse_cache_event_line("{not valid json"), None);
        assert_eq!(parse_cache_event_line(r#"{"kind":"unknown"}"#), None);
    }

    #[test]
    fn command_builders_emit_exact_cli_flags() {
        let bin = Path::new("/opt/mandrake/mandrake");
        let tfl = Path::new("/games/Myth TFL");

        let status = build_status_command(bin, tfl);
        assert_eq!(status.program, bin);
        assert_eq!(
            status.args,
            vec![
                OsString::from("--tfl-data"),
                OsString::from("/games/Myth TFL"),
                OsString::from("--tfl-sprite-cache-status"),
            ]
        );

        let generate = build_generate_command(bin, tfl);
        assert_eq!(
            generate.args,
            vec![
                OsString::from("--tfl-data"),
                OsString::from("/games/Myth TFL"),
                OsString::from("--build-tfl-sprite-cache"),
            ]
        );

        let rebuild = build_rebuild_command(bin, tfl);
        assert_eq!(
            rebuild.args,
            vec![
                OsString::from("--tfl-data"),
                OsString::from("/games/Myth TFL"),
                OsString::from("--rebuild-tfl-sprite-cache"),
            ]
        );

        let clear = build_clear_command(bin, tfl);
        assert_eq!(
            clear.args,
            vec![
                OsString::from("--tfl-data"),
                OsString::from("/games/Myth TFL"),
                OsString::from("--clear-tfl-sprite-cache"),
            ]
        );
    }

    #[test]
    fn formats_byte_sizes_and_status_summaries() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(48 * 1024 * 1024), "48.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");

        let ready = TflCacheStatus {
            total: 19,
            cached: 19,
            missing: 0,
            bytes: 94_371_840,
            cache_dir: PathBuf::from("/cache/tfl"),
            weights_present: true,
        };
        assert_eq!(
            format_status_summary(&ready),
            "Ready — 19/19 cached (90.0 MB)"
        );

        let partial = TflCacheStatus {
            total: 19,
            cached: 6,
            missing: 13,
            bytes: 31_457_280,
            cache_dir: PathBuf::from("/cache/tfl"),
            weights_present: true,
        };
        assert_eq!(
            format_status_summary(&partial),
            "Partial — 6/19 cached (13 remaining, 30.0 MB)"
        );

        let empty = TflCacheStatus {
            total: 19,
            cached: 0,
            missing: 19,
            bytes: 0,
            cache_dir: PathBuf::from("/cache/tfl"),
            weights_present: false,
        };
        assert_eq!(format_status_summary(&empty), "Not built — 0/19 cached");
    }

    #[test]
    fn unknown_flag_stderr_maps_to_clean_message() {
        let clap_err =
            "error: unexpected argument '--tfl-sprite-cache-status' found\n\nUsage: mandrake";
        assert_eq!(
            format_command_failure(Some(2), clap_err),
            "The installed mandrake binary does not support TFL sprite cache commands."
        );
    }

    #[cfg(unix)]
    #[test]
    fn manager_streams_status_build_and_cancel_against_fake_binary() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "mandrake-tfl-cache-mgr-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fake_bin = dir.join("fake-mandrake.sh");
        let script = r#"#!/bin/sh
case "$3" in
  --tfl-sprite-cache-status)
    echo 'noise before json'
    echo '{"kind":"status","total":19,"cached":6,"missing":13,"bytes":31457280,"cache_dir":"/tmp/tfl","weights_present":true}'
    ;;
  --build-tfl-sprite-cache)
    echo '{"kind":"progress","phase":"building","fraction":0.5,"done":10,"total":19,"adapter":"Test GPU","integrated_or_cpu":false,"message":"Building (10/19)..."}'
    echo '{"kind":"done","generated":13,"total":19,"cached":19,"bytes":94371840,"cache_dir":"/tmp/tfl","elapsed_secs":2.5,"message":"TFL sprite cache ready (19/19)."}'
    ;;
  --rebuild-tfl-sprite-cache)
    echo '{"kind":"progress","phase":"building","fraction":0.25,"done":5,"total":19,"adapter":"Test GPU","integrated_or_cpu":true,"message":"Rebuilding (5/19)..."}'
    exec sleep 30
    ;;
  *)
    exit 1
    ;;
esac
"#;
        std::fs::write(&fake_bin, script).expect("write fake binary");
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake binary");

        let mut mgr = TflSpriteCacheManager::new();
        mgr.ensure_status_checked(&fake_bin, Some(&dir), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.is_checking() && Instant::now() < deadline {
            mgr.poll(&fake_bin, Some(&dir), None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = mgr.status().expect("status ready");
        assert_eq!(status.cached, 6);
        assert_eq!(status.missing, 13);

        mgr.start_build(&fake_bin, &dir, None);
        let mut last_notice = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.is_busy() && Instant::now() < deadline {
            if let Some(n) = mgr.poll(&fake_bin, Some(&dir), None) {
                last_notice = Some(n);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!mgr.is_busy());
        assert_eq!(
            last_notice.and_then(|n| n.status),
            Some("TFL sprite cache ready (19/19).".to_owned())
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.is_checking() && Instant::now() < deadline {
            mgr.poll(&fake_bin, Some(&dir), None);
            std::thread::sleep(Duration::from_millis(10));
        }

        mgr.start_rebuild(&fake_bin, &dir, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.active_progress().is_none() && Instant::now() < deadline {
            mgr.poll(&fake_bin, Some(&dir), None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(mgr.active_progress().is_some());

        let cancel_notice = mgr.cancel(&fake_bin, Some(&dir), None);
        assert!(cancel_notice.is_some());
        assert!(!mgr.is_busy());

        let mut post_cancel_notice = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.is_checking() && Instant::now() < deadline {
            if let Some(n) = mgr.poll(&fake_bin, Some(&dir), None) {
                post_cancel_notice = Some(n);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            post_cancel_notice.and_then(|n| n.status),
            Some("TFL sprite cache build cancelled (6/19 cached).".to_owned())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_before_spawn_prevents_child_launch_and_defers_status_check() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "mandrake-tfl-cache-cancel-race-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let marker = dir.join("spawned.marker");
        let fake_bin = dir.join("fake-marker.sh");
        let script = format!("#!/bin/sh\ntouch '{}'\nsleep 30\n", marker.display());
        std::fs::write(&fake_bin, script).expect("write fake script");
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake script");

        let cmd = build_generate_command(&fake_bin, &dir);
        let slot = new_child_slot();
        cancel_child_nonblocking(&slot);

        let (tx, rx) = mpsc::channel();
        run_streaming_job(&cmd, &slot, &tx, None);
        assert!(matches!(
            rx.try_recv(),
            Ok(JobEvent::Exited { success: false, .. })
        ));
        assert!(!marker.exists(), "cancelled job must not spawn child");

        let check_slot = new_child_slot();
        cancel_child_nonblocking(&check_slot);
        let check_res = run_status_check(&build_status_command(&fake_bin, &dir), &check_slot);
        assert!(check_res.is_err());
        assert!(
            !marker.exists(),
            "cancelled status check must not spawn child"
        );

        let ordered_bin = dir.join("fake-ordered.sh");
        let ordered_script = r#"#!/bin/sh
case "$3" in
  --rebuild-tfl-sprite-cache)
    exec sleep 30
    ;;
  --tfl-sprite-cache-status)
    echo '{"kind":"status","total":19,"cached":4,"missing":15,"bytes":1024,"cache_dir":"/tmp/tfl","weights_present":true}'
    ;;
esac
"#;
        std::fs::write(&ordered_bin, ordered_script).expect("write ordered script");
        std::fs::set_permissions(&ordered_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ordered script");

        let mut mgr = TflSpriteCacheManager::new();
        mgr.start_rebuild(&ordered_bin, &dir, None);
        let notice = mgr.cancel(&ordered_bin, Some(&dir), None);
        assert!(notice.is_some());
        assert!(!mgr.is_busy());
        assert!(mgr.is_checking());
        assert!(mgr.status_check.is_none());
        assert!(mgr.cancelling_job.is_some());

        let mut post_cancel_notice = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.is_checking() && Instant::now() < deadline {
            if let Some(n) = mgr.poll(&ordered_bin, Some(&dir), None) {
                post_cancel_notice = Some(n);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!mgr.is_checking());
        assert_eq!(
            post_cancel_notice.and_then(|n| n.status),
            Some("TFL sprite cache build cancelled (4/19 cached).".to_owned())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
