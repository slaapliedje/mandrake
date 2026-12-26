use std::collections::hash_map::RandomState;
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::hash::BuildHasher;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub const STDERR_RING_CAPACITY: usize = 16 * 1024;
pub const ENV_LAUNCHED_BY_LAUNCHER: &str = "MANDRAKE_LAUNCHED_BY_LAUNCHER";
const MAX_STDERR_TAIL_LINES: usize = 30;
const MAX_STDERR_TAIL_BYTES: usize = 4096;
const MAX_TEMP_ATTEMPTS: usize = 64;

static WRITE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_temp_nonce(pid: u32, seq: u64) -> u64 {
    RandomState::new().hash_one((pid, seq))
}

fn make_temp_file_name(file_name: &OsStr, pid: u32, seq: u64, nonce: u64) -> OsString {
    let mut temp_name = OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(format!(".{pid}.{seq}.{nonce:016x}.tmp"));
    temp_name
}

#[cfg(target_os = "windows")]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::thread;
    use std::time::Duration;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const MAX_REPLACE_ATTEMPTS: u64 = 25;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    fn to_wide_nul(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains interior NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    let src = to_wide_nul(temp)?;
    let dst = to_wide_nul(target)?;
    // NTFS can transiently fail concurrent MoveFileExW replacements on the same target with
    // access, sharing, or lock errors while another writer or scanner holds the file.
    let mut attempt = 0u64;
    loop {
        // SAFETY: `src` and `dst` are valid NUL-terminated UTF-16 paths alive for the duration of the call.
        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        let transient = matches!(
            err.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        );
        attempt += 1;
        if !transient || attempt >= MAX_REPLACE_ATTEMPTS {
            return Err(err);
        }
        thread::sleep(Duration::from_millis(attempt.min(8)));
    }
}

#[cfg(not(target_os = "windows"))]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    fs::rename(temp, target)
}

fn write_replacing_impl(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("target path has no file name: {}", path.display()),
        )
    })?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }

    let pid = std::process::id();
    let mut attempt = 0usize;
    let (temp, mut file) = loop {
        let seq = WRITE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = next_temp_nonce(pid, seq);
        let temp_name = make_temp_file_name(file_name, pid, seq, nonce);
        let candidate = match parent {
            Some(dir) => dir.join(temp_name),
            None => PathBuf::from(temp_name),
        };
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        match opts.open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists && attempt + 1 < MAX_TEMP_ATTEMPTS =>
            {
                attempt += 1;
                continue;
            }
            Err(e) => return Err(e),
        }
    };

    let write_res = (|| -> io::Result<()> {
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(e) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }

    if let Err(e) = replace_file(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }

    Ok(())
}

pub fn write_replacing(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write_replacing_impl(path, bytes.as_ref(), false)
}

pub fn write_replacing_private(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write_replacing_impl(path, bytes.as_ref(), true)
}

pub use crate::report::BoundedTailBuffer;

pub fn read_bounded_tail(mut reader: impl Read, capacity: usize) -> io::Result<Vec<u8>> {
    let mut ring = BoundedTailBuffer::new(capacity);
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => ring.push_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(ring.into_bytes())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl LaunchCommand {
    pub fn display_command(&self) -> String {
        let mut parts = Vec::with_capacity(self.args.len() + 1);
        parts.push(quote_arg(&self.program.to_string_lossy()));
        for arg in &self.args {
            parts.push(quote_arg(&arg.to_string_lossy()));
        }
        parts.join(" ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stderr_tail: String,
    pub spawn_error: Option<String>,
}

fn binary_name() -> &'static str {
    if cfg!(windows) {
        "mandrake.exe"
    } else {
        "mandrake"
    }
}

fn launcher_binary_name() -> &'static str {
    if cfg!(windows) {
        "mandrake-launcher.exe"
    } else {
        "mandrake-launcher"
    }
}

fn ballistic_binary_name() -> &'static str {
    if cfg!(windows) {
        "mandrake-ballistic.exe"
    } else {
        "mandrake-ballistic"
    }
}

fn server_binary_name() -> &'static str {
    if cfg!(windows) {
        "mandrake-server.exe"
    } else {
        "mandrake-server"
    }
}

pub fn resolve_server_binary_from(
    env_override: Option<&OsStr>,
    sibling_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(custom) = env_override.filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(custom);
        return candidate.is_file().then_some(candidate);
    }
    let name = server_binary_name();
    if let Some(exe) = sibling_exe
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
        if let Some(portable_dir) = crate::data_dirs::portable_dir_from_exe(exe) {
            for app_name in ["Mandrake Server.app", "Mandrake.app"] {
                let bundled = portable_dir
                    .join(app_name)
                    .join("Contents")
                    .join("MacOS")
                    .join(name);
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
            if portable_dir != dir {
                let beside_bundle = portable_dir.join(name);
                if beside_bundle.is_file() {
                    return Some(beside_bundle);
                }
            }
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn resolve_server_binary() -> Option<PathBuf> {
    let env_override = std::env::var_os("MANDRAKE_SERVER_BIN");
    let exe = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    resolve_server_binary_from(env_override.as_deref(), exe.as_deref(), path_env.as_deref())
}

pub fn resolve_ballistic_binary_from(
    env_override: Option<&OsStr>,
    sibling_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(custom) = env_override.filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(custom);
        return candidate.is_file().then_some(candidate);
    }
    let name = ballistic_binary_name();
    if let Some(exe) = sibling_exe
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
        if let Some(portable_dir) = crate::data_dirs::portable_dir_from_exe(exe) {
            for app_name in ["Mandrake Ballistic.app", "Mandrake.app"] {
                let bundled = portable_dir
                    .join(app_name)
                    .join("Contents")
                    .join("MacOS")
                    .join(name);
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
            if portable_dir != dir {
                let beside_bundle = portable_dir.join(name);
                if beside_bundle.is_file() {
                    return Some(beside_bundle);
                }
            }
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn resolve_ballistic_binary() -> Option<PathBuf> {
    let env_override = std::env::var_os("MANDRAKE_BALLISTIC_BIN");
    let exe = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    resolve_ballistic_binary_from(env_override.as_deref(), exe.as_deref(), path_env.as_deref())
}

pub fn resolve_mandrake_launcher_binary_from(sibling_exe: Option<&Path>) -> Option<PathBuf> {
    let name = launcher_binary_name();
    let exe = sibling_exe?;
    let dir = exe.parent()?;
    let sibling = dir.join(name);
    if sibling.is_file() {
        return Some(sibling);
    }
    if let Some(portable_dir) = crate::data_dirs::portable_dir_from_exe(exe) {
        for app_name in ["Mandrake Launcher.app", "Mandrake.app"] {
            let bundled = portable_dir
                .join(app_name)
                .join("Contents")
                .join("MacOS")
                .join(name);
            if bundled.is_file() {
                return Some(bundled);
            }
        }
        if portable_dir != dir {
            let beside_bundle = portable_dir.join(name);
            if beside_bundle.is_file() {
                return Some(beside_bundle);
            }
        }
    }
    None
}

pub fn resolve_mandrake_launcher_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    resolve_mandrake_launcher_binary_from(exe.as_deref())
}

pub fn resolve_mandrake_binary_from(
    env_override: Option<&OsStr>,
    sibling_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> PathBuf {
    if let Some(custom) = env_override.filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    let name = binary_name();
    if let Some(exe) = sibling_exe
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return sibling;
        }
        if let Some(portable_dir) = crate::data_dirs::portable_dir_from_exe(exe) {
            let bundled = portable_dir
                .join("Mandrake.app")
                .join("Contents")
                .join("MacOS")
                .join(name);
            if bundled.is_file() {
                return bundled;
            }
            if portable_dir != dir {
                let beside_bundle = portable_dir.join(name);
                if beside_bundle.is_file() {
                    return beside_bundle;
                }
            }
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(name)
}

pub fn resolve_mandrake_binary() -> PathBuf {
    let env_override = std::env::var_os("MANDRAKE_BIN");
    let exe = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    resolve_mandrake_binary_from(env_override.as_deref(), exe.as_deref(), path_env.as_deref())
}

pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | ':' | '=' | '~')
        })
    {
        return arg.to_owned();
    }
    let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub fn truncate_stderr_tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().collect();
    let start = lines.len().saturating_sub(MAX_STDERR_TAIL_LINES);
    let joined = lines[start..].join("\n");
    if joined.len() <= MAX_STDERR_TAIL_BYTES {
        joined
    } else {
        let mut idx = joined.len() - MAX_STDERR_TAIL_BYTES;
        while !joined.is_char_boundary(idx) && idx < joined.len() {
            idx += 1;
        }
        joined[idx..].to_owned()
    }
}

pub fn run_mandrake_blocking(cmd: &LaunchCommand) -> LaunchOutcome {
    run_mandrake_blocking_with_env(cmd, &[])
}

pub fn spawn_detached_command(cmd: &LaunchCommand) -> Result<(), String> {
    let mut child = Command::new(&cmd.program)
        .args(&cmd.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to launch {}: {e}", cmd.program.display()))?;
    let _ = std::thread::Builder::new()
        .name("mandrake-detached-wait".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

pub fn run_mandrake_blocking_with_env(
    cmd: &LaunchCommand,
    extra_env: &[(&str, &str)],
) -> LaunchOutcome {
    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args).stderr(Stdio::piped());
    for (key, val) in extra_env {
        command.env(key, val);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return LaunchOutcome {
                success: false,
                exit_code: None,
                signal: None,
                stderr_tail: String::new(),
                spawn_error: Some(format!("Failed to launch {}: {e}", cmd.program.display())),
            };
        }
    };

    let stderr_buf = child
        .stderr
        .take()
        .and_then(|stderr| read_bounded_tail(stderr, STDERR_RING_CAPACITY).ok())
        .unwrap_or_default();

    match child.wait() {
        Ok(status) => {
            let stderr_text = String::from_utf8_lossy(&stderr_buf);
            #[cfg(unix)]
            let signal = {
                use std::os::unix::process::ExitStatusExt;
                status.signal()
            };
            #[cfg(not(unix))]
            let signal = None;
            LaunchOutcome {
                success: status.success(),
                exit_code: status.code(),
                signal,
                stderr_tail: truncate_stderr_tail(stderr_text.trim()),
                spawn_error: None,
            }
        }
        Err(e) => LaunchOutcome {
            success: false,
            exit_code: None,
            signal: None,
            stderr_tail: String::new(),
            spawn_error: Some(format!("Failed while waiting for mandrake: {e}")),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Warning,
    Error,
}

pub(crate) fn sanitize_dialog_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "")
}

#[cfg(any(test, target_os = "macos"))]
fn escape_applescript_string(text: &str) -> String {
    let clean = sanitize_dialog_text(text);
    let mut out = String::with_capacity(clean.len());
    for ch in clean.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(any(test, target_os = "macos"))]
fn applescript_alert_script(title: &str, message: &str, kind: DialogKind) -> String {
    let t = escape_applescript_string(title);
    let m = escape_applescript_string(message);
    let severity = match kind {
        DialogKind::Warning => "warning",
        DialogKind::Error => "critical",
    };
    format!(
        "display alert \"{t}\" message \"{m}\" as {severity} buttons {{\"OK\"}} default button \"OK\""
    )
}

pub fn pick_folder(prompt: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_folder(prompt, start_dir)
    }

    #[cfg(target_os = "macos")]
    {
        let _ = start_dir;
        let escaped = escape_applescript_string(prompt);
        let script = format!("POSIX path of (choose folder with prompt \"{escaped}\")");
        run_osascript_dialog(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args(["--file-selection", "--directory", "--title", prompt]);
        if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
            let mut arg = dir.as_os_str().to_owned();
            arg.push("/");
            zenity.arg("--filename").arg(arg);
        }
        if let Ok(out) = zenity.output() {
            return parse_stdout_path(&out);
        }

        let start = start_dir
            .filter(|p| p.is_dir())
            .map(Path::as_os_str)
            .unwrap_or_else(|| OsStr::new("."));
        if let Ok(out) = Command::new("kdialog")
            .arg("--getexistingdirectory")
            .arg(start)
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_path(&out);
        }
        None
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir);
        None
    }
}

pub fn pick_open_file(
    prompt: &str,
    start_dir: Option<&Path>,
    filter_name: &str,
    ext: &str,
) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_open_file_multi_ext(prompt, start_dir, filter_name, &[ext])
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (start_dir, filter_name, ext);
        let escaped = escape_applescript_string(prompt);
        let script = format!("POSIX path of (choose file with prompt \"{escaped}\")");
        run_osascript_dialog(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--title",
            prompt,
            "--file-filter",
            &format!("{filter_name} | *.{ext} *.{}", ext.to_ascii_uppercase()),
            "--file-filter",
            "All files | *",
        ]);
        if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
            let mut arg = dir.as_os_str().to_owned();
            arg.push("/");
            zenity.arg("--filename").arg(arg);
        }
        if let Ok(out) = zenity.output() {
            return parse_stdout_path(&out);
        }

        let start = start_dir
            .filter(|p| p.is_dir())
            .map(Path::as_os_str)
            .unwrap_or_else(|| OsStr::new("."));
        if let Ok(out) = Command::new("kdialog")
            .arg("--getopenfilename")
            .arg(start)
            .arg(format!("*.{ext}|{filter_name}"))
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_path(&out);
        }
        None
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir, filter_name, ext);
        None
    }
}

pub fn pick_open_image_file(prompt: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_open_file_multi_ext(
            prompt,
            start_dir,
            "Images",
            &["png", "jpg", "jpeg"],
        )
    }

    #[cfg(target_os = "macos")]
    {
        let _ = start_dir;
        let escaped = escape_applescript_string(prompt);
        let script = format!("POSIX path of (choose file with prompt \"{escaped}\")");
        run_osascript_dialog(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--title",
            prompt,
            "--file-filter",
            "Images | *.png *.PNG *.jpg *.JPG *.jpeg *.JPEG",
            "--file-filter",
            "All files | *",
        ]);
        if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
            let mut arg = dir.as_os_str().to_owned();
            arg.push("/");
            zenity.arg("--filename").arg(arg);
        }
        if let Ok(out) = zenity.output() {
            return parse_stdout_path(&out);
        }

        let start = start_dir
            .filter(|p| p.is_dir())
            .map(Path::as_os_str)
            .unwrap_or_else(|| OsStr::new("."));
        if let Ok(out) = Command::new("kdialog")
            .arg("--getopenfilename")
            .arg(start)
            .arg("*.png *.jpg *.jpeg|Images")
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_path(&out);
        }
        None
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir);
        None
    }
}

#[cfg(any(test, not(target_os = "macos")))]
// Used only by the native pickers, which the AmigaOS build lacks.
#[cfg_attr(target_os = "amigaos", allow(dead_code))]
pub(crate) fn clean_extensions(exts: &[&str]) -> Vec<String> {
    let mut cleaned = Vec::new();
    for ext in exts {
        let trimmed = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if !trimmed.is_empty() && !cleaned.contains(&trimmed) {
            cleaned.push(trimmed);
        }
    }
    cleaned
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn zenity_file_filters(filter_name: &str, exts: &[&str]) -> Vec<String> {
    let cleaned = clean_extensions(exts);
    let mut filters = Vec::new();
    if !cleaned.is_empty() {
        let mut patterns = Vec::with_capacity(cleaned.len() * 2);
        for ext in &cleaned {
            patterns.push(format!("*.{ext}"));
            let upper = ext.to_ascii_uppercase();
            if upper != *ext {
                patterns.push(format!("*.{upper}"));
            }
        }
        filters.push(format!("{filter_name} | {}", patterns.join(" ")));
    }
    filters.push("All files | *".to_owned());
    filters
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn kdialog_file_filter(filter_name: &str, exts: &[&str]) -> String {
    let cleaned = clean_extensions(exts);
    if cleaned.is_empty() {
        "All Files (*)".to_owned()
    } else {
        let patterns: Vec<String> = cleaned.iter().map(|ext| format!("*.{ext}")).collect();
        format!("{}|{filter_name}\n*|All Files", patterns.join(" "))
    }
}

#[cfg(any(test, target_os = "macos"))]
fn applescript_open_files_script(prompt: &str, multiple: bool) -> String {
    let escaped = escape_applescript_string(prompt);
    if multiple {
        format!(
            "set chosenFiles to choose file with prompt \"{escaped}\" with multiple selections allowed\n\
             set outText to \"\"\n\
             repeat with f in chosenFiles\n\
                 set outText to outText & POSIX path of f & linefeed\n\
             end repeat\n\
             return outText"
        )
    } else {
        format!("POSIX path of (choose file with prompt \"{escaped}\")")
    }
}

pub fn pick_open_file_multi_ext(
    prompt: &str,
    start_dir: Option<&Path>,
    filter_name: &str,
    exts: &[&str],
) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_open_file_multi_ext(prompt, start_dir, filter_name, exts)
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (start_dir, filter_name, exts);
        let script = applescript_open_files_script(prompt, false);
        run_osascript_dialog(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args(["--file-selection", "--title", prompt]);
        for filter in zenity_file_filters(filter_name, exts) {
            zenity.args(["--file-filter", &filter]);
        }
        if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
            let mut arg = dir.as_os_str().to_owned();
            arg.push("/");
            zenity.arg("--filename").arg(arg);
        }
        if let Ok(out) = zenity.output() {
            return parse_stdout_path(&out);
        }

        let start = start_dir
            .filter(|p| p.is_dir())
            .map(Path::as_os_str)
            .unwrap_or_else(|| OsStr::new("."));
        if let Ok(out) = Command::new("kdialog")
            .arg("--getopenfilename")
            .arg(start)
            .arg(kdialog_file_filter(filter_name, exts))
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_path(&out);
        }
        None
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir, filter_name, exts);
        None
    }
}

pub fn pick_open_files(
    prompt: &str,
    start_dir: Option<&Path>,
    filter_name: &str,
    exts: &[&str],
) -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_open_files(prompt, start_dir, filter_name, exts)
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (start_dir, filter_name, exts);
        let script = applescript_open_files_script(prompt, true);
        run_osascript_dialog_multi(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--multiple",
            "--separator",
            "\n",
            "--title",
            prompt,
        ]);
        for filter in zenity_file_filters(filter_name, exts) {
            zenity.args(["--file-filter", &filter]);
        }
        if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
            let mut arg = dir.as_os_str().to_owned();
            arg.push("/");
            zenity.arg("--filename").arg(arg);
        }
        if let Ok(out) = zenity.output() {
            return parse_stdout_paths(&out);
        }

        let start = start_dir
            .filter(|p| p.is_dir())
            .map(Path::as_os_str)
            .unwrap_or_else(|| OsStr::new("."));
        if let Ok(out) = Command::new("kdialog")
            .args(["--getopenfilename", "--multiple", "--separate-output"])
            .arg(start)
            .arg(kdialog_file_filter(filter_name, exts))
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_paths(&out);
        }
        Vec::new()
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir, filter_name, exts);
        Vec::new()
    }
}

pub fn pick_save_file(
    prompt: &str,
    start_dir: Option<&Path>,
    default_name: &str,
    filter_name: &str,
    ext: &str,
) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::pick_save_file(prompt, start_dir, default_name, filter_name, ext)
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (start_dir, filter_name, ext);
        let escaped_prompt = escape_applescript_string(prompt);
        let escaped_name = escape_applescript_string(default_name);
        let script = format!(
            "POSIX path of (choose file name with prompt \"{escaped_prompt}\" default name \"{escaped_name}\")"
        );
        run_osascript_dialog(&script)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title",
            prompt,
            "--file-filter",
            &format!("{filter_name} | *.{ext} *.{}", ext.to_ascii_uppercase()),
            "--file-filter",
            "All files | *",
        ]);
        let suggested = match start_dir.filter(|p| p.is_dir()) {
            Some(dir) => dir.join(default_name),
            None => PathBuf::from(default_name),
        };
        zenity.arg("--filename").arg(&suggested);
        if let Ok(out) = zenity.output() {
            return parse_stdout_path(&out).map(|p| ensure_extension(p, ext));
        }

        if let Ok(out) = Command::new("kdialog")
            .arg("--getsavefilename")
            .arg(&suggested)
            .arg(format!("*.{ext}|{filter_name}"))
            .args(["--title", prompt])
            .output()
        {
            return parse_stdout_path(&out).map(|p| ensure_extension(p, ext));
        }
        None
    }
    // AmigaOS (Apollo V4 port): no native picker yet.
    #[cfg(target_os = "amigaos")]
    {
        let _ = (prompt, start_dir, default_name, filter_name, ext);
        None
    }
}

pub fn show_message_dialog(title: &str, message: &str, kind: DialogKind) {
    if cfg!(test) {
        return;
    }

    // AmigaOS (Apollo V4 port): no requester yet; the console gets the message.
    #[cfg(target_os = "amigaos")]
    {
        let kind = match kind {
            DialogKind::Warning => "warning",
            DialogKind::Error => "error",
        };
        eprintln!(
            "{kind}: {}: {}",
            sanitize_dialog_text(title),
            sanitize_dialog_text(message)
        );
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::show_message_dialog(title, message, kind);
    }

    #[cfg(target_os = "macos")]
    {
        let script = applescript_alert_script(title, message, kind);
        let _ = Command::new("osascript").args(["-e", &script]).status();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let title = sanitize_dialog_text(title);
        let message = sanitize_dialog_text(message);
        let (zenity_flag, kdialog_flag) = match kind {
            DialogKind::Warning => ("--warning", "--sorry"),
            DialogKind::Error => ("--error", "--error"),
        };
        if Command::new("zenity")
            .args([
                zenity_flag,
                "--no-markup",
                "--title",
                &title,
                "--text",
                &message,
            ])
            .status()
            .is_err()
        {
            let _ = Command::new("kdialog")
                .args([kdialog_flag, &message, "--title", &title])
                .status();
        }
    }
}

pub fn open_in_os(path: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        crate::desktop_win::open_in_os(path)
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))
    }
    #[cfg(target_os = "amigaos")]
    {
        Err(format!(
            "Cannot open {}: not supported on AmigaOS",
            path.display()
        ))
    }
}

#[cfg(any(test, unix))]
fn parse_stdout_paths_str(stdout: &str) -> Vec<PathBuf> {
    stdout
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn parse_stdout_path(out: &std::process::Output) -> Option<PathBuf> {
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn parse_stdout_paths(out: &std::process::Output) -> Vec<PathBuf> {
    if !out.status.success() {
        return Vec::new();
    }
    parse_stdout_paths_str(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn ensure_extension(path: PathBuf, ext: &str) -> PathBuf {
    if path.extension().is_none() && !ext.is_empty() {
        path.with_extension(ext)
    } else {
        path
    }
}

#[cfg(target_os = "macos")]
fn run_osascript_dialog(script: &str) -> Option<PathBuf> {
    let out = Command::new("osascript")
        .args(["-e", script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

#[cfg(target_os = "macos")]
fn run_osascript_dialog_multi(script: &str) -> Vec<PathBuf> {
    let Ok(out) = Command::new("osascript").args(["-e", script]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_stdout_paths_str(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn unique_temp_dir(label: &str) -> PathBuf {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mandrake-common-desktop-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_replacing_creates_replaces_and_leaves_no_temp_files() {
        let dir = unique_temp_dir("write-replacing");
        let target = dir.join("nested").join("plugin.tag");

        write_replacing(&target, b"first version").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first version");

        write_replacing(&target, b"second version!").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second version!");

        let entries: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("plugin.tag")]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_replacing_private_sets_0600_on_unix_and_replaces_atomically() {
        let dir = unique_temp_dir("write-replacing-private");
        let target = dir.join("nested").join("net_profile.toml");

        write_replacing_private(&target, b"secret = 1\n").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"secret = 1\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);

            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }

        write_replacing_private(&target, b"secret = 2\n").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"secret = 2\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let entries: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("net_profile.toml")]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_replacing_cleans_up_temp_on_rename_error() {
        let dir = unique_temp_dir("write-err");
        let target_is_dir = dir.join("existing_dir");
        fs::create_dir_all(&target_is_dir).unwrap();
        let sentinel = target_is_dir.join("keep.txt");
        fs::write(&sentinel, b"must survive").unwrap();

        let err = write_replacing(&target_is_dir, b"payload");
        assert!(err.is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"must survive");

        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("existing_dir")]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_replacing_preserves_existing_file_on_failure_and_validates_target() {
        let dir = unique_temp_dir("write-preserve");
        let target = dir.join("config.toml");
        write_replacing(&target, b"original-contents").unwrap();

        assert_eq!(
            write_replacing(Path::new(""), b"x").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(replace_file(&dir.join("nonexistent.tmp"), &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original-contents");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let readonly_dir = dir.join("readonly");
            fs::create_dir_all(&readonly_dir).unwrap();
            let protected = readonly_dir.join("existing.toml");
            write_replacing(&protected, b"untouched").unwrap();
            fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o555)).unwrap();

            let test_create = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(readonly_dir.join(".perm_check"));
            if test_create.is_err() {
                assert!(write_replacing(&protected, b"replacement").is_err());
                assert_eq!(fs::read(&protected).unwrap(), b"untouched");
                let entries: Vec<_> = fs::read_dir(&readonly_dir)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .collect();
                assert_eq!(entries, vec![OsString::from("existing.toml")]);
            }

            fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o755)).unwrap();
        }

        write_replacing(&target, b"").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_replacing_temp_names_include_randomized_nonces() {
        let pid = std::process::id();
        let n1 = next_temp_nonce(pid, 1);
        let n2 = next_temp_nonce(pid, 1);
        let n3 = next_temp_nonce(pid, 2);
        assert!(
            n1 != n2 || n2 != n3,
            "randomized nonces should vary across calls"
        );
        let name = make_temp_file_name(OsStr::new("manifest.json"), pid, 7, 0x0123_4567_89ab_cdef);
        assert_eq!(
            name,
            OsString::from(format!(".manifest.json.{pid}.7.0123456789abcdef.tmp"))
        );
    }

    #[test]
    fn write_replacing_handles_concurrent_writers_without_temp_leaks() {
        let dir = unique_temp_dir("write-concurrent");
        let target = dir.join("shared.toml");
        let handles: Vec<_> = (0..6)
            .map(|tid| {
                let target = target.clone();
                std::thread::spawn(move || {
                    let payload = format!("writer={tid}\n").repeat(256);
                    for _ in 0..8 {
                        write_replacing(&target, &payload).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let final_content = fs::read_to_string(&target).unwrap();
        let valid_payloads: Vec<String> = (0..6)
            .map(|tid| format!("writer={tid}\n").repeat(256))
            .collect();
        assert!(
            valid_payloads.contains(&final_content),
            "target must equal one complete write"
        );

        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("shared.toml")]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_tail_buffer_tracks_exact_tail_and_caps_allocation() {
        let mut zero = BoundedTailBuffer::new(0);
        zero.push_slice(b"ignored");
        assert!(zero.is_empty());
        assert_eq!(zero.into_bytes(), b"");

        let mut small = BoundedTailBuffer::new(5);
        assert_eq!(small.capacity(), 0);
        small.push_slice(b"ab");
        small.push_slice(b"cde");
        assert_eq!(small.len(), 5);
        small.push_slice(b"fg");
        small.push_slice(b"hi");
        small.push_slice(b"jk");
        assert!(small.capacity() <= 5);
        assert_eq!(small.into_bytes(), b"ghijk");

        let mut partial_wrap = BoundedTailBuffer::new(5);
        partial_wrap.push_slice(b"abc");
        partial_wrap.push_slice(b"defg");
        assert_eq!(partial_wrap.into_bytes(), b"cdefg");

        let mut oversized = BoundedTailBuffer::new(5);
        oversized.push_slice(b"0123456789");
        assert_eq!(oversized.into_bytes(), b"56789");

        let mut stream = Vec::with_capacity(256 * 1024);
        for i in 0u32..32_768 {
            stream.extend_from_slice(format!("{i:07}\n").as_bytes());
        }
        let expected_tail = &stream[stream.len() - STDERR_RING_CAPACITY..];
        let captured = read_bounded_tail(Cursor::new(&stream), STDERR_RING_CAPACITY).unwrap();
        assert_eq!(captured.len(), STDERR_RING_CAPACITY);
        assert!(captured.capacity() <= STDERR_RING_CAPACITY);
        assert_eq!(captured.as_slice(), expected_tail);
    }

    #[test]
    fn run_mandrake_blocking_keeps_tail_of_large_stderr_output() {
        #[cfg(unix)]
        {
            let cmd = LaunchCommand {
                program: PathBuf::from("sh"),
                args: vec![
                    OsString::from("-c"),
                    OsString::from(
                        "i=0; while [ $i -lt 1200 ]; do echo \"noise line $i padding padding padding padding\" >&2; i=$((i+1)); done; echo 'FINAL_MARKER_LINE' >&2; exit 7",
                    ),
                ],
            };
            let outcome = run_mandrake_blocking(&cmd);
            assert!(!outcome.success);
            assert_eq!(outcome.exit_code, Some(7));
            assert!(outcome.spawn_error.is_none());
            assert!(outcome.stderr_tail.contains("FINAL_MARKER_LINE"));
            assert!(!outcome.stderr_tail.contains("noise line 0 "));
            assert!(outcome.stderr_tail.len() <= MAX_STDERR_TAIL_BYTES);
        }

        let missing = LaunchCommand {
            program: PathBuf::from("/nonexistent-mandrake-binary-99999"),
            args: Vec::new(),
        };
        let outcome = run_mandrake_blocking(&missing);
        assert!(!outcome.success);
        assert!(outcome.spawn_error.is_some());
    }

    #[test]
    fn run_mandrake_blocking_with_env_sets_environment_variables() {
        #[cfg(unix)]
        {
            let cmd = LaunchCommand {
                program: PathBuf::from("sh"),
                args: vec![
                    OsString::from("-c"),
                    OsString::from("echo \"FLAG=$MANDRAKE_LAUNCHED_BY_LAUNCHER\" >&2; exit 0"),
                ],
            };
            let outcome = run_mandrake_blocking_with_env(&cmd, &[(ENV_LAUNCHED_BY_LAUNCHER, "1")]);
            assert!(outcome.success);
            assert_eq!(outcome.exit_code, Some(0));
            assert_eq!(outcome.signal, None);
            assert_eq!(outcome.stderr_tail, "FLAG=1");
        }
    }

    #[test]
    fn applescript_escapes_quotes_backslashes_and_newlines() {
        let escaped = escape_applescript_string("path \"C:\\Users\\a\"\r\nline\t2\0");
        assert_eq!(escaped, "path \\\"C:\\\\Users\\\\a\\\"\\nline\\t2");

        let script = applescript_alert_script(
            "Failed to load level",
            "missing \"01 willow\"\npath: C:\\tags\\small",
            DialogKind::Error,
        );
        assert_eq!(
            script,
            "display alert \"Failed to load level\" message \"missing \\\"01 willow\\\"\\npath: C:\\\\tags\\\\small\" as critical buttons {\"OK\"} default button \"OK\""
        );
    }

    #[test]
    fn resolve_mandrake_binary_finds_sibling_app_bundle_and_portable_fallback() {
        let root = unique_temp_dir("resolve-bundle");
        let name = binary_name();
        let ballistic_exe = root
            .join("Mandrake Ballistic.app")
            .join("Contents")
            .join("MacOS")
            .join("mandrake-ballistic");
        fs::create_dir_all(ballistic_exe.parent().unwrap()).unwrap();
        fs::write(&ballistic_exe, b"").unwrap();

        let bare_mandrake = root.join(name);
        fs::write(&bare_mandrake, b"").unwrap();
        assert_eq!(
            resolve_mandrake_binary_from(None, Some(&ballistic_exe), None),
            bare_mandrake
        );

        let bundled_mandrake = root
            .join("Mandrake.app")
            .join("Contents")
            .join("MacOS")
            .join(name);
        fs::create_dir_all(bundled_mandrake.parent().unwrap()).unwrap();
        fs::write(&bundled_mandrake, b"").unwrap();
        assert_eq!(
            resolve_mandrake_binary_from(None, Some(&ballistic_exe), None),
            bundled_mandrake
        );

        let direct_sibling = ballistic_exe.parent().unwrap().join(name);
        fs::write(&direct_sibling, b"").unwrap();
        assert_eq!(
            resolve_mandrake_binary_from(None, Some(&ballistic_exe), None),
            direct_sibling
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_mandrake_launcher_binary_finds_sibling_and_returns_none_when_missing() {
        let root = unique_temp_dir("resolve-launcher");
        let name = launcher_binary_name();
        let mandrake_exe = root
            .join("Mandrake.app")
            .join("Contents")
            .join("MacOS")
            .join(binary_name());
        fs::create_dir_all(mandrake_exe.parent().unwrap()).unwrap();
        fs::write(&mandrake_exe, b"").unwrap();

        assert_eq!(resolve_mandrake_launcher_binary_from(None), None);
        assert_eq!(
            resolve_mandrake_launcher_binary_from(Some(&mandrake_exe)),
            None
        );

        let beside_bundle = root.join(name);
        fs::write(&beside_bundle, b"").unwrap();
        assert_eq!(
            resolve_mandrake_launcher_binary_from(Some(&mandrake_exe)),
            Some(beside_bundle)
        );

        let bundled_launcher = root
            .join("Mandrake Launcher.app")
            .join("Contents")
            .join("MacOS")
            .join(name);
        fs::create_dir_all(bundled_launcher.parent().unwrap()).unwrap();
        fs::write(&bundled_launcher, b"").unwrap();
        assert_eq!(
            resolve_mandrake_launcher_binary_from(Some(&mandrake_exe)),
            Some(bundled_launcher)
        );

        let direct_sibling = mandrake_exe.parent().unwrap().join(name);
        fs::write(&direct_sibling, b"").unwrap();
        assert_eq!(
            resolve_mandrake_launcher_binary_from(Some(&mandrake_exe)),
            Some(direct_sibling)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_ballistic_binary_checks_env_sibling_macos_bundles_path_and_none() {
        let root = unique_temp_dir("resolve-ballistic");
        let name = ballistic_binary_name();
        let launcher_exe = root
            .join("Mandrake.app")
            .join("Contents")
            .join("MacOS")
            .join(launcher_binary_name());
        fs::create_dir_all(launcher_exe.parent().unwrap()).unwrap();
        fs::write(&launcher_exe, b"").unwrap();

        let path_dir = root.join("path-bin");
        fs::create_dir_all(&path_dir).unwrap();
        let path_env = std::env::join_paths([&path_dir]).unwrap();

        assert_eq!(resolve_ballistic_binary_from(None, None, None), None);
        assert_eq!(
            resolve_ballistic_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            None
        );

        let missing_override = root.join("missing-ballistic");
        assert_eq!(
            resolve_ballistic_binary_from(
                Some(missing_override.as_os_str()),
                Some(&launcher_exe),
                Some(&path_env),
            ),
            None
        );

        let path_ballistic = path_dir.join(name);
        fs::write(&path_ballistic, b"").unwrap();
        assert_eq!(
            resolve_ballistic_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(path_ballistic)
        );

        let beside_bundle = root.join(name);
        fs::write(&beside_bundle, b"").unwrap();
        assert_eq!(
            resolve_ballistic_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(beside_bundle)
        );

        let bundled_ballistic = root
            .join("Mandrake Ballistic.app")
            .join("Contents")
            .join("MacOS")
            .join(name);
        fs::create_dir_all(bundled_ballistic.parent().unwrap()).unwrap();
        fs::write(&bundled_ballistic, b"").unwrap();
        assert_eq!(
            resolve_ballistic_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(bundled_ballistic)
        );

        let direct_sibling = launcher_exe.parent().unwrap().join(name);
        fs::write(&direct_sibling, b"").unwrap();
        assert_eq!(
            resolve_ballistic_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(direct_sibling)
        );

        let custom_override = root.join("custom-ballistic");
        fs::write(&custom_override, b"").unwrap();
        assert_eq!(
            resolve_ballistic_binary_from(
                Some(custom_override.as_os_str()),
                Some(&launcher_exe),
                Some(&path_env),
            ),
            Some(custom_override)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_server_binary_checks_env_sibling_macos_bundles_path_and_none() {
        let root = unique_temp_dir("resolve-server");
        let name = server_binary_name();
        let launcher_exe = root
            .join("Mandrake.app")
            .join("Contents")
            .join("MacOS")
            .join(launcher_binary_name());
        fs::create_dir_all(launcher_exe.parent().unwrap()).unwrap();
        fs::write(&launcher_exe, b"").unwrap();

        let path_dir = root.join("path-bin");
        fs::create_dir_all(&path_dir).unwrap();
        let path_env = std::env::join_paths([&path_dir]).unwrap();

        assert_eq!(resolve_server_binary_from(None, None, None), None);
        assert_eq!(
            resolve_server_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            None
        );

        let missing_override = root.join("missing-server");
        assert_eq!(
            resolve_server_binary_from(
                Some(missing_override.as_os_str()),
                Some(&launcher_exe),
                Some(&path_env),
            ),
            None
        );

        let path_server = path_dir.join(name);
        fs::write(&path_server, b"").unwrap();
        assert_eq!(
            resolve_server_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(path_server)
        );

        let beside_bundle = root.join(name);
        fs::write(&beside_bundle, b"").unwrap();
        assert_eq!(
            resolve_server_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(beside_bundle)
        );

        let bundled_server = root
            .join("Mandrake Server.app")
            .join("Contents")
            .join("MacOS")
            .join(name);
        fs::create_dir_all(bundled_server.parent().unwrap()).unwrap();
        fs::write(&bundled_server, b"").unwrap();
        assert_eq!(
            resolve_server_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(bundled_server)
        );

        let direct_sibling = launcher_exe.parent().unwrap().join(name);
        fs::write(&direct_sibling, b"").unwrap();
        assert_eq!(
            resolve_server_binary_from(None, Some(&launcher_exe), Some(&path_env)),
            Some(direct_sibling)
        );

        let custom_override = root.join("custom-server");
        fs::write(&custom_override, b"").unwrap();
        assert_eq!(
            resolve_server_binary_from(
                Some(custom_override.as_os_str()),
                Some(&launcher_exe),
                Some(&path_env),
            ),
            Some(custom_override)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn spawn_detached_command_returns_immediately_and_reports_missing_binary() {
        let missing = LaunchCommand {
            program: PathBuf::from("/nonexistent-ballistic-binary-99999"),
            args: Vec::new(),
        };
        assert!(spawn_detached_command(&missing).is_err());

        #[cfg(unix)]
        {
            let dir = unique_temp_dir("spawn-detached");
            let marker = dir.join("spawned.txt");
            let cmd = LaunchCommand {
                program: PathBuf::from("sh"),
                args: vec![
                    OsString::from("-c"),
                    OsString::from("printf ok > \"$1\""),
                    OsString::from("sh"),
                    marker.clone().into_os_string(),
                ],
            };
            spawn_detached_command(&cmd).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !marker.is_file() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(fs::read_to_string(&marker).unwrap(), "ok");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn multi_ext_picker_formats_filters_and_scripts_for_all_platforms() {
        assert_eq!(
            clean_extensions(&[".ZIP", " tag ", "", ".gor", "zip"]),
            vec!["zip", "tag", "gor"]
        );

        assert_eq!(
            zenity_file_filters("Mod Archives", &["zip", "tag", "gor"]),
            vec![
                "Mod Archives | *.zip *.ZIP *.tag *.TAG *.gor *.GOR",
                "All files | *",
            ]
        );
        assert_eq!(
            zenity_file_filters("Mod Archives", &[]),
            vec!["All files | *"]
        );

        assert_eq!(
            kdialog_file_filter("Mod Archives", &["zip", "tag", "gor"]),
            "*.zip *.tag *.gor|Mod Archives\n*|All Files"
        );
        assert_eq!(kdialog_file_filter("Mod Archives", &[]), "All Files (*)");

        let as_single = applescript_open_files_script("Choose \"Mod\"", false);
        assert_eq!(
            as_single,
            "POSIX path of (choose file with prompt \"Choose \\\"Mod\\\"\")"
        );
        let as_multi = applescript_open_files_script("Choose Mods", true);
        assert!(as_multi.contains("with multiple selections allowed"));
        assert!(as_multi.contains("POSIX path of f"));

        assert_eq!(
            parse_stdout_paths_str("/a/one.zip\r\n/b/two tag\n\n"),
            vec![PathBuf::from("/a/one.zip"), PathBuf::from("/b/two tag")]
        );
        assert!(parse_stdout_paths_str("\n\r\n").is_empty());

        assert_eq!(
            pick_open_file_multi_ext("test", None, "Mods", &["zip"]),
            None
        );
        assert!(pick_open_files("test", None, "Mods", &["zip"]).is_empty());
    }
}
