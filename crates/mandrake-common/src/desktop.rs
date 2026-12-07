use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub const STDERR_RING_CAPACITY: usize = 16 * 1024;
pub const ENV_LAUNCHED_BY_LAUNCHER: &str = "MANDRAKE_LAUNCHED_BY_LAUNCHER";
const MAX_STDERR_TAIL_LINES: usize = 30;
const MAX_STDERR_TAIL_BYTES: usize = 4096;

static WRITE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn write_replacing(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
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
    let (temp, mut file) = loop {
        let seq = WRITE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".{pid}.{seq}.tmp"));
        let candidate = match parent {
            Some(dir) => dir.join(temp_name),
            None => PathBuf::from(temp_name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes.as_ref())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(e) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }

    if let Err(e) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }

    Ok(())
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

fn sanitize_dialog_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "")
}

#[cfg(any(test, target_os = "windows"))]
fn powershell_string_expr(text: &str) -> String {
    let clean =
        sanitize_dialog_text(text).replace(['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'], "'");
    let parts: Vec<String> = clean
        .split('\n')
        .map(|line| format!("'{}'", line.replace('\'', "''")))
        .collect();
    if parts.len() == 1 {
        parts.into_iter().next().unwrap_or_else(|| "''".to_owned())
    } else {
        format!("({})", parts.join(" + [char]10 + "))
    }
}

#[cfg(any(test, target_os = "windows"))]
fn powershell_message_box_script(title: &str, message: &str, kind: DialogKind) -> String {
    let t = powershell_string_expr(title);
    let m = powershell_string_expr(message);
    let icon = match kind {
        DialogKind::Warning => "Warning",
        DialogKind::Error => "Error",
    };
    format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         [System.Windows.Forms.MessageBox]::Show({m}, {t}, \
         [System.Windows.Forms.MessageBoxButtons]::OK, \
         [System.Windows.Forms.MessageBoxIcon]::{icon}) | Out-Null"
    )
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
        let escaped = powershell_string_expr(prompt);
        let init_dir = start_dir
            .filter(|p| p.is_dir())
            .map(|p| {
                let s = powershell_string_expr(&p.to_string_lossy());
                format!("$d.SelectedPath = {s}; ")
            })
            .unwrap_or_default();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = {escaped}; \
             $d.UseDescriptionForTitle = $true; \
             {init_dir}\
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
                 [Console]::Out.Write($d.SelectedPath) \
             }}"
        );
        run_powershell_dialog(&script)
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
        let title = powershell_string_expr(prompt);
        let filter = powershell_string_expr(&format!(
            "{filter_name} (*.{ext})|*.{ext}|All Files (*.*)|*.*"
        ));
        let init_dir = start_dir
            .filter(|p| p.is_dir())
            .map(|p| {
                let s = powershell_string_expr(&p.to_string_lossy());
                format!("$d.InitialDirectory = {s}; ")
            })
            .unwrap_or_default();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = {title}; \
             $d.Filter = {filter}; \
             {init_dir}\
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
                 [Console]::Out.Write($d.FileName) \
             }}"
        );
        run_powershell_dialog(&script)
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
        let title = powershell_string_expr(prompt);
        let filter = "'Images (*.png;*.jpg;*.jpeg)|*.png;*.jpg;*.jpeg|All Files (*.*)|*.*'";
        let init_dir = start_dir
            .filter(|p| p.is_dir())
            .map(|p| {
                let s = powershell_string_expr(&p.to_string_lossy());
                format!("$d.InitialDirectory = {s}; ")
            })
            .unwrap_or_default();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = {title}; \
             $d.Filter = {filter}; \
             {init_dir}\
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
                 [Console]::Out.Write($d.FileName) \
             }}"
        );
        run_powershell_dialog(&script)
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
fn clean_extensions(exts: &[&str]) -> Vec<String> {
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

#[cfg(any(test, target_os = "windows"))]
fn powershell_file_filter(filter_name: &str, exts: &[&str]) -> String {
    let cleaned = clean_extensions(exts);
    if cleaned.is_empty() {
        "All Files (*.*)|*.*".to_owned()
    } else {
        let patterns: Vec<String> = cleaned.iter().map(|ext| format!("*.{ext}")).collect();
        let joined = patterns.join(";");
        format!("{filter_name} ({joined})|{joined}|All Files (*.*)|*.*")
    }
}

#[cfg(any(test, target_os = "windows"))]
fn powershell_open_files_script(
    prompt: &str,
    start_dir: Option<&Path>,
    filter_name: &str,
    exts: &[&str],
    multiple: bool,
) -> String {
    let title = powershell_string_expr(prompt);
    let filter = powershell_string_expr(&powershell_file_filter(filter_name, exts));
    let init_dir = start_dir
        .filter(|p| p.is_dir())
        .map(|p| {
            let s = powershell_string_expr(&p.to_string_lossy());
            format!("$d.InitialDirectory = {s}; ")
        })
        .unwrap_or_default();
    let multi = if multiple {
        "$d.Multiselect = $true; "
    } else {
        ""
    };
    let output = if multiple {
        "[Console]::Out.Write(($d.FileNames -join [char]10))"
    } else {
        "[Console]::Out.Write($d.FileName)"
    };
    format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title = {title}; \
         $d.Filter = {filter}; \
         {multi}{init_dir}\
         if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             {output} \
         }}"
    )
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
        let script = powershell_open_files_script(prompt, start_dir, filter_name, exts, false);
        run_powershell_dialog(&script)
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
        let script = powershell_open_files_script(prompt, start_dir, filter_name, exts, true);
        run_powershell_dialog_multi(&script)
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
        let title = powershell_string_expr(prompt);
        let default_escaped = powershell_string_expr(default_name);
        let ext_escaped = powershell_string_expr(ext);
        let filter = powershell_string_expr(&format!(
            "{filter_name} (*.{ext})|*.{ext}|All Files (*.*)|*.*"
        ));
        let init_dir = start_dir
            .filter(|p| p.is_dir())
            .map(|p| {
                let s = powershell_string_expr(&p.to_string_lossy());
                format!("$d.InitialDirectory = {s}; ")
            })
            .unwrap_or_default();
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.SaveFileDialog; \
             $d.Title = {title}; \
             $d.FileName = {default_escaped}; \
             $d.DefaultExt = {ext_escaped}; \
             $d.Filter = {filter}; \
             {init_dir}\
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
                 [Console]::Out.Write($d.FileName) \
             }}"
        );
        run_powershell_dialog(&script)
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
        let script = powershell_message_box_script(title, message, kind);
        let _ = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-STA",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .status();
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
        Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))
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

// Used only by the native pickers, which the AmigaOS build lacks.
#[cfg_attr(target_os = "amigaos", allow(dead_code))]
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

#[cfg(target_os = "windows")]
fn run_powershell_dialog(script: &str) -> Option<PathBuf> {
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

#[cfg(target_os = "windows")]
fn run_powershell_dialog_multi(script: &str) -> Vec<PathBuf> {
    let Ok(out) = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_stdout_paths_str(&String::from_utf8_lossy(&out.stdout))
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
    fn write_replacing_cleans_up_temp_on_rename_error() {
        let dir = unique_temp_dir("write-err");
        let target_is_dir = dir.join("existing_dir");
        fs::create_dir_all(&target_is_dir).unwrap();

        let err = write_replacing(&target_is_dir, b"payload");
        assert!(err.is_err());

        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("existing_dir")]);

        let _ = fs::remove_dir_all(&dir);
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
    fn powershell_escapes_quotes_newlines_and_special_chars() {
        assert_eq!(
            powershell_string_expr("it's $(not-eval) \\path"),
            "'it''s $(not-eval) \\path'"
        );
        assert_eq!(
            powershell_string_expr("line 1\r\nline '2'\0"),
            "('line 1' + [char]10 + 'line ''2''')"
        );

        let script = powershell_message_box_script(
            "Failed to load level",
            "can't open tag\nC:\\Myth II\\tags",
            DialogKind::Error,
        );
        assert!(script.contains("('can''t open tag' + [char]10 + 'C:\\Myth II\\tags')"));
        assert!(script.contains("'Failed to load level'"));
        assert!(script.contains("[System.Windows.Forms.MessageBoxIcon]::Error"));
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

        assert_eq!(
            powershell_file_filter("Mod Archives", &["zip", "tag", "gor"]),
            "Mod Archives (*.zip;*.tag;*.gor)|*.zip;*.tag;*.gor|All Files (*.*)|*.*"
        );
        assert_eq!(
            powershell_file_filter("Mod Archives", &[]),
            "All Files (*.*)|*.*"
        );

        let ps_single = powershell_open_files_script(
            "Select Mod",
            None,
            "Mod Archives",
            &["zip", "tag"],
            false,
        );
        assert!(!ps_single.contains("Multiselect"));
        assert!(ps_single.contains("$d.FileName)"));
        assert!(ps_single.contains("Mod Archives (*.zip;*.tag)|*.zip;*.tag|All Files (*.*)|*.*"));

        let ps_multi = powershell_open_files_script(
            "Select Mods",
            None,
            "Mod Archives",
            &["zip", "tag"],
            true,
        );
        assert!(ps_multi.contains("$d.Multiselect = $true;"));
        assert!(ps_multi.contains("$d.FileNames -join [char]10"));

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
