use std::path::{Path, PathBuf};

pub const DESKTOP_ENTRY_FILENAME: &str = "mandrake-url-handler.desktop";
pub const MANDRAKE_URI_SCHEME: &str = "mandrake";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UriRegistrationState {
    Registered,
    NotRegistered,
    ManualSetupRequired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UriRegistrationStatus {
    pub state: UriRegistrationState,
    pub summary: String,
    pub detail: String,
}

pub fn linux_desktop_entry_path(
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let base = xdg_data_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|p| !p.as_os_str().is_empty())
                .map(|h| h.join(".local/share"))
        })?;
    Some(base.join("applications").join(DESKTOP_ENTRY_FILENAME))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn current_linux_desktop_entry_path() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    linux_desktop_entry_path(xdg.as_deref(), home.as_deref())
}

pub fn escape_desktop_exec_arg(exe_path: &Path) -> Result<String, String> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| "Mandrake executable path is not valid UTF-8".to_owned())?;
    if raw.is_empty() {
        return Err("Mandrake executable path is empty".to_owned());
    }
    if raw.chars().any(char::is_control) {
        return Err("Mandrake executable path contains control characters".to_owned());
    }
    // Desktop Entry Exec= values undergo two unescaping passes:
    // 1) Desktop Entry `string` value unescaping (`\\` -> `\`), then
    // 2) Exec quoted-argument unescaping (`\"`, `\\`, `\$`, `` \` ``) and `%` field codes (`%%`).
    let mut arg_escaped = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '"' => arg_escaped.push_str("\\\""),
            '\\' => arg_escaped.push_str("\\\\"),
            '$' => arg_escaped.push_str("\\$"),
            '`' => arg_escaped.push_str("\\`"),
            '%' => arg_escaped.push_str("%%"),
            _ => arg_escaped.push(ch),
        }
    }
    let mut string_escaped = String::with_capacity(arg_escaped.len() + 8);
    for ch in arg_escaped.chars() {
        if ch == '\\' {
            string_escaped.push_str("\\\\");
        } else {
            string_escaped.push(ch);
        }
    }
    Ok(format!("\"{string_escaped}\""))
}

pub fn render_linux_desktop_entry(exe_path: &Path) -> Result<String, String> {
    let quoted_exe = escape_desktop_exec_arg(exe_path)?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Mandrake (Myth II URL Handler)\n\
         Comment=Open mandrake:// multiplayer invite links\n\
         Exec={quoted_exe} --open-url %u\n\
         Terminal=false\n\
         NoDisplay=true\n\
         StartupNotify=true\n\
         MimeType=x-scheme-handler/{MANDRAKE_URI_SCHEME};\n"
    ))
}

pub fn format_windows_open_command(exe_path: &Path) -> Result<String, String> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| "Mandrake executable path is not valid UTF-8".to_owned())?;
    if raw.is_empty() {
        return Err("Mandrake executable path is empty".to_owned());
    }
    if raw.contains('"') || raw.chars().any(char::is_control) {
        return Err("Mandrake executable path contains unsafe characters".to_owned());
    }
    Ok(format!("\"{raw}\" --open-url \"%1\""))
}

pub fn render_macos_plist_url_types() -> &'static str {
    "<key>CFBundleURLTypes</key>\n\
<array>\n\
  <dict>\n\
    <key>CFBundleURLName</key>\n\
    <string>Mandrake Invite Link</string>\n\
    <key>CFBundleURLSchemes</key>\n\
    <array>\n\
      <string>mandrake</string>\n\
    </array>\n\
  </dict>\n\
</array>"
}

pub fn register_linux_uri_scheme_at(
    exe_path: &Path,
    desktop_path: &Path,
    run_xdg_mime: bool,
) -> Result<String, String> {
    let contents = render_linux_desktop_entry(exe_path)?;
    mandrake_common::desktop::write_replacing(desktop_path, contents.as_bytes())
        .map_err(|e| format!("Failed to write {}: {e}", desktop_path.display()))?;
    if run_xdg_mime {
        let mime_type = format!("x-scheme-handler/{MANDRAKE_URI_SCHEME}");
        let status = std::process::Command::new("xdg-mime")
            .args(["default", DESKTOP_ENTRY_FILENAME, &mime_type])
            .status()
            .map_err(|e| {
                format!(
                    "Wrote {}, but failed to run xdg-mime: {e}",
                    desktop_path.display()
                )
            })?;
        if !status.success() {
            return Err(format!(
                "Wrote {}, but xdg-mime exited with status {status}",
                desktop_path.display()
            ));
        }
        if let Some(parent) = desktop_path.parent() {
            let _ = std::process::Command::new("update-desktop-database")
                .arg(parent)
                .status();
        }
    }
    Ok(format!(
        "Registered mandrake:// handler at {}",
        desktop_path.display()
    ))
}

pub fn inspect_linux_registration_at(
    desktop_path: &Path,
    query_xdg_mime: bool,
) -> UriRegistrationStatus {
    let has_file = desktop_path.is_file();
    let mime_default = if query_xdg_mime {
        let mime_type = format!("x-scheme-handler/{MANDRAKE_URI_SCHEME}");
        std::process::Command::new("xdg-mime")
            .args(["query", "default", &mime_type])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    } else {
        None
    };

    if has_file && (!query_xdg_mime || mime_default.as_deref() == Some(DESKTOP_ENTRY_FILENAME)) {
        return UriRegistrationStatus {
            state: UriRegistrationState::Registered,
            summary: "Registered".to_owned(),
            detail: desktop_path.display().to_string(),
        };
    }
    if has_file {
        let current = mime_default.unwrap_or_else(|| "none".to_owned());
        return UriRegistrationStatus {
            state: UriRegistrationState::NotRegistered,
            summary: format!("Desktop entry exists, default handler is {current}"),
            detail: desktop_path.display().to_string(),
        };
    }
    UriRegistrationStatus {
        state: UriRegistrationState::NotRegistered,
        summary: "Not registered".to_owned(),
        detail: desktop_path.display().to_string(),
    }
}

pub fn macos_bundle_info_plist(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return Some(contents_dir.join("Info.plist"));
    }
    None
}

pub fn inspect_macos_plist_text(plist_text: &str) -> bool {
    plist_text.contains("CFBundleURLTypes")
        && plist_text.contains("CFBundleURLSchemes")
        && plist_text.contains("<string>mandrake</string>")
}

pub fn macos_uri_registration_status(mandrake_bin: &Path) -> UriRegistrationStatus {
    if let Some(plist) = macos_bundle_info_plist(mandrake_bin) {
        if let Ok(text) = std::fs::read_to_string(&plist)
            && inspect_macos_plist_text(&text)
        {
            return UriRegistrationStatus {
                state: UriRegistrationState::ManualSetupRequired,
                summary: "Bundle Info.plist declares mandrake://, but Apple Event URL dispatch is not active (use --open-url)".to_owned(),
                detail: plist.display().to_string(),
            };
        }
        return UriRegistrationStatus {
            state: UriRegistrationState::ManualSetupRequired,
            summary: "Missing CFBundleURLTypes in bundle Info.plist (use --open-url)".to_owned(),
            detail: plist.display().to_string(),
        };
    }
    UriRegistrationStatus {
        state: UriRegistrationState::ManualSetupRequired,
        summary: "macOS URL dispatch is not registered; use `mandrake --open-url <url>`".to_owned(),
        detail: mandrake_bin.display().to_string(),
    }
}

pub fn inspect_mandrake_uri_scheme(mandrake_bin: &Path) -> UriRegistrationStatus {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = mandrake_bin;
        let Some(desktop_path) = current_linux_desktop_entry_path() else {
            return UriRegistrationStatus {
                state: UriRegistrationState::NotRegistered,
                summary: "Unavailable (HOME / XDG_DATA_HOME unset)".to_owned(),
                detail: String::new(),
            };
        };
        inspect_linux_registration_at(&desktop_path, true)
    }

    #[cfg(target_os = "windows")]
    {
        let _ = mandrake_bin;
        inspect_windows_registration()
    }

    #[cfg(target_os = "macos")]
    {
        macos_uri_registration_status(mandrake_bin)
    }
}

pub fn register_mandrake_uri_scheme(mandrake_bin: &Path) -> Result<String, String> {
    if cfg!(test) {
        return Ok("Registered mandrake:// (test mode)".to_owned());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let desktop_path = current_linux_desktop_entry_path().ok_or_else(|| {
            "Cannot locate ~/.local/share/applications (both XDG_DATA_HOME and HOME are unset)"
                .to_owned()
        })?;
        register_linux_uri_scheme_at(mandrake_bin, &desktop_path, true)
    }

    #[cfg(target_os = "windows")]
    {
        register_windows_uri_scheme(mandrake_bin)
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(plist) = macos_bundle_info_plist(mandrake_bin)
            && let Ok(text) = std::fs::read_to_string(&plist)
            && inspect_macos_plist_text(&text)
        {
            let _ = std::process::Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
                .args(["-f"])
                .arg(plist.parent().and_then(|p| p.parent()).unwrap_or(mandrake_bin))
                .status();
            return Ok(format!("Refreshed LaunchServices for {}", plist.display()));
        }
        Err(format!(
            "macOS registers URL schemes via the .app bundle's Info.plist. Add the CFBundleURLTypes entry below to Info.plist:\n{}",
            render_macos_plist_url_types()
        ))
    }
}

#[cfg(target_os = "windows")]
fn register_windows_uri_scheme(exe_path: &Path) -> Result<String, String> {
    let command = format_windows_open_command(exe_path)?;
    let root_key = format!("HKCU\\Software\\Classes\\{MANDRAKE_URI_SCHEME}");
    let cmd_key = format!("{root_key}\\shell\\open\\command");
    let run_reg = |args: &[&str]| -> Result<(), String> {
        let out = std::process::Command::new("reg.exe")
            .args(args)
            .output()
            .map_err(|e| format!("Failed to launch reg.exe: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "reg.exe failed ({}): {}",
                out.status,
                stderr.trim()
            ));
        }
        Ok(())
    };
    run_reg(&[
        "add",
        &root_key,
        "/ve",
        "/t",
        "REG_SZ",
        "/d",
        "URL:Mandrake Protocol",
        "/f",
    ])?;
    run_reg(&[
        "add",
        &root_key,
        "/v",
        "URL Protocol",
        "/t",
        "REG_SZ",
        "/d",
        "",
        "/f",
    ])?;
    run_reg(&["add", &cmd_key, "/ve", "/t", "REG_SZ", "/d", &command, "/f"])?;
    Ok(format!(
        "Registered {root_key} for per-user mandrake:// links"
    ))
}

#[cfg(target_os = "windows")]
fn inspect_windows_registration() -> UriRegistrationStatus {
    let cmd_key = format!("HKCU\\Software\\Classes\\{MANDRAKE_URI_SCHEME}\\shell\\open\\command");
    let out = std::process::Command::new("reg.exe")
        .args(["query", &cmd_key, "/ve"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let registered = stdout.contains("--open-url");
            UriRegistrationStatus {
                state: if registered {
                    UriRegistrationState::Registered
                } else {
                    UriRegistrationState::NotRegistered
                },
                summary: if registered {
                    "Registered in HKCU\\Software\\Classes\\mandrake".to_owned()
                } else {
                    "Registry key present without --open-url".to_owned()
                },
                detail: cmd_key,
            }
        }
        _ => UriRegistrationStatus {
            state: UriRegistrationState::NotRegistered,
            summary: "Not registered".to_owned(),
            detail: cmd_key,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_formatting_and_escaping_handles_spaces_quotes_and_special_chars() {
        let path = Path::new("/opt/Mandrake \"Beta\"/$HOME/mandrake%20bin");
        let entry = render_linux_desktop_entry(path).unwrap();
        assert!(entry.contains("[Desktop Entry]\n"));
        assert!(entry.contains("MimeType=x-scheme-handler/mandrake;\n"));
        assert!(entry.contains(
            "Exec=\"/opt/Mandrake \\\\\"Beta\\\\\"/\\\\$HOME/mandrake%%20bin\" --open-url %u\n"
        ));

        assert!(render_linux_desktop_entry(Path::new("/bad\npath/mandrake")).is_err());
        assert!(render_linux_desktop_entry(Path::new("")).is_err());
    }

    #[test]
    fn linux_registration_writes_desktop_file_atomically_and_inspects_status() {
        let dir = std::env::temp_dir().join(format!("mandrake-uri-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let desktop = linux_desktop_entry_path(Some(&dir), None).unwrap();
        assert_eq!(
            desktop,
            dir.join("applications").join(DESKTOP_ENTRY_FILENAME)
        );
        assert_eq!(
            inspect_linux_registration_at(&desktop, false).state,
            UriRegistrationState::NotRegistered
        );

        let exe = Path::new("/usr/local/bin/mandrake");
        register_linux_uri_scheme_at(exe, &desktop, false).unwrap();
        let written = std::fs::read_to_string(&desktop).unwrap();
        assert!(written.contains("Exec=\"/usr/local/bin/mandrake\" --open-url %u"));
        assert_eq!(
            inspect_linux_registration_at(&desktop, false).state,
            UriRegistrationState::Registered
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_command_quoting_and_macos_plist_helpers_work() {
        let cmd = format_windows_open_command(Path::new(r"C:\Program Files\Mandrake\mandrake.exe"))
            .unwrap();
        assert_eq!(
            cmd,
            r#""C:\Program Files\Mandrake\mandrake.exe" --open-url "%1""#
        );
        assert!(format_windows_open_command(Path::new("C:\\bad\"path\\m.exe")).is_err());
        assert!(format_windows_open_command(Path::new("C:\\bad\npath\\m.exe")).is_err());

        let plist = Path::new("/Applications/Mandrake.app/Contents/MacOS/mandrake");
        assert_eq!(
            macos_bundle_info_plist(plist),
            Some(PathBuf::from(
                "/Applications/Mandrake.app/Contents/Info.plist"
            ))
        );
        assert_eq!(
            macos_bundle_info_plist(Path::new("/usr/local/bin/mandrake")),
            None
        );

        let snippet = render_macos_plist_url_types();
        assert!(inspect_macos_plist_text(snippet));
        assert!(!inspect_macos_plist_text("<key>CFBundleName</key>"));
    }

    fn unescape_desktop_exec_first_arg(exec_value: &str) -> String {
        let mut string_unescaped = String::new();
        let mut chars = exec_value.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('s') => string_unescaped.push(' '),
                    Some('n') => string_unescaped.push('\n'),
                    Some('t') => string_unescaped.push('\t'),
                    Some('r') => string_unescaped.push('\r'),
                    Some('\\') => string_unescaped.push('\\'),
                    Some(other) => {
                        string_unescaped.push('\\');
                        string_unescaped.push(other);
                    }
                    None => string_unescaped.push('\\'),
                }
            } else {
                string_unescaped.push(ch);
            }
        }

        let mut c = string_unescaped.trim_start().chars().peekable();
        assert_eq!(c.next(), Some('"'));
        let mut arg0 = String::new();
        while let Some(ch) = c.next() {
            match ch {
                '"' => break,
                '\\' => {
                    if let Some(escaped) = c.next() {
                        arg0.push(escaped);
                    }
                }
                '%' => {
                    if c.peek() == Some(&'%') {
                        let _ = c.next();
                        arg0.push('%');
                    }
                }
                other => arg0.push(other),
            }
        }
        arg0
    }

    #[test]
    fn two_pass_desktop_exec_escaping_roundtrips_and_macos_never_claims_registered() {
        for raw_path in [
            "/opt/Mandrake \"Beta\"/$HOME/mandrake%20bin",
            r"/opt/games\dir/mandrake `nightly`/bin$1%u",
        ] {
            let entry = render_linux_desktop_entry(Path::new(raw_path)).unwrap();
            let exec_line = entry
                .lines()
                .find_map(|l| l.strip_prefix("Exec="))
                .expect("Exec= line");
            assert_eq!(unescape_desktop_exec_first_arg(exec_line), raw_path);
        }

        let dir =
            std::env::temp_dir().join(format!("mandrake-macos-uri-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let macos_bin = dir.join("Mandrake.app/Contents/MacOS/mandrake");
        std::fs::create_dir_all(macos_bin.parent().unwrap()).unwrap();
        std::fs::write(&macos_bin, b"bin").unwrap();
        let plist_path = dir.join("Mandrake.app/Contents/Info.plist");
        std::fs::write(
            &plist_path,
            format!(
                "<plist><dict>{}</dict></plist>",
                render_macos_plist_url_types()
            ),
        )
        .unwrap();

        let status = macos_uri_registration_status(&macos_bin);
        assert_eq!(status.state, UriRegistrationState::ManualSetupRequired);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
