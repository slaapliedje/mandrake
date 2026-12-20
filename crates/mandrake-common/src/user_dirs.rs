use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use crate::legacy_config::{APP_DIR, LEGACY_APP_DIR};

pub const DEFAULT_CONF_NAME: &str = "mandrake.toml";
pub const WEB_CONFIG_BASE: &str = "/config";

pub fn config_base_from(env: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<PathBuf> {
    env("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env("HOME")
                .filter(|h| !(windows && h.is_empty()))
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .or_else(|| {
            windows
                .then(|| env("APPDATA"))
                .flatten()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

pub fn config_dir_from(env: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<PathBuf> {
    Some(config_base_from(env, windows)?.join(APP_DIR))
}

pub fn home_dir_from(env: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<PathBuf> {
    pictures_home_from(env, windows).map(PathBuf::from)
}

pub fn pictures_home_from(
    env: impl Fn(&str) -> Option<OsString>,
    windows: bool,
) -> Option<OsString> {
    let set = |name: &str| env(name).filter(|v| !v.is_empty());
    set("HOME").or_else(|| windows.then(|| set("USERPROFILE")).flatten())
}

pub fn cache_base_from(env: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<PathBuf> {
    let set = |name: &str| env(name).filter(|v| !v.is_empty());
    set("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .or_else(|| {
            windows
                .then(|| {
                    set("LOCALAPPDATA").map(PathBuf::from).or_else(|| {
                        set("USERPROFILE").map(|u| PathBuf::from(u).join("AppData").join("Local"))
                    })
                })
                .flatten()
        })
}

pub fn expand_path_value(value: &str, base_dir: Option<&Path>, home: Option<&Path>) -> PathBuf {
    if let (Some(rest), Some(home)) = (value.strip_prefix("~/"), home) {
        return home.join(rest);
    }
    let path = PathBuf::from(value);
    match base_dir {
        Some(dir) if path.is_relative() => dir.join(path),
        _ => path,
    }
}

fn real_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

pub fn os_config_base() -> Option<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        return Some(PathBuf::from(WEB_CONFIG_BASE));
    }
    config_base_from(real_env, cfg!(windows))
}

pub fn home_dir() -> Option<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    home_dir_from(real_env, cfg!(windows))
}

pub fn pictures_home() -> Option<String> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    pictures_home_from(real_env, cfg!(windows)).and_then(|h| h.into_string().ok())
}

pub fn cache_base() -> Option<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    cache_base_from(real_env, cfg!(windows))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn migrate_legacy_config_once(base: &Path) -> Option<crate::legacy_config::MigrationReport> {
    static MIGRATED: std::sync::Once = std::sync::Once::new();
    let mut report = None;
    MIGRATED.call_once(|| {
        report = Some(crate::legacy_config::migrate_legacy_config_in(base));
    });
    report
}

#[cfg(not(target_arch = "wasm32"))]
pub fn dir_is_writable(dir: &Path) -> bool {
    static WRITE_CHECK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = WRITE_CHECK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let check_file = dir.join(format!(
        ".mandrake-write-check-{}-{seq}",
        std::process::id()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&check_file)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&check_file);
            true
        }
        Err(_) => false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_portable_or_os_config_dir_with(
    portable_dir: Option<PathBuf>,
    os_dir: Option<PathBuf>,
    allow_portable: bool,
) -> Option<PathBuf> {
    if allow_portable && let Some(dir) = portable_dir {
        let portable = dir.join(DEFAULT_CONF_NAME);
        if portable.is_file() || dir_is_writable(&dir) {
            return Some(dir);
        }
    }
    os_dir
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_portable_or_os_config_dir(
    os_dir: Option<PathBuf>,
    allow_portable: bool,
) -> Option<PathBuf> {
    resolve_portable_or_os_config_dir_with(
        crate::data_dirs::portable_exe_dir(),
        os_dir,
        allow_portable,
    )
}

pub fn config_dir_from_conf_path(conf_path: &Path) -> Option<PathBuf> {
    let parent = conf_path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let is_launcher_shipped = parent.file_name().and_then(|n| n.to_str()) == Some("shipped")
        && conf_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("mandrake.") && n.ends_with(".toml"));
    if is_launcher_shipped {
        parent
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    } else {
        Some(parent.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn config_base_order_per_os() {
        let all = [
            ("XDG_CONFIG_HOME", "/x"),
            ("HOME", "/h"),
            ("APPDATA", r"C:\Users\u\AppData\Roaming"),
        ];
        for windows in [false, true] {
            assert_eq!(
                config_base_from(env(&all), windows),
                Some(PathBuf::from("/x"))
            );
            let no_xdg = [("XDG_CONFIG_HOME", ""), all[1], all[2]];
            assert_eq!(
                config_base_from(env(&no_xdg), windows),
                Some(PathBuf::from("/h/.config"))
            );
            assert_eq!(config_base_from(env(&[]), windows), None);
        }
        let appdata_only = [all[2]];
        assert_eq!(config_base_from(env(&appdata_only), false), None);
        assert_eq!(
            config_base_from(env(&appdata_only), true),
            Some(PathBuf::from(r"C:\Users\u\AppData\Roaming"))
        );
        assert_eq!(config_base_from(env(&[("APPDATA", "")]), true), None);

        let empty_home = [("HOME", ""), all[2]];
        assert_eq!(
            config_base_from(env(&empty_home), false),
            Some(PathBuf::from(".config"))
        );
        assert_eq!(
            config_base_from(env(&empty_home), true),
            Some(PathBuf::from(r"C:\Users\u\AppData\Roaming"))
        );
        assert_eq!(
            config_dir_from(env(&[("XDG_CONFIG_HOME", "/x")]), false),
            Some(PathBuf::from("/x/mandrake"))
        );
        assert_eq!(
            config_dir_from(env(&[("HOME", "/h")]), false),
            Some(PathBuf::from("/h/.config/mandrake"))
        );
        assert_eq!(
            config_dir_from(env(&appdata_only), true),
            Some(PathBuf::from(r"C:\Users\u\AppData\Roaming").join("mandrake"))
        );
    }

    #[test]
    fn cache_base_order_per_os() {
        let cache = |vars: &[(&str, &str)], windows: bool| cache_base_from(env(vars), windows);
        assert_eq!(
            cache(&[("XDG_CACHE_HOME", "/c"), ("HOME", "/h")], false),
            Some(PathBuf::from("/c"))
        );
        assert_eq!(
            cache(&[("XDG_CACHE_HOME", ""), ("HOME", "/h")], false),
            Some(PathBuf::from("/h/.cache"))
        );
        assert_eq!(cache(&[("XDG_CACHE_HOME", "")], false), None);
        assert_eq!(
            cache(&[("LOCALAPPDATA", r"C:\Users\u\AppData\Local")], false),
            None
        );
        assert_eq!(
            cache(&[("LOCALAPPDATA", r"C:\Users\u\AppData\Local")], true),
            Some(PathBuf::from(r"C:\Users\u\AppData\Local"))
        );
        assert_eq!(
            cache(&[("USERPROFILE", r"C:\Users\u")], true),
            Some(PathBuf::from(r"C:\Users\u").join("AppData").join("Local"))
        );
    }

    #[test]
    fn portable_dir_wins_over_os_config_dir_when_writable() {
        let base = std::env::temp_dir().join(format!(
            "mandrake-common-portable-dir-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let portable = base.join("portable");
        let missing_portable = base.join("nonexistent");
        let os_dir = base.join("os_config");
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::create_dir_all(&os_dir).unwrap();

        assert_eq!(
            resolve_portable_or_os_config_dir_with(
                Some(portable.clone()),
                Some(os_dir.clone()),
                true,
            ),
            Some(portable.clone())
        );
        assert_eq!(
            resolve_portable_or_os_config_dir_with(
                Some(portable.clone()),
                Some(os_dir.clone()),
                false,
            ),
            Some(os_dir.clone())
        );
        assert_eq!(
            resolve_portable_or_os_config_dir_with(
                Some(missing_portable),
                Some(os_dir.clone()),
                true,
            ),
            Some(os_dir)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn config_dir_from_conf_path_unwraps_launcher_shipped_presets() {
        assert_eq!(
            config_dir_from_conf_path(Path::new("/portable/mandrake.toml")),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            config_dir_from_conf_path(Path::new("/portable/mandrake.custom.toml")),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            config_dir_from_conf_path(Path::new("/portable/shipped/mandrake.modernretro.toml")),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(
            config_dir_from_conf_path(Path::new("/portable/shipped/mandrake.original.toml")),
            Some(PathBuf::from("/portable"))
        );
        assert_eq!(config_dir_from_conf_path(Path::new("mandrake.toml")), None);
    }
}
