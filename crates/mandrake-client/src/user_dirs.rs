use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::OnceLock;

#[cfg(not(target_arch = "wasm32"))]
pub use mandrake_common::user_dirs::LEGACY_APP_DIR;
#[cfg(test)]
pub use mandrake_common::user_dirs::config_dir_from;
pub use mandrake_common::user_dirs::{
    APP_DIR, WEB_CONFIG_BASE, cache_base, pictures_home, pictures_home_from,
};

pub const TEST_CONFIG_BASE: &str = "mandrake-client-test-config";

#[cfg(not(target_arch = "wasm32"))]
static CONF_CONFIG_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn extract_conf_arg(raw_args: &[OsString]) -> Option<PathBuf> {
    let mut iter = raw_args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "--conf" {
            return iter.next().filter(|v| !v.is_empty()).map(PathBuf::from);
        }
        if let Some(value) = arg.to_str().and_then(|s| s.strip_prefix("--conf="))
            && !value.is_empty()
        {
            return Some(PathBuf::from(value));
        }
    }
    None
}

pub fn init_from_conf(conf_path: &Path) {
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test)
        && let Some(dir) = mandrake_common::user_dirs::config_dir_from_conf_path(conf_path)
    {
        let _ = CONF_CONFIG_DIR.set(dir);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = conf_path;
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_config_dir_with(
    conf_path: Option<&Path>,
    portable_dir: Option<PathBuf>,
    os_config_dir: Option<PathBuf>,
    allow_portable: bool,
) -> Option<PathBuf> {
    if let Some(dir) = conf_path.and_then(mandrake_common::user_dirs::config_dir_from_conf_path) {
        return Some(dir);
    }
    mandrake_common::user_dirs::resolve_portable_or_os_config_dir_with(
        portable_dir,
        os_config_dir,
        allow_portable,
    )
}

pub fn config_base() -> Option<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        return Some(PathBuf::from(WEB_CONFIG_BASE));
    }
    if cfg!(test) {
        return Some(
            std::env::temp_dir().join(format!("{TEST_CONFIG_BASE}-{}", std::process::id())),
        );
    }
    mandrake_common::user_dirs::os_config_base()
}

pub fn config_file(name: &str) -> Option<PathBuf> {
    Some(config_dir()?.join(name))
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_legacy_config_migrated(base: &Path) {
    if let Some(report) = mandrake_common::user_dirs::migrate_legacy_config_once(base) {
        if report.files_copied > 0 {
            tracing::info!(
                "Migrated {} file(s) from legacy '{}' folder to '{}'",
                report.files_copied,
                LEGACY_APP_DIR,
                APP_DIR,
            );
        }
        if report.errors > 0 {
            tracing::warn!(
                "Legacy config migration had {} error(s); remaining files will be retried on next launch",
                report.errors,
            );
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(config_base()?.join(APP_DIR))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if cfg!(test) {
            return Some(config_base()?.join(APP_DIR));
        }
        if let Some(dir) = CONF_CONFIG_DIR.get() {
            return Some(dir.clone());
        }
        let os_base = config_base();
        let os_dir = os_base.as_ref().map(|b| b.join(APP_DIR));
        let resolved = resolve_config_dir_with(
            None,
            mandrake_common::data_dirs::portable_exe_dir(),
            os_dir.clone(),
            true,
        );
        if let (Some(base), Some(os_dir_path)) = (&os_base, &os_dir)
            && resolved.as_ref() == Some(os_dir_path)
        {
            ensure_legacy_config_migrated(base);
        }
        resolved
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

    fn os_args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn extract_conf_arg_supports_separate_equals_and_end_of_flags() {
        assert_eq!(
            extract_conf_arg(&os_args(&[
                "mandrake",
                "--game",
                "tfl",
                "--conf",
                "/portable/mandrake.Custom 2.toml",
            ])),
            Some(PathBuf::from("/portable/mandrake.Custom 2.toml"))
        );
        assert_eq!(
            extract_conf_arg(&os_args(&[
                "mandrake",
                "--conf=/portable/shipped/mandrake.modernretro.toml",
            ])),
            Some(PathBuf::from("/portable/shipped/mandrake.modernretro.toml"))
        );
        assert_eq!(
            extract_conf_arg(&os_args(&[
                "mandrake",
                "--",
                "--conf",
                "/ignored/mandrake.toml",
            ])),
            None
        );
        assert_eq!(
            extract_conf_arg(&os_args(&[
                "mandrake",
                "--",
                "--conf=/ignored/mandrake.toml",
            ])),
            None
        );
        assert_eq!(extract_conf_arg(&os_args(&["mandrake", "--conf"])), None);
        assert_eq!(
            extract_conf_arg(&os_args(&["mandrake", "--conf", ""])),
            None
        );
        assert_eq!(extract_conf_arg(&os_args(&["mandrake", "--conf="])), None);
        assert_eq!(
            extract_conf_arg(&os_args(&["mandrake", "--game", "tfl"])),
            None
        );
    }

    #[test]
    fn resolve_config_dir_with_prefers_conf_then_portable_then_os() {
        let root = std::env::temp_dir().join(format!(
            "mandrake-client-resolve-config-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let conf_dir = root.join("from-conf");
        let portable_dir = root.join("portable");
        let missing_portable = root.join("missing-portable");
        let os_dir = root.join("os-config").join(APP_DIR);
        std::fs::create_dir_all(conf_dir.join("shipped")).unwrap();
        std::fs::create_dir_all(&portable_dir).unwrap();
        std::fs::create_dir_all(&os_dir).unwrap();

        let custom_conf = conf_dir.join("mandrake.Custom 2.toml");
        assert_eq!(
            resolve_config_dir_with(
                Some(&custom_conf),
                Some(portable_dir.clone()),
                Some(os_dir.clone()),
                true,
            ),
            Some(conf_dir.clone())
        );

        let shipped_conf = conf_dir.join("shipped").join("mandrake.modernretro.toml");
        assert_eq!(
            resolve_config_dir_with(
                Some(&shipped_conf),
                Some(portable_dir.clone()),
                Some(os_dir.clone()),
                true,
            ),
            Some(conf_dir)
        );

        assert_eq!(
            resolve_config_dir_with(
                Some(Path::new("mandrake.toml")),
                Some(portable_dir.clone()),
                Some(os_dir.clone()),
                true,
            ),
            Some(portable_dir.clone())
        );

        assert_eq!(
            resolve_config_dir_with(None, Some(portable_dir.clone()), Some(os_dir.clone()), true),
            Some(portable_dir.clone())
        );

        assert_eq!(
            resolve_config_dir_with(None, Some(portable_dir), Some(os_dir.clone()), false),
            Some(os_dir.clone())
        );

        assert_eq!(
            resolve_config_dir_with(None, Some(missing_portable), Some(os_dir.clone()), true),
            Some(os_dir)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tests_config_folder_is_its_own() {
        let dir = config_dir().unwrap();
        assert!(dir.starts_with(std::env::temp_dir()), "{}", dir.display());
        assert!(
            dir.parent()
                .and_then(|b| b.file_name())
                .is_some_and(|n| n.to_string_lossy().starts_with(TEST_CONFIG_BASE)),
            "{}",
            dir.display()
        );
        let real = config_dir_from(|name| std::env::var_os(name), cfg!(windows));
        assert_ne!(Some(dir), real);
    }

    #[test]
    fn legacy_config_dir_migrates_into_current_config_dir() {
        let base = std::env::temp_dir().join(format!(
            "mandrake-client-legacy-upgrade-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join(LEGACY_APP_DIR);
        std::fs::create_dir_all(legacy.join("m3-saves")).unwrap();
        std::fs::create_dir_all(legacy.join("m3-recordings")).unwrap();
        std::fs::create_dir_all(legacy.join("tfl").join("SAVE")).unwrap();
        std::fs::create_dir_all(legacy.join("tfl").join("RECO")).unwrap();
        std::fs::write(legacy.join("m3-saves").join("Save A"), b"m3save").unwrap();
        std::fs::write(legacy.join("m3-recordings").join("Film A"), b"m3film").unwrap();
        std::fs::write(legacy.join("m3-progress.txt"), b"version 1\n").unwrap();
        std::fs::write(legacy.join("tfl").join("SAVE").join("Tfl A"), b"tflsave").unwrap();
        std::fs::write(legacy.join("tfl").join("RECO").join("Tfl Film"), b"tflfilm").unwrap();
        std::fs::write(legacy.join("tfl-progress.txt"), b"version 1\n").unwrap();
        std::fs::write(legacy.join("progress.txt"), b"version 1\n").unwrap();

        let report = mandrake_common::legacy_config::migrate_legacy_config_in(&base);
        assert_eq!(report.errors, 0);
        assert_eq!(report.files_copied, 7);

        let base_str = base.to_string_lossy().into_owned();
        let dir = config_dir_from(env(&[("APPDATA", &base_str)]), true).unwrap();
        assert_eq!(dir, base.join(APP_DIR));
        assert!(dir.join("m3-saves").join("Save A").is_file());
        assert!(dir.join("m3-recordings").join("Film A").is_file());
        assert!(dir.join("m3-progress.txt").is_file());
        assert!(dir.join("tfl").join("SAVE").join("Tfl A").is_file());
        assert!(dir.join("tfl").join("RECO").join("Tfl Film").is_file());
        assert!(dir.join("tfl-progress.txt").is_file());
        assert!(dir.join("progress.txt").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }
}
