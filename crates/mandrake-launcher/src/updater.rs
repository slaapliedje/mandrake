use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
pub use mandrake_common::report::{Sha256, hex_encode, sha256_hex};

use crate::zip_extract::{ZipArchiveReader, ZipLimits};

pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/bbeazley/mandrake/releases/latest";
pub const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/bbeazley/mandrake/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_RELEASE_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

const TAR_BLOCK_SIZE: usize = 512;
const MAX_TAR_ENTRIES: usize = 512;
const MAX_TAR_HEADERS: usize = MAX_TAR_ENTRIES * 2;
const MAX_TAR_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TAR_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_META_BYTES: u64 = 64 * 1024;

const ALLOWED_GITHUB_DOWNLOAD_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

const STAGE_DIR_PREFIX: &str = ".mandrake-update-stage-";
const TEMP_FILE_PREFIX: &str = ".mandrake-update-";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v
            .split_once('+')
            .map_or(without_v, |(before, _)| before);
        let (core, prerelease) = match without_build.split_once('-') {
            Some((c, pre)) => {
                if pre.is_empty() {
                    return None;
                }
                (c, Some(pre.to_owned()))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major_s = parts.next()?;
        let minor_s = parts.next()?;
        let patch_s = parts.next().unwrap_or("0");
        if parts.next().is_some() {
            return None;
        }
        if major_s.is_empty()
            || minor_s.is_empty()
            || patch_s.is_empty()
            || !major_s.bytes().all(|b| b.is_ascii_digit())
            || !minor_s.bytes().all(|b| b.is_ascii_digit())
            || !patch_s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }

        Some(Self {
            major: major_s.parse().ok()?,
            minor: minor_s.parse().ok()?,
            patch: patch_s.parse().ok()?,
            prerelease,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.prerelease {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ap), Some(bp)) => {
                let ord = match (ap.parse::<u64>(), bp.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => ap.cmp(bp),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub fn is_newer_version(current: &str, candidate: &str) -> Option<bool> {
    let curr = SemVer::parse(current)?;
    let cand = SemVer::parse(candidate)?;
    Some(cand > curr)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    TarGz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseTarget {
    pub os: &'static str,
    pub arch: &'static str,
}

impl ReleaseTarget {
    pub const fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }

    pub fn expected_asset_name(&self, tag: &str) -> Option<(String, ArchiveFormat)> {
        match (self.os, self.arch) {
            ("windows", "x86_64") => Some((
                format!("mandrake-{tag}-windows-x86_64.zip"),
                ArchiveFormat::Zip,
            )),
            ("windows", "aarch64") => Some((
                format!("mandrake-{tag}-windows-arm64.zip"),
                ArchiveFormat::Zip,
            )),
            ("macos", "aarch64") => Some((
                format!("mandrake-{tag}-macos-arm64.zip"),
                ArchiveFormat::Zip,
            )),
            ("macos", "x86_64") => Some((
                format!("mandrake-{tag}-macos-x86_64.zip"),
                ArchiveFormat::Zip,
            )),
            ("linux", "x86_64") => Some((
                format!("mandrake-{tag}-linux-x86_64.tar.gz"),
                ArchiveFormat::TarGz,
            )),
            ("linux", "aarch64") => Some((
                format!("mandrake-{tag}-linux-arm64.tar.gz"),
                ArchiveFormat::TarGz,
            )),
            _ => None,
        }
    }

    pub fn display_name(&self) -> String {
        let arch_label = match self.arch {
            "aarch64" => "arm64",
            other => other,
        };
        format!("{}-{arch_label}", self.os)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: SemVer,
    pub html_url: String,
    pub body: String,
    pub asset: Option<ReleaseAsset>,
    pub archive_format: Option<ArchiveFormat>,
    pub checksums_asset: Option<ReleaseAsset>,
}

fn parse_clean_uri(raw: &str) -> Option<(String, String)> {
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let uri: ureq::http::Uri = raw.parse().ok()?;
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host();
    if host.is_empty() {
        return None;
    }
    Some((scheme, host.to_ascii_lowercase()))
}

pub(crate) fn is_loopback_http_url(raw: &str) -> bool {
    let Some((scheme, host)) = parse_clean_uri(raw) else {
        return false;
    };
    scheme == "http" && matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

pub(crate) fn is_allowed_github_html_url(raw: &str) -> bool {
    let Some((scheme, host)) = parse_clean_uri(raw) else {
        return false;
    };
    if scheme == "https" {
        return host == "github.com";
    }
    #[cfg(test)]
    if is_loopback_http_url(raw) {
        return true;
    }
    false
}

pub(crate) fn is_allowed_github_download_url(raw: &str) -> bool {
    let Some((scheme, host)) = parse_clean_uri(raw) else {
        return false;
    };
    if scheme == "https" {
        return ALLOWED_GITHUB_DOWNLOAD_HOSTS.contains(&host.as_str());
    }
    #[cfg(test)]
    if is_loopback_http_url(raw) {
        return true;
    }
    false
}

pub fn parse_github_release(
    json_bytes: &[u8],
    target: ReleaseTarget,
) -> Result<ReleaseInfo, String> {
    let value: serde_json::Value = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;

    let tag_name = value
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release response is missing tag_name.".to_owned())?
        .to_owned();

    let version = SemVer::parse(&tag_name)
        .ok_or_else(|| format!("Latest GitHub release tag `{tag_name}` is not a valid version."))?;

    let html_url = value
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|url| is_allowed_github_html_url(url))
        .unwrap_or(GITHUB_RELEASES_PAGE_URL)
        .to_owned();

    let body = value
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();

    let expected = target.expected_asset_name(&tag_name);
    let mut matched_asset = None;
    let mut matched_format = None;
    let mut checksums_asset = None;

    if let Some(assets) = value.get("assets").and_then(serde_json::Value::as_array) {
        for item in assets {
            let Some(name) = item.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(download_url) = item
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|url| is_allowed_github_download_url(url))
            else {
                continue;
            };
            let size = item
                .get("size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);

            if let Some((expected_name, format)) = &expected
                && name == expected_name
            {
                matched_asset = Some(ReleaseAsset {
                    name: name.to_owned(),
                    download_url: download_url.to_owned(),
                    size,
                });
                matched_format = Some(*format);
            } else if name == "SHA256SUMS.txt" {
                checksums_asset = Some(ReleaseAsset {
                    name: name.to_owned(),
                    download_url: download_url.to_owned(),
                    size,
                });
            }
        }
    }

    Ok(ReleaseInfo {
        tag_name,
        version,
        html_url,
        body,
        asset: matched_asset,
        archive_format: matched_format,
        checksums_asset,
    })
}

pub fn lookup_sha256sum(text: &str, filename: &str) -> Option<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(ws_idx) = line.find(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        let digest = &line[..ws_idx];
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = line[ws_idx..].trim_start();
        let rest = rest.strip_prefix('*').unwrap_or(rest);
        let entry_name = rest.strip_prefix("./").unwrap_or(rest);
        if entry_name == filename {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

pub(crate) fn is_valid_sha256_hex(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn verify_sha256_hex(
    actual_hex: &str,
    expected_hex: &str,
    label: &str,
) -> Result<(), String> {
    let actual_norm = actual_hex.trim().to_ascii_lowercase();
    let expected_norm = expected_hex.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected_norm) {
        return Err(format!("Invalid SHA-256 digest for `{label}`."));
    }
    if actual_norm != expected_norm {
        return Err(format!(
            "SHA-256 checksum mismatch for `{label}` (expected {expected_norm}, got {actual_norm})."
        ));
    }
    Ok(())
}

pub fn verify_sha256_digest(
    actual_hex: &str,
    expected_hex: &str,
    asset_name: &str,
) -> Result<(), String> {
    let actual_norm = actual_hex.trim().to_ascii_lowercase();
    let expected_norm = expected_hex.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected_norm) {
        return Err(format!(
            "Invalid SHA-256 digest in SHA256SUMS.txt for `{asset_name}`."
        ));
    }
    if actual_norm != expected_norm {
        return Err(format!(
            "SHA-256 checksum mismatch for `{asset_name}` (expected {expected_norm}, got {actual_norm}). Update aborted."
        ));
    }
    Ok(())
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|e| format!("Failed to open {} for hashing: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed to read {} for hashing: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallLocation {
    pub install_root: PathBuf,
    pub launcher_exe: PathBuf,
    pub is_macos_bundle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallOutcome {
    pub launcher_exe: PathBuf,
    pub is_macos_bundle: bool,
    pub updated_files: Vec<String>,
}

pub fn looks_like_dev_build(exe_path: &Path) -> bool {
    let components: Vec<String> = exe_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();

    for (idx, comp) in components.iter().enumerate() {
        if comp == "target" {
            let next1 = components.get(idx + 1).map(String::as_str);
            let next2 = components.get(idx + 2).map(String::as_str);
            if matches!(next1, Some("debug" | "release" | "deps"))
                || matches!(next2, Some("debug" | "release" | "deps"))
            {
                return true;
            }
        }
    }

    for ancestor in exe_path.ancestors().skip(1) {
        if ancestor.file_name().is_some_and(|n| n == "target")
            && ancestor
                .parent()
                .is_some_and(|p| p.join("Cargo.toml").is_file())
        {
            return true;
        }
    }

    false
}

pub fn detect_install_location(
    current_exe: &Path,
    target_os: &str,
) -> Result<InstallLocation, String> {
    let exe_dir = current_exe.parent().ok_or_else(|| {
        format!(
            "Cannot determine install directory for executable `{}`.",
            current_exe.display()
        )
    })?;

    if target_os == "macos" {
        let macos_dir = exe_dir.file_name().and_then(|n| n.to_str());
        let contents_dir = exe_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str());
        let app_bundle = exe_dir.parent().and_then(Path::parent);
        let app_name = app_bundle
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str());
        let bundle_parent = app_bundle.and_then(Path::parent);

        if macos_dir == Some("MacOS")
            && contents_dir == Some("Contents")
            && app_name.is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
            && let Some(install_root) = bundle_parent
        {
            let install_root = install_root.to_path_buf();
            let launcher_exe = install_root
                .join("Mandrake.app")
                .join("Contents")
                .join("MacOS")
                .join("mandrake-launcher");
            return Ok(InstallLocation {
                install_root,
                launcher_exe,
                is_macos_bundle: true,
            });
        }
    }

    let launcher_name = if target_os == "windows" {
        "mandrake-launcher.exe"
    } else {
        "mandrake-launcher"
    };
    Ok(InstallLocation {
        install_root: exe_dir.to_path_buf(),
        launcher_exe: exe_dir.join(launcher_name),
        is_macos_bundle: false,
    })
}

pub fn check_install_writable(install_root: &Path) -> Result<(), String> {
    if !install_root.is_dir() {
        return Err(format!(
            "Install folder `{}` does not exist. Download the update manually from GitHub Releases.",
            install_root.display()
        ));
    }

    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let check_path = install_root.join(format!("{TEMP_FILE_PREFIX}write-check.{pid}.{seq}.tmp"));

    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&check_path)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&check_path);
            Ok(())
        }
        Err(err) => Err(format!(
            "Install folder `{}` is not writable ({err}). Move Mandrake to a user-writable folder or download the update manually from GitHub Releases.",
            install_root.display()
        )),
    }
}

pub fn check_can_self_update(
    current_exe: &Path,
    target_os: &str,
) -> Result<InstallLocation, String> {
    if looks_like_dev_build(current_exe) {
        return Err(
            "Self-update is disabled for Cargo development builds under target/. Download a release manually from GitHub Releases or rebuild from source."
                .to_owned(),
        );
    }

    let loc = detect_install_location(current_exe, target_os)?;
    if target_os == "macos" && !loc.is_macos_bundle {
        return Err(
            "Automatic updates on macOS require running from Mandrake.app. Download the latest release manually from GitHub Releases."
                .to_owned(),
        );
    }
    check_install_writable(&loc.install_root)?;
    Ok(loc)
}

pub fn check_can_self_update_current() -> Result<InstallLocation, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Cannot locate running mandrake-launcher executable: {e}"))?;
    check_can_self_update(&exe, std::env::consts::OS)
}

fn is_allowed_mandrake_tool_stem(stem: &str) -> bool {
    let Some(first) = stem.bytes().next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn is_safe_template_stem(stem: &str) -> bool {
    !stem.is_empty()
        && !stem.starts_with('.')
        && !stem.contains("..")
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_allowed_release_file(rel_name: &str) -> bool {
    if rel_name.is_empty()
        || rel_name.starts_with('.')
        || rel_name.contains('/')
        || rel_name.contains('\\')
    {
        return false;
    }
    if matches!(
        rel_name,
        "mandrake" | "mandrake.exe" | "mandrake.sh" | "README.txt" | "THIRD_PARTY_NOTICES.md"
    ) {
        return true;
    }
    if let Some(rest) = rel_name.strip_prefix("mandrake-") {
        let stem = rest.strip_suffix(".exe").unwrap_or(rest);
        if is_allowed_mandrake_tool_stem(stem) {
            return true;
        }
    }
    if let Some(stem) = rel_name
        .strip_suffix(".example.toml")
        .or_else(|| rel_name.strip_suffix(".original.toml"))
    {
        return is_safe_template_stem(stem);
    }
    if let Some(suffix) = rel_name.strip_prefix("LICENSE-") {
        return !suffix.is_empty()
            && !suffix.contains("..")
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    }
    false
}

pub fn is_allowed_macos_bundle(name: &str) -> bool {
    if name == "Mandrake.app" {
        return true;
    }
    let Some(rest) = name.strip_prefix("Mandrake ") else {
        return false;
    };
    let Some(inner) = rest.strip_suffix(".app") else {
        return false;
    };
    !inner.is_empty()
        && !inner.starts_with(' ')
        && !inner.ends_with(' ')
        && !inner.contains("..")
        && inner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'_'))
}

#[cfg(unix)]
fn is_executable_release_file(name: &str) -> bool {
    if matches!(name, "mandrake" | "mandrake.sh") {
        return true;
    }
    name.strip_prefix("mandrake-")
        .is_some_and(is_allowed_mandrake_tool_stem)
}

pub fn cleanup_stale_backups_in(install_root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(install_root) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        if let Some(base) = name.strip_suffix(".old") {
            if is_allowed_macos_bundle(base) && path.is_dir() {
                if fs::remove_dir_all(&path).is_ok() {
                    removed += 1;
                }
                continue;
            }
            if is_allowed_release_file(base) && path.is_file() {
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
                continue;
            }
        }

        if name.starts_with(STAGE_DIR_PREFIX) && path.is_dir() {
            if fs::remove_dir_all(&path).is_ok() {
                removed += 1;
            }
        } else if name.starts_with(TEMP_FILE_PREFIX)
            && name.ends_with(".tmp")
            && path.is_file()
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

pub fn cleanup_stale_backups_for_current_exe() {
    if cfg!(test) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if looks_like_dev_build(&exe) {
        return;
    }
    if let Ok(loc) = detect_install_location(&exe, std::env::consts::OS) {
        let _ = cleanup_stale_backups_in(&loc.install_root);
    }
}

fn build_metadata_agent(allow_loopback_http: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(10)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(20)))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build()
        .into()
}

fn build_download_agent(allow_loopback_http: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(10)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build()
        .into()
}

pub(crate) fn read_bounded_response(
    resp: &mut ureq::http::Response<ureq::Body>,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("Failed to read HTTP response: {e}"))?;
    if out.len() as u64 > max_bytes {
        return Err(format!(
            "Server response exceeded safety limit of {max_bytes} bytes."
        ));
    }
    Ok(out)
}

fn format_github_http_error(
    status: u16,
    headers: &ureq::http::HeaderMap,
    body: &[u8],
    context: &str,
) -> String {
    let api_msg = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });

    let rate_remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);

    match status {
        403 | 429
            if rate_remaining == Some("0")
                || api_msg
                    .as_deref()
                    .is_some_and(|m| m.to_ascii_lowercase().contains("rate limit")) =>
        {
            "GitHub API rate limit reached. Try again later or download the update manually from GitHub Releases."
                .to_owned()
        }
        404 => format!("No published release found ({context}, HTTP 404)."),
        _ => match api_msg {
            Some(msg) if !msg.is_empty() => format!("GitHub error during {context} (HTTP {status}): {msg}"),
            _ => format!("GitHub request failed during {context} (HTTP {status})."),
        },
    }
}

pub fn fetch_latest_release(target: ReleaseTarget) -> Result<ReleaseInfo, String> {
    let agent = build_metadata_agent(false);
    let mut resp = agent
        .get(GITHUB_RELEASES_API_URL)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| format!("Could not reach GitHub Releases: {e}"))?;

    let status = resp.status().as_u16();
    let body = read_bounded_response(&mut resp, MAX_RELEASE_JSON_BYTES)?;
    if status != 200 {
        return Err(format_github_http_error(
            status,
            resp.headers(),
            &body,
            "release check",
        ));
    }

    parse_github_release(&body, target)
}

pub fn fetch_checksums_text(url: &str) -> Result<String, String> {
    if !is_allowed_github_download_url(url) {
        return Err(format!(
            "Refused untrusted SHA256SUMS.txt download URL `{url}`."
        ));
    }
    let allow_loopback = cfg!(test) && is_loopback_http_url(url);
    let agent = build_metadata_agent(allow_loopback);
    let mut resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("Failed to download SHA256SUMS.txt: {e}"))?;
    let status = resp.status().as_u16();
    let body = read_bounded_response(&mut resp, MAX_CHECKSUMS_BYTES)?;
    if status != 200 {
        return Err(format_github_http_error(
            status,
            resp.headers(),
            &body,
            "SHA256SUMS.txt download",
        ));
    }
    String::from_utf8(body).map_err(|e| format!("SHA256SUMS.txt is not valid UTF-8: {e}"))
}

pub fn download_file_with_sha256<F>(
    url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
    mut on_progress: F,
) -> Result<(u64, String), String>
where
    F: FnMut(u64, Option<u64>),
{
    if !is_allowed_github_download_url(url) {
        return Err(format!("Refused untrusted release download URL `{url}`."));
    }
    let allow_loopback = cfg!(test) && is_loopback_http_url(url);
    let agent = build_download_agent(allow_loopback);
    let mut resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("Failed to start release download: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        let body = read_bounded_response(&mut resp, 32 * 1024).unwrap_or_default();
        return Err(format_github_http_error(
            status,
            resp.headers(),
            &body,
            "archive download",
        ));
    }

    let content_length = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or(expected_size)
        .filter(|&n| n > 0);

    if let Some(total) = content_length
        && total > MAX_ARCHIVE_DOWNLOAD_BYTES
    {
        return Err(format!(
            "Release archive size ({total} bytes) exceeds maximum allowed limit."
        ));
    }

    let mut file = File::create(dest_path)
        .map_err(|e| format!("Failed to create temporary download file: {e}"))?;

    let mut reader = resp.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();
    on_progress(0, content_length);

    let result = (|| -> Result<(u64, String), String> {
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Error reading release archive stream: {e}"))?;
            if n == 0 {
                break;
            }
            downloaded = downloaded
                .checked_add(n as u64)
                .ok_or_else(|| "Download size overflow.".to_owned())?;
            if downloaded > MAX_ARCHIVE_DOWNLOAD_BYTES {
                return Err("Release archive exceeded maximum allowed download size.".to_owned());
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("Failed writing downloaded archive: {e}"))?;
            hasher.update(&buf[..n]);

            if last_report.elapsed() >= Duration::from_millis(60) {
                on_progress(downloaded, content_length);
                last_report = Instant::now();
            }
        }
        file.flush()
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Failed to flush downloaded archive: {e}"))?;
        on_progress(downloaded, content_length.or(Some(downloaded)));
        Ok((downloaded, hex_encode(&hasher.finalize())))
    })();

    if result.is_err() {
        let _ = fs::remove_file(dest_path);
    }
    result
}

pub fn download_verify_and_install<P, S>(
    release: &ReleaseInfo,
    location: &InstallLocation,
    target: ReleaseTarget,
    mut on_progress: P,
    mut on_stage: S,
) -> Result<InstallOutcome, String>
where
    P: FnMut(u64, Option<u64>),
    S: FnMut(&str),
{
    let asset = release.asset.as_ref().ok_or_else(|| {
        format!(
            "No release archive is available for platform {}.",
            target.display_name()
        )
    })?;
    let format = release.archive_format.ok_or_else(|| {
        format!(
            "Unsupported archive format for platform {}.",
            target.display_name()
        )
    })?;

    let sums_asset = release.checksums_asset.as_ref().ok_or_else(|| {
        "Release is missing SHA256SUMS.txt; refusing to install unverified archive. Update aborted."
            .to_owned()
    })?;

    let sums_text = fetch_checksums_text(&sums_asset.download_url)?;
    let expected_hex = lookup_sha256sum(&sums_text, &asset.name).ok_or_else(|| {
        format!(
            "SHA256SUMS.txt does not contain a checksum entry for `{}`. Update aborted.",
            asset.name
        )
    })?;

    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let archive_path = location
        .install_root
        .join(format!("{TEMP_FILE_PREFIX}archive.{pid}.{seq}.tmp"));

    let expected_size = (asset.size > 0).then_some(asset.size);
    let (_, actual_sha256) =
        download_file_with_sha256(&asset.download_url, &archive_path, expected_size, |d, t| {
            on_progress(d, t);
        })?;

    let install_result = (|| -> Result<InstallOutcome, String> {
        on_stage("verifying");
        verify_sha256_digest(&actual_sha256, &expected_hex, &asset.name)?;

        on_stage("installing");
        let updated_files = match (target.os, format) {
            ("linux", ArchiveFormat::TarGz) => {
                install_linux_tar_gz(&archive_path, &location.install_root)?
            }
            ("windows", ArchiveFormat::Zip) => {
                install_windows_zip(&archive_path, &location.install_root)?
            }
            ("macos", ArchiveFormat::Zip) => {
                install_macos_zip(&archive_path, &location.install_root)?
            }
            _ => {
                return Err(format!(
                    "Unsupported update installation target {}.",
                    target.display_name()
                ));
            }
        };

        Ok(InstallOutcome {
            launcher_exe: location.launcher_exe.clone(),
            is_macos_bundle: location.is_macos_bundle,
            updated_files,
        })
    })();

    let _ = fs::remove_file(&archive_path);
    install_result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TarExtractedEntry {
    pub rel_path: String,
    pub mode: u32,
    pub size: u64,
}

fn sanitize_archive_rel_path(
    raw: &str,
    strip_top_dir: Option<&str>,
) -> Result<Option<String>, String> {
    if raw.contains('\0') {
        return Err(format!("Refused archive entry with NUL byte: `{raw}`"));
    }
    if raw.contains('\\') {
        return Err(format!(
            "Refused archive entry containing backslash: `{raw}`"
        ));
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(None);
    }
    if trimmed.starts_with('/') {
        return Err(format!("Refused absolute archive path `{raw}`"));
    }

    let mut parts: Vec<&str> = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(format!("Refused path-traversal archive entry `{raw}`"));
        }
        if parts.is_empty() && segment.contains(':') {
            return Err(format!("Refused drive-prefixed archive entry `{raw}`"));
        }
        parts.push(segment);
    }

    if let Some(prefix) = strip_top_dir
        && parts.first().copied() == Some(prefix)
    {
        parts.remove(0);
    }

    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(parts.join("/")))
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    if field.first().is_some_and(|&b| (b & 0x80) != 0) {
        let mut val = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            val = val
                .checked_shl(8)
                .ok_or_else(|| "Tar binary integer overflow".to_owned())?
                | u64::from(b);
        }
        return Ok(val);
    }

    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let text = std::str::from_utf8(&field[..end])
        .map_err(|_| "Invalid UTF-8 in tar numeric field".to_owned())?
        .trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|e| format!("Invalid octal tar field `{text}`: {e}"))
}

fn parse_tar_str(field: &[u8]) -> Result<String, String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end])
        .map(str::to_owned)
        .map_err(|_| "Invalid UTF-8 in tar header path".to_owned())
}

fn verify_tar_checksum(header: &[u8; TAR_BLOCK_SIZE]) -> Result<(), String> {
    let stored = parse_tar_octal(&header[148..156])?;
    let mut unsigned_sum = 0u64;
    let mut signed_sum = 0i64;
    for (idx, &b) in header.iter().enumerate() {
        let v = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += u64::from(v);
        signed_sum += i64::from(v as i8);
    }
    if stored == unsigned_sum || (signed_sum >= 0 && stored == signed_sum as u64) {
        Ok(())
    } else {
        Err(format!(
            "Invalid tar header checksum (stored {stored}, computed {unsigned_sum})."
        ))
    }
}

fn read_exact_or_eof(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut offset = 0;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) if offset == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated tar archive block",
                ));
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn parse_pax_records(data: &[u8]) -> (Option<String>, Option<u64>) {
    let mut path = None;
    let mut size = None;
    let mut cursor = 0usize;
    while cursor < data.len() {
        let Some(sp_rel) = data[cursor..].iter().position(|&b| b == b' ') else {
            break;
        };
        let len_str = match std::str::from_utf8(&data[cursor..cursor + sp_rel]) {
            Ok(s) => s,
            Err(_) => break,
        };
        let Ok(record_len) = len_str.parse::<usize>() else {
            break;
        };
        if record_len == 0 || cursor + record_len > data.len() {
            break;
        }
        let body_start = cursor + sp_rel + 1;
        let body_end = (cursor + record_len).saturating_sub(1);
        if body_start < body_end
            && let Ok(kv) = std::str::from_utf8(&data[body_start..body_end])
            && let Some((k, v)) = kv.split_once('=')
        {
            match k {
                "path" => path = Some(v.to_owned()),
                "size" => size = v.parse::<u64>().ok(),
                _ => {}
            }
        }
        cursor += record_len;
    }
    (path, size)
}

fn skip_exact(reader: &mut impl Read, mut remaining: u64) -> io::Result<()> {
    let mut discard = [0u8; 8192];
    while remaining > 0 {
        let chunk = (remaining as usize).min(discard.len());
        reader.read_exact(&mut discard[..chunk])?;
        remaining -= chunk as u64;
    }
    Ok(())
}

pub fn extract_tar_gz_to_dir(
    archive_path: &Path,
    dest_dir: &Path,
    strip_top_dir: Option<&str>,
) -> Result<Vec<TarExtractedEntry>, String> {
    let file = File::open(archive_path)
        .map_err(|e| format!("Failed to open {}: {e}", archive_path.display()))?;
    let mut gz = GzDecoder::new(file);
    extract_tar_reader_to_dir(&mut gz, dest_dir, strip_top_dir)
}

pub fn extract_tar_reader_to_dir<R: Read>(
    reader: &mut R,
    dest_dir: &Path,
    strip_top_dir: Option<&str>,
) -> Result<Vec<TarExtractedEntry>, String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed to create extraction directory: {e}"))?;

    let mut extracted = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut header_count = 0usize;
    let mut entry_count = 0usize;
    let mut total_bytes = 0u64;
    let mut zero_blocks = 0u8;
    let mut next_long_name: Option<String> = None;
    let mut next_pax_path: Option<String> = None;
    let mut next_pax_size: Option<u64> = None;
    let mut header = [0u8; TAR_BLOCK_SIZE];
    let mut copy_buf = [0u8; 32 * 1024];

    loop {
        let got_block = read_exact_or_eof(reader, &mut header)
            .map_err(|e| format!("Failed reading tar header: {e}"))?;
        if !got_block {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            zero_blocks += 1;
            if zero_blocks >= 2 {
                break;
            }
            continue;
        }
        zero_blocks = 0;

        verify_tar_checksum(&header)?;

        header_count += 1;
        if header_count > MAX_TAR_HEADERS {
            return Err(format!(
                "Tar archive exceeds maximum header limit ({MAX_TAR_HEADERS})."
            ));
        }

        let typeflag = header[156];
        let mode = parse_tar_octal(&header[100..108])? as u32;
        let header_size = parse_tar_octal(&header[124..136])?;
        let size = next_pax_size.take().unwrap_or(header_size);
        let pad = (TAR_BLOCK_SIZE as u64 - (size % TAR_BLOCK_SIZE as u64)) % TAR_BLOCK_SIZE as u64;

        if typeflag == b'L' {
            if size > MAX_TAR_META_BYTES {
                return Err("Tar GNU long name header exceeds safety limit.".to_owned());
            }
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or_else(|| "Tar archive total size overflow.".to_owned())?;
            if total_bytes > MAX_TAR_TOTAL_BYTES {
                return Err(format!(
                    "Tar archive uncompressed total exceeds limit ({MAX_TAR_TOTAL_BYTES} bytes)."
                ));
            }
            let mut raw = vec![0u8; size as usize];
            reader
                .read_exact(&mut raw)
                .map_err(|e| format!("Truncated tar GNU long name entry: {e}"))?;
            skip_exact(reader, pad).map_err(|e| format!("Truncated tar padding: {e}"))?;
            while raw.last() == Some(&0) {
                raw.pop();
            }
            next_long_name = Some(
                String::from_utf8(raw)
                    .map_err(|_| "Invalid UTF-8 in tar GNU long name".to_owned())?,
            );
            continue;
        }

        if typeflag == b'x' || typeflag == b'g' {
            if size > MAX_TAR_META_BYTES {
                return Err("Tar PAX header exceeds safety limit.".to_owned());
            }
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or_else(|| "Tar archive total size overflow.".to_owned())?;
            if total_bytes > MAX_TAR_TOTAL_BYTES {
                return Err(format!(
                    "Tar archive uncompressed total exceeds limit ({MAX_TAR_TOTAL_BYTES} bytes)."
                ));
            }
            let mut raw = vec![0u8; size as usize];
            reader
                .read_exact(&mut raw)
                .map_err(|e| format!("Truncated tar PAX header: {e}"))?;
            skip_exact(reader, pad).map_err(|e| format!("Truncated tar padding: {e}"))?;
            if typeflag == b'x' {
                let (pax_path, pax_size) = parse_pax_records(&raw);
                if pax_path.is_some() {
                    next_pax_path = pax_path;
                }
                if pax_size.is_some() {
                    next_pax_size = pax_size;
                }
            }
            continue;
        }

        let raw_name = if let Some(p) = next_pax_path.take() {
            next_long_name = None;
            p
        } else if let Some(p) = next_long_name.take() {
            p
        } else {
            let name = parse_tar_str(&header[0..100])?;
            let magic = &header[257..263];
            let prefix = if magic == b"ustar\0" || magic == b"ustar " {
                parse_tar_str(&header[345..500])?
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        entry_count += 1;
        if entry_count > MAX_TAR_ENTRIES {
            return Err(format!(
                "Tar archive exceeds maximum entry limit ({MAX_TAR_ENTRIES})."
            ));
        }

        let skip_len = size
            .checked_add(pad)
            .ok_or_else(|| "Tar entry size overflow.".to_owned())?;

        let Some(rel_path) = sanitize_archive_rel_path(&raw_name, strip_top_dir)? else {
            if typeflag == b'5' && size != 0 {
                return Err(format!(
                    "Refused tar directory entry `{raw_name}` with non-zero size ({size} bytes)."
                ));
            }
            if size > MAX_TAR_ENTRY_BYTES {
                return Err(format!(
                    "Tar entry `{raw_name}` ({size} bytes) exceeds maximum entry size."
                ));
            }
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or_else(|| "Tar archive total size overflow.".to_owned())?;
            if total_bytes > MAX_TAR_TOTAL_BYTES {
                return Err(format!(
                    "Tar archive uncompressed total exceeds limit ({MAX_TAR_TOTAL_BYTES} bytes)."
                ));
            }
            skip_exact(reader, skip_len)
                .map_err(|e| format!("Failed skipping root tar entry: {e}"))?;
            continue;
        };

        match typeflag {
            b'5' => {
                if size != 0 {
                    return Err(format!(
                        "Refused tar directory entry `{rel_path}` with non-zero size ({size} bytes)."
                    ));
                }
                let dir_path = dest_dir.join(&rel_path);
                fs::create_dir_all(&dir_path)
                    .map_err(|e| format!("Failed creating directory `{rel_path}`: {e}"))?;
            }
            b'0' | b'\0' => {
                if !seen_paths.insert(rel_path.clone()) {
                    return Err(format!("Refused duplicate tar entry `{rel_path}`."));
                }
                if size > MAX_TAR_ENTRY_BYTES {
                    return Err(format!(
                        "Tar entry `{rel_path}` ({size} bytes) exceeds maximum entry size."
                    ));
                }
                total_bytes = total_bytes
                    .checked_add(size)
                    .ok_or_else(|| "Tar archive total size overflow.".to_owned())?;
                if total_bytes > MAX_TAR_TOTAL_BYTES {
                    return Err(format!(
                        "Tar archive uncompressed total exceeds limit ({MAX_TAR_TOTAL_BYTES} bytes)."
                    ));
                }

                let out_path = dest_dir.join(&rel_path);
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        format!("Failed creating parent directory for `{rel_path}`: {e}")
                    })?;
                }
                let mut out_file = File::create(&out_path)
                    .map_err(|e| format!("Failed creating extracted file `{rel_path}`: {e}"))?;

                let mut remaining = size;
                while remaining > 0 {
                    let to_read = (remaining as usize).min(copy_buf.len());
                    reader
                        .read_exact(&mut copy_buf[..to_read])
                        .map_err(|e| format!("Truncated tar entry `{rel_path}`: {e}"))?;
                    out_file
                        .write_all(&copy_buf[..to_read])
                        .map_err(|e| format!("Failed writing extracted file `{rel_path}`: {e}"))?;
                    remaining -= to_read as u64;
                }
                out_file
                    .flush()
                    .and_then(|()| out_file.sync_all())
                    .map_err(|e| format!("Failed syncing extracted file `{rel_path}`: {e}"))?;
                drop(out_file);

                skip_exact(reader, pad)
                    .map_err(|e| format!("Truncated tar padding after `{rel_path}`: {e}"))?;

                apply_unix_permissions(&out_path, &rel_path, mode)?;

                extracted.push(TarExtractedEntry {
                    rel_path,
                    mode,
                    size,
                });
            }
            other => {
                return Err(format!(
                    "Refused unsupported tar entry `{rel_path}` (type flag 0x{other:02x})."
                ));
            }
        }
    }

    Ok(extracted)
}

#[cfg(unix)]
fn apply_unix_permissions(path: &Path, rel_path: &str, tar_mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let file_name = Path::new(rel_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(rel_path);
    let mode = if (tar_mode & 0o111) != 0 || is_executable_release_file(file_name) {
        0o755
    } else {
        0o644
    };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("Failed setting permissions on `{rel_path}`: {e}"))
}

#[cfg(not(unix))]
fn apply_unix_permissions(_path: &Path, _rel_path: &str, _tar_mode: u32) -> Result<(), String> {
    Ok(())
}

fn create_staging_dir(install_root: &Path) -> Result<PathBuf, String> {
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let stage_dir = install_root.join(format!("{STAGE_DIR_PREFIX}{pid}-{seq}"));
    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("Failed to create staging directory in install folder: {e}"))?;
    Ok(stage_dir)
}

fn replace_file_with_old_backup(
    staged_path: &Path,
    dest_path: &Path,
    keep_old_backup: bool,
) -> Result<(), String> {
    let dest_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let old_path = dest_path.with_file_name(format!("{dest_name}.old"));

    if old_path.exists() {
        let _ = fs::remove_file(&old_path);
    }

    let moved_existing = if dest_path.exists() {
        if keep_old_backup || cfg!(windows) {
            fs::rename(dest_path, &old_path).map_err(|e| {
                format!("Failed to move existing `{dest_name}` aside before updating: {e}")
            })?;
            true
        } else {
            false
        }
    } else {
        false
    };

    if let Err(err) = fs::rename(staged_path, dest_path) {
        if moved_existing {
            let _ = fs::rename(&old_path, dest_path);
        }
        return Err(format!("Failed to install updated `{dest_name}`: {err}"));
    }

    if moved_existing && !keep_old_backup {
        let _ = fs::remove_file(&old_path);
    }
    Ok(())
}

pub fn install_linux_tar_gz(
    archive_path: &Path,
    install_root: &Path,
) -> Result<Vec<String>, String> {
    let stage_dir = create_staging_dir(install_root)?;
    let result = (|| -> Result<Vec<String>, String> {
        let entries = extract_tar_gz_to_dir(archive_path, &stage_dir, Some("mandrake"))?;
        let mut to_install: Vec<String> = Vec::new();
        let mut seen_install: HashSet<String> = HashSet::new();
        for entry in entries {
            if is_allowed_release_file(&entry.rel_path) {
                if !seen_install.insert(entry.rel_path.clone()) {
                    return Err(format!(
                        "Refused duplicate release entry `{}` in archive.",
                        entry.rel_path
                    ));
                }
                to_install.push(entry.rel_path);
            }
        }
        if !to_install.iter().any(|n| n == "mandrake-launcher") {
            return Err(
                "Release archive does not contain `mandrake-launcher`. Update aborted.".to_owned(),
            );
        }

        for rel in &to_install {
            let staged_path = stage_dir.join(rel);
            let dest_path = install_root.join(rel);
            fs::rename(&staged_path, &dest_path)
                .map_err(|e| format!("Failed to replace `{rel}` in install folder: {e}"))?;
        }
        Ok(to_install)
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    result
}

pub fn install_windows_zip(
    archive_path: &Path,
    install_root: &Path,
) -> Result<Vec<String>, String> {
    let stage_dir = create_staging_dir(install_root)?;
    let result = (|| -> Result<Vec<String>, String> {
        let limits = ZipLimits {
            max_entries: 256,
            max_central_dir_bytes: 16 * 1024 * 1024,
            max_entry_bytes: 256 * 1024 * 1024,
            max_total_bytes: 512 * 1024 * 1024,
            ratio_threshold_bytes: 64 * 1024,
            max_expansion_ratio: 100,
        };
        let mut zip = ZipArchiveReader::open_with_limits(archive_path, limits)
            .map_err(|e| format!("Failed to open release ZIP archive: {e}"))?;

        let mut to_install: Vec<String> = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        let entry_count = zip.entries().len();
        for idx in 0..entry_count {
            let norm = zip.entries()[idx].normalized_path.clone();
            let candidate = norm.strip_prefix("mandrake/").unwrap_or(&norm);
            if !is_allowed_release_file(candidate) {
                continue;
            }
            if !seen_names.insert(candidate.to_ascii_lowercase()) {
                return Err(format!(
                    "Refused duplicate release entry `{candidate}` in ZIP archive."
                ));
            }
            let staged_path = stage_dir.join(candidate);
            let mut out = File::create(&staged_path)
                .map_err(|e| format!("Failed staging `{candidate}`: {e}"))?;
            zip.extract_to_writer(idx, &mut out)
                .map_err(|e| format!("Failed extracting `{candidate}` from ZIP: {e}"))?;
            out.flush()
                .and_then(|()| out.sync_all())
                .map_err(|e| format!("Failed syncing staged `{candidate}`: {e}"))?;
            to_install.push(candidate.to_owned());
        }

        if !to_install.iter().any(|n| n == "mandrake-launcher.exe") {
            return Err(
                "Release archive does not contain `mandrake-launcher.exe`. Update aborted."
                    .to_owned(),
            );
        }

        // Windows locks the running executable against overwrite, so rename it to `.old`
        // before placing the replacement; the next launch removes the stale backup.
        for name in &to_install {
            let staged_path = stage_dir.join(name);
            let dest_path = install_root.join(name);
            let keep_old = name == "mandrake-launcher.exe";
            replace_file_with_old_backup(&staged_path, &dest_path, keep_old)?;
        }
        Ok(to_install)
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    result
}

const MAX_MACOS_BUNDLE_WALK_ENTRIES: usize = 4096;

pub(crate) fn validate_macos_zip_archive(archive_path: &Path) -> Result<(), String> {
    let limits = ZipLimits {
        max_entries: 1024,
        max_central_dir_bytes: 16 * 1024 * 1024,
        max_entry_bytes: 256 * 1024 * 1024,
        max_total_bytes: 512 * 1024 * 1024,
        ratio_threshold_bytes: 64 * 1024,
        max_expansion_ratio: 100,
    };
    ZipArchiveReader::open_with_limits(archive_path, limits)
        .map_err(|e| format!("Failed to validate macOS release ZIP archive: {e}"))?;
    Ok(())
}

fn validate_symlink_within_bundle(
    bundle_root: &Path,
    canonical_root: &Path,
    link_path: &Path,
) -> Result<(), String> {
    let target = fs::read_link(link_path).map_err(|e| {
        format!(
            "Failed reading symlink `{}` inside staged bundle: {e}",
            link_path.display()
        )
    })?;
    if target.is_absolute() {
        return Err(format!(
            "Refused absolute symlink `{}` -> `{}` inside staged macOS bundle.",
            link_path.display(),
            target.display()
        ));
    }
    let rel_link = link_path.strip_prefix(bundle_root).map_err(|_| {
        format!(
            "Staged symlink `{}` is outside bundle root.",
            link_path.display()
        )
    })?;
    let mut resolved_parts: Vec<std::ffi::OsString> = rel_link
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_os_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    for comp in target.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "Refused symlink `{}` escaping staged macOS bundle root.",
                    link_path.display()
                ));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if resolved_parts.pop().is_none() {
                    return Err(format!(
                        "Refused symlink `{}` -> `{}` escaping staged macOS bundle root.",
                        link_path.display(),
                        target.display()
                    ));
                }
            }
            Component::Normal(seg) => resolved_parts.push(seg.to_os_string()),
        }
    }

    if let Ok(canon_target) = fs::canonicalize(link_path)
        && !canon_target.starts_with(canonical_root)
    {
        return Err(format!(
            "Refused symlink `{}` resolving outside staged macOS bundle root.",
            link_path.display()
        ));
    }

    Ok(())
}

fn validate_staged_bundle_tree(bundle_root: &Path) -> Result<(), String> {
    let root_meta = fs::symlink_metadata(bundle_root).map_err(|e| {
        format!(
            "Failed inspecting staged bundle `{}`: {e}",
            bundle_root.display()
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(format!(
            "Refused non-directory or symlink staged bundle `{}`.",
            bundle_root.display()
        ));
    }
    let canonical_root = fs::canonicalize(bundle_root).map_err(|e| {
        format!(
            "Failed canonicalizing staged bundle `{}`: {e}",
            bundle_root.display()
        )
    })?;

    let mut stack = vec![bundle_root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| {
            format!(
                "Failed reading staged bundle directory `{}`: {e}",
                dir.display()
            )
        })?;
        for entry in entries {
            let entry =
                entry.map_err(|e| format!("Failed reading entry inside staged bundle: {e}"))?;
            visited += 1;
            if visited > MAX_MACOS_BUNDLE_WALK_ENTRIES {
                return Err(format!(
                    "Staged macOS bundle exceeds maximum entry limit ({MAX_MACOS_BUNDLE_WALK_ENTRIES})."
                ));
            }
            let ft = entry
                .file_type()
                .map_err(|e| format!("Failed inspecting entry type in staged bundle: {e}"))?;
            let path = entry.path();
            if ft.is_symlink() {
                validate_symlink_within_bundle(bundle_root, &canonical_root, &path)?;
            } else if ft.is_dir() {
                stack.push(path);
            } else if !ft.is_file() {
                return Err(format!(
                    "Refused unsupported special file `{}` in staged macOS bundle.",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

struct SwappedMacosItem {
    dest: PathBuf,
    old_backup: PathBuf,
    had_existing: bool,
    keep_old_backup: bool,
}

fn remove_path_no_follow(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn rollback_macos_swaps(swapped: &[SwappedMacosItem]) {
    for item in swapped.iter().rev() {
        let _ = remove_path_no_follow(&item.dest);
        if item.had_existing {
            let _ = fs::rename(&item.old_backup, &item.dest);
        }
    }
}

pub fn install_macos_staged(stage_dir: &Path, install_root: &Path) -> Result<Vec<String>, String> {
    let mandrake_app = stage_dir.join("Mandrake.app");
    let contents_dir = mandrake_app.join("Contents");
    let macos_dir = contents_dir.join("MacOS");
    let launcher_in_stage = macos_dir.join("mandrake-launcher");

    for dir_path in [&mandrake_app, &contents_dir, &macos_dir] {
        let meta = fs::symlink_metadata(dir_path).map_err(|_| {
            "Release archive does not contain `Mandrake.app/Contents/MacOS/mandrake-launcher`. Update aborted."
                .to_owned()
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(format!(
                "Refused symlink or non-directory path `{}` in macOS update archive.",
                dir_path.display()
            ));
        }
    }
    let launcher_meta = fs::symlink_metadata(&launcher_in_stage).map_err(|_| {
        "Release archive does not contain `Mandrake.app/Contents/MacOS/mandrake-launcher`. Update aborted."
            .to_owned()
    })?;
    if launcher_meta.file_type().is_symlink() || !launcher_meta.file_type().is_file() {
        return Err(
            "Refused non-regular file or symlink for `Mandrake.app/Contents/MacOS/mandrake-launcher`. Update aborted."
                .to_owned(),
        );
    }

    let mut staged_files: Vec<(String, PathBuf)> = Vec::new();
    let mut staged_bundles: Vec<(String, PathBuf)> = Vec::new();
    let read_dir = fs::read_dir(stage_dir)
        .map_err(|e| format!("Failed reading macOS staging directory: {e}"))?;
    for entry in read_dir {
        let entry = entry.map_err(|e| format!("Failed reading staging directory entry: {e}"))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let ft = entry
            .file_type()
            .map_err(|e| format!("Failed inspecting staged entry `{name}`: {e}"))?;
        if ft.is_symlink() {
            return Err(format!(
                "Refused top-level symlink `{name}` in macOS update archive."
            ));
        }
        if is_allowed_macos_bundle(&name) {
            if !ft.is_dir() {
                return Err(format!(
                    "Refused non-directory or symlink `{name}` in macOS update archive."
                ));
            }
            staged_bundles.push((name, path));
        } else if ft.is_file() && is_allowed_release_file(&name) {
            staged_files.push((name, path));
        }
    }
    staged_files.sort_by(|a, b| a.0.cmp(&b.0));
    staged_bundles.sort_by(|a, b| {
        (a.0 != "Mandrake.app")
            .cmp(&(b.0 != "Mandrake.app"))
            .then_with(|| a.0.cmp(&b.0))
    });

    for (_, staged_bundle) in &staged_bundles {
        validate_staged_bundle_tree(staged_bundle)?;
    }

    let mut installed = Vec::new();
    let mut swapped: Vec<SwappedMacosItem> = Vec::new();

    for (bundle_name, staged_bundle) in staged_bundles {
        let dest_bundle = install_root.join(&bundle_name);
        let old_bundle = install_root.join(format!("{bundle_name}.old"));

        if fs::symlink_metadata(&old_bundle).is_ok()
            && let Err(e) = remove_path_no_follow(&old_bundle)
        {
            rollback_macos_swaps(&swapped);
            return Err(format!(
                "Failed removing previous backup `{bundle_name}.old`: {e}"
            ));
        }
        let had_existing = if fs::symlink_metadata(&dest_bundle).is_ok() {
            if let Err(e) = fs::rename(&dest_bundle, &old_bundle) {
                rollback_macos_swaps(&swapped);
                return Err(format!("Failed moving existing `{bundle_name}` aside: {e}"));
            }
            true
        } else {
            false
        };
        if let Err(err) = fs::rename(&staged_bundle, &dest_bundle) {
            if had_existing {
                let _ = fs::rename(&old_bundle, &dest_bundle);
            }
            rollback_macos_swaps(&swapped);
            return Err(format!("Failed installing updated `{bundle_name}`: {err}"));
        }
        swapped.push(SwappedMacosItem {
            dest: dest_bundle,
            old_backup: old_bundle,
            had_existing,
            keep_old_backup: true,
        });
        installed.push(bundle_name);
    }

    for (name, path) in staged_files {
        let dest = install_root.join(&name);
        let old_file = install_root.join(format!("{name}.old"));

        if fs::symlink_metadata(&old_file).is_ok()
            && let Err(e) = remove_path_no_follow(&old_file)
        {
            rollback_macos_swaps(&swapped);
            return Err(format!("Failed removing previous backup `{name}.old`: {e}"));
        }
        let had_existing = if fs::symlink_metadata(&dest).is_ok() {
            if let Err(e) = fs::rename(&dest, &old_file) {
                rollback_macos_swaps(&swapped);
                return Err(format!("Failed moving existing `{name}` aside: {e}"));
            }
            true
        } else {
            false
        };
        if let Err(err) = fs::rename(&path, &dest) {
            if had_existing {
                let _ = fs::rename(&old_file, &dest);
            }
            rollback_macos_swaps(&swapped);
            return Err(format!(
                "Failed replacing `{name}` in install folder: {err}"
            ));
        }
        swapped.push(SwappedMacosItem {
            dest,
            old_backup: old_file,
            had_existing,
            keep_old_backup: false,
        });
        installed.push(name);
    }

    for item in &swapped {
        if item.had_existing && !item.keep_old_backup {
            let _ = remove_path_no_follow(&item.old_backup);
        }
    }

    Ok(installed)
}

pub fn install_macos_zip(archive_path: &Path, install_root: &Path) -> Result<Vec<String>, String> {
    validate_macos_zip_archive(archive_path)?;
    let stage_dir = create_staging_dir(install_root)?;
    let result = (|| -> Result<Vec<String>, String> {
        // `ditto -x -k` preserves macOS ad-hoc codesign signatures and bundle metadata.
        let status = Command::new("ditto")
            .arg("-x")
            .arg("-k")
            .arg(archive_path)
            .arg(&stage_dir)
            .status()
            .map_err(|e| format!("Failed to invoke `ditto` to extract macOS archive: {e}"))?;
        if !status.success() {
            return Err(format!(
                "`ditto` failed to extract macOS release archive (exit status {status})."
            ));
        }
        install_macos_staged(&stage_dir, install_root)
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    result
}

pub fn forwarded_relaunch_args(raw_args: impl IntoIterator<Item = String>) -> Vec<String> {
    forwarded_relaunch_args_with_overrides(raw_args, true, true)
}

pub fn forwarded_relaunch_args_with_overrides(
    raw_args: impl IntoIterator<Item = String>,
    keep_theme: bool,
    keep_scale: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = raw_args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config-dir" => {
                if let Some(val) = iter.next() {
                    out.push(arg);
                    out.push(val);
                }
            }
            "--theme" => {
                if let Some(val) = iter.next()
                    && keep_theme
                {
                    out.push(arg);
                    out.push(val);
                }
            }
            "--scale" => {
                if let Some(val) = iter.next()
                    && keep_scale
                {
                    out.push(arg);
                    out.push(val);
                }
            }
            "--capture-tabs" | "--report-crash" => {
                let _ = iter.next();
            }
            _ if arg.starts_with("--config-dir=") => {
                out.push(arg);
            }
            _ if arg.starts_with("--theme=") && keep_theme => {
                out.push(arg);
            }
            _ if arg.starts_with("--scale=") && keep_scale => {
                out.push(arg);
            }
            _ => {}
        }
    }
    out
}

pub fn relaunch_launcher(launcher_exe: &Path, is_macos_bundle: bool) -> Result<(), String> {
    relaunch_launcher_with_overrides(launcher_exe, is_macos_bundle, true, true)
}

pub fn relaunch_launcher_with_overrides(
    launcher_exe: &Path,
    is_macos_bundle: bool,
    keep_theme: bool,
    keep_scale: bool,
) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let forwarded =
        forwarded_relaunch_args_with_overrides(std::env::args(), keep_theme, keep_scale);

    #[cfg(target_os = "macos")]
    if is_macos_bundle
        && forwarded.is_empty()
        && let Some(app_bundle) = launcher_exe
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
        && Command::new("open")
            .arg("-n")
            .arg(app_bundle)
            .spawn()
            .is_ok()
    {
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = is_macos_bundle;

    Command::new(launcher_exe)
        .args(&forwarded)
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            format!(
                "Failed to restart launcher `{}`: {e}. Please launch Mandrake manually.",
                launcher_exe.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::Crc;
    use flate2::write::GzEncoder;
    use std::io::Cursor;
    use std::net::TcpListener;

    fn fresh_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-updater-{label}-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_octal(buf: &mut [u8], val: u64) {
        let width = buf.len() - 1;
        let s = format!("{val:0width$o}");
        let bytes = s.as_bytes();
        let copy_len = bytes.len().min(width);
        buf[..copy_len].copy_from_slice(&bytes[bytes.len() - copy_len..]);
        buf[width] = 0;
    }

    fn build_tar_entry(
        name: &str,
        mode: u32,
        typeflag: u8,
        data: &[u8],
        prefix: Option<&str>,
    ) -> Vec<u8> {
        let mut header = [0u8; TAR_BLOCK_SIZE];
        let name_bytes = name.as_bytes();
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        write_octal(&mut header[100..108], u64::from(mode));
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], data.len() as u64);
        write_octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        if let Some(p) = prefix {
            let pb = p.as_bytes();
            header[345..345 + pb.len()].copy_from_slice(pb);
        }
        let checksum: u64 = header.iter().map(|&b| u64::from(b)).sum();
        write_octal(&mut header[148..155], checksum);
        header[155] = b' ';

        let mut out = Vec::with_capacity(TAR_BLOCK_SIZE + data.len() + TAR_BLOCK_SIZE);
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        let pad = (TAR_BLOCK_SIZE - (data.len() % TAR_BLOCK_SIZE)) % TAR_BLOCK_SIZE;
        out.resize(out.len() + pad, 0);
        out
    }

    fn gzip_tar_bytes(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut tar = Vec::new();
        for e in entries {
            tar.extend_from_slice(e);
        }
        tar.resize(tar.len() + TAR_BLOCK_SIZE * 2, 0);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).expect("write tar to gz");
        gz.finish().expect("finish gz")
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for (name, data) in entries {
            let local_offset = out.len() as u32;
            let mut crc = Crc::new();
            crc.update(data);
            let crc32 = crc.sum();
            let size = data.len() as u32;
            let name_bytes = name.as_bytes();

            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc32.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc32.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn semver_parsing_and_comparison_handles_v_prefix_numeric_and_prerelease() {
        assert_eq!(
            SemVer::parse("v0.2.1"),
            Some(SemVer {
                major: 0,
                minor: 2,
                patch: 1,
                prerelease: None,
            })
        );
        assert_eq!(SemVer::parse("V1.10.0+build42"), SemVer::parse("1.10.0"));
        assert_eq!(SemVer::parse("0.2"), SemVer::parse("0.2.0"));

        assert_eq!(is_newer_version("0.1.0", "v0.2.0"), Some(true));
        assert_eq!(is_newer_version("0.2.0", "v0.10.0"), Some(true));
        assert_eq!(is_newer_version("0.2.0", "v0.2.0"), Some(false));
        assert_eq!(is_newer_version("0.2.1", "v0.2.0"), Some(false));
        assert_eq!(is_newer_version("0.2.0-rc.1", "v0.2.0"), Some(true));
        assert_eq!(
            is_newer_version("0.2.0-beta.2", "v0.2.0-beta.10"),
            Some(true)
        );
        assert_eq!(is_newer_version("0.2.0", "v0.2.0-rc.1"), Some(false));

        assert_eq!(SemVer::parse(""), None);
        assert_eq!(SemVer::parse("dev-abcdef12"), None);
        assert_eq!(SemVer::parse("v1.2.3.4"), None);
        assert_eq!(SemVer::parse("v1.a.0"), None);
        assert_eq!(SemVer::parse("v1.0.0-"), None);
    }

    #[test]
    fn github_release_json_matches_all_six_shipped_targets_and_checksums() {
        let tag = "v0.3.2";
        let payload = serde_json::json!({
            "tag_name": tag,
            "html_url": "https://github.com/bbeazley/mandrake/releases/tag/v0.3.2",
            "body": "## Changes\n- Improved renderer\n- Fixed launcher bug",
            "assets": [
                {
                    "name": "mandrake-v0.3.2-windows-x86_64.zip",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-windows-x86_64.zip",
                    "size": 1001
                },
                {
                    "name": "mandrake-v0.3.2-windows-arm64.zip",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-windows-arm64.zip",
                    "size": 1002
                },
                {
                    "name": "mandrake-v0.3.2-macos-arm64.zip",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-macos-arm64.zip",
                    "size": 1003
                },
                {
                    "name": "mandrake-v0.3.2-macos-x86_64.zip",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-macos-x86_64.zip",
                    "size": 1004
                },
                {
                    "name": "mandrake-v0.3.2-linux-x86_64.tar.gz",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-linux-x86_64.tar.gz",
                    "size": 1005
                },
                {
                    "name": "mandrake-v0.3.2-linux-arm64.tar.gz",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/mandrake-v0.3.2-linux-arm64.tar.gz",
                    "size": 1006
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/bbeazley/mandrake/releases/download/v0.3.2/SHA256SUMS.txt",
                    "size": 512
                }
            ]
        });
        let bytes = serde_json::to_vec(&payload).expect("serialize release json");

        let cases = [
            (
                ReleaseTarget {
                    os: "windows",
                    arch: "x86_64",
                },
                "mandrake-v0.3.2-windows-x86_64.zip",
                ArchiveFormat::Zip,
                1001u64,
            ),
            (
                ReleaseTarget {
                    os: "windows",
                    arch: "aarch64",
                },
                "mandrake-v0.3.2-windows-arm64.zip",
                ArchiveFormat::Zip,
                1002u64,
            ),
            (
                ReleaseTarget {
                    os: "macos",
                    arch: "aarch64",
                },
                "mandrake-v0.3.2-macos-arm64.zip",
                ArchiveFormat::Zip,
                1003u64,
            ),
            (
                ReleaseTarget {
                    os: "macos",
                    arch: "x86_64",
                },
                "mandrake-v0.3.2-macos-x86_64.zip",
                ArchiveFormat::Zip,
                1004u64,
            ),
            (
                ReleaseTarget {
                    os: "linux",
                    arch: "x86_64",
                },
                "mandrake-v0.3.2-linux-x86_64.tar.gz",
                ArchiveFormat::TarGz,
                1005u64,
            ),
            (
                ReleaseTarget {
                    os: "linux",
                    arch: "aarch64",
                },
                "mandrake-v0.3.2-linux-arm64.tar.gz",
                ArchiveFormat::TarGz,
                1006u64,
            ),
        ];

        for (target, expected_name, expected_fmt, expected_size) in cases {
            let info = parse_github_release(&bytes, target).expect("parse release");
            assert_eq!(info.tag_name, tag);
            assert_eq!(info.version, SemVer::parse(tag).unwrap());
            assert_eq!(
                info.html_url,
                "https://github.com/bbeazley/mandrake/releases/tag/v0.3.2"
            );
            assert!(info.body.contains("Improved renderer"));
            let asset = info.asset.expect("matched asset");
            assert_eq!(asset.name, expected_name);
            assert_eq!(asset.size, expected_size);
            assert_eq!(info.archive_format, Some(expected_fmt));
            assert_eq!(
                info.checksums_asset.as_ref().map(|a| a.name.as_str()),
                Some("SHA256SUMS.txt")
            );
        }

        let unsupported = parse_github_release(
            &bytes,
            ReleaseTarget {
                os: "freebsd",
                arch: "x86_64",
            },
        )
        .expect("parse release for unsupported target");
        assert!(unsupported.asset.is_none());
        assert!(unsupported.archive_format.is_none());
    }

    #[test]
    fn sha256_nist_vectors_and_sha256sums_parsing_and_rejection() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let dir = fresh_temp_dir("sha256-file");
        let path = dir.join("payload.bin");
        fs::write(&path, b"abc").expect("write payload");
        assert_eq!(
            sha256_file_hex(&path).expect("hash file"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);

        let sums = "\
# comment line
BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD  mandrake-v0.2.0-linux-x86_64.tar.gz\r
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 *./mandrake-v0.2.0-windows-x86_64.zip
not-a-valid-hash  ignored.bin
";
        let linux_sum =
            lookup_sha256sum(sums, "mandrake-v0.2.0-linux-x86_64.tar.gz").expect("find linux sum");
        assert_eq!(
            linux_sum,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let win_sum =
            lookup_sha256sum(sums, "mandrake-v0.2.0-windows-x86_64.zip").expect("find windows sum");
        assert_eq!(
            win_sum,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(lookup_sha256sum(sums, "missing.zip").is_none());

        assert!(verify_sha256_digest(&linux_sum, &linux_sum, "linux.tar.gz").is_ok());
        let err = verify_sha256_digest(&win_sum, &linux_sum, "linux.tar.gz")
            .expect_err("mismatch must fail");
        assert!(err.contains("mismatch"));
    }

    #[test]
    fn tar_gz_ustar_extraction_strips_top_dir_preserves_modes_and_rejects_traversal() {
        let dir = fresh_temp_dir("tar-extract");
        let archive_path = dir.join("release.tar.gz");
        let out_dir = dir.join("out");

        let gz = gzip_tar_bytes(&[
            build_tar_entry("mandrake/", 0o755, b'5', b"", None),
            build_tar_entry(
                "mandrake/mandrake-launcher",
                0o755,
                b'0',
                b"ELF-LAUNCHER",
                None,
            ),
            build_tar_entry("mandrake/mandrake.sh", 0o755, b'0', b"#!/bin/sh\n", None),
            build_tar_entry("mandrake/README.txt", 0o644, b'0', b"hello mandrake", None),
            build_tar_entry(
                "README-ustar.txt",
                0o644,
                b'0',
                b"prefix test",
                Some("mandrake"),
            ),
        ]);
        fs::write(&archive_path, &gz).expect("write tar.gz");

        let entries =
            extract_tar_gz_to_dir(&archive_path, &out_dir, Some("mandrake")).expect("extract");
        assert_eq!(entries.len(), 4);
        assert_eq!(
            fs::read(out_dir.join("mandrake-launcher")).expect("read launcher"),
            b"ELF-LAUNCHER"
        );
        assert_eq!(
            fs::read_to_string(out_dir.join("README.txt")).expect("read readme"),
            "hello mandrake"
        );
        assert_eq!(
            fs::read_to_string(out_dir.join("README-ustar.txt")).expect("read ustar"),
            "prefix test"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let launcher_mode = fs::metadata(out_dir.join("mandrake-launcher"))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            let script_mode = fs::metadata(out_dir.join("mandrake.sh"))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            let readme_mode = fs::metadata(out_dir.join("README.txt"))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(launcher_mode, 0o755);
            assert_eq!(script_mode, 0o755);
            assert_eq!(readme_mode, 0o644);
        }

        for evil_path in [
            "../escape.txt",
            "mandrake/../../etc/passwd",
            "/etc/passwd",
            "C:/windows/evil.exe",
            "mandrake\\evil.txt",
        ] {
            let bad_gz = gzip_tar_bytes(&[build_tar_entry(evil_path, 0o644, b'0', b"bad", None)]);
            let mut dec = GzDecoder::new(Cursor::new(bad_gz));
            let err = extract_tar_reader_to_dir(&mut dec, &dir.join("bad_out"), Some("mandrake"))
                .expect_err("unsafe path must be rejected");
            assert!(
                err.contains("Refused"),
                "unexpected error for {evil_path}: {err}"
            );
        }

        let symlink_gz =
            gzip_tar_bytes(&[build_tar_entry("mandrake/link", 0o777, b'2', b"", None)]);
        let mut dec = GzDecoder::new(Cursor::new(symlink_gz));
        let err = extract_tar_reader_to_dir(&mut dec, &dir.join("bad_link"), Some("mandrake"))
            .expect_err("symlink entry must be rejected");
        assert!(err.contains("unsupported tar entry"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_tar_gz_install_replaces_release_files_and_preserves_user_config() {
        let dir = fresh_temp_dir("linux-install");
        let install_root = dir.join("install");
        fs::create_dir_all(&install_root).expect("create install root");
        fs::write(install_root.join("mandrake-launcher"), b"old-launcher").expect("old launcher");
        fs::write(install_root.join("mandrake"), b"old-game").expect("old game");
        fs::write(install_root.join("mandrake.toml"), b"user_setting = true\n")
            .expect("user config");
        fs::create_dir_all(install_root.join("plugins")).expect("plugins dir");
        fs::write(install_root.join("plugins/custom.plugin"), b"my-mod").expect("user mod");

        let archive = dir.join("mandrake-v0.2.0-linux-x86_64.tar.gz");
        let gz = gzip_tar_bytes(&[
            build_tar_entry("mandrake/", 0o755, b'5', b"", None),
            build_tar_entry(
                "mandrake/mandrake-launcher",
                0o755,
                b'0',
                b"new-launcher",
                None,
            ),
            build_tar_entry("mandrake/mandrake", 0o755, b'0', b"new-game", None),
            build_tar_entry(
                "mandrake/mandrake-ballistic",
                0o755,
                b'0',
                b"new-ballistic",
                None,
            ),
            build_tar_entry("mandrake/mandrake-server", 0o644, b'0', b"new-server", None),
            build_tar_entry(
                "mandrake/server.example.toml",
                0o644,
                b'0',
                b"port = 3453\n",
                None,
            ),
            build_tar_entry(
                "mandrake/server.toml",
                0o644,
                b'0',
                b"SHOULD_NOT_OVERWRITE_SERVER_TOML",
                None,
            ),
            build_tar_entry("mandrake/mandrake.sh", 0o755, b'0', b"#!/bin/sh\n", None),
            build_tar_entry(
                "mandrake/mandrake.original.toml",
                0o644,
                b'0',
                b"orig = 1\n",
                None,
            ),
            build_tar_entry(
                "mandrake/mandrake.toml",
                0o644,
                b'0',
                b"SHOULD_NOT_OVERWRITE",
                None,
            ),
            build_tar_entry("mandrake/README.txt", 0o644, b'0', b"v0.2.0 readme", None),
            build_tar_entry("mandrake/LICENSE-MIT", 0o644, b'0', b"MIT", None),
        ]);
        fs::write(&archive, &gz).expect("write archive");

        fs::write(install_root.join("server.toml"), b"custom_port = 3453\n")
            .expect("user server config");
        let updated = install_linux_tar_gz(&archive, &install_root).expect("install linux");
        assert!(updated.contains(&"mandrake-launcher".to_owned()));
        assert!(updated.contains(&"mandrake".to_owned()));
        assert!(updated.contains(&"mandrake-ballistic".to_owned()));
        assert!(updated.contains(&"mandrake-server".to_owned()));
        assert!(updated.contains(&"server.example.toml".to_owned()));
        assert!(!updated.contains(&"mandrake.toml".to_owned()));
        assert!(!updated.contains(&"server.toml".to_owned()));

        assert!(is_allowed_release_file("mandrake-server"));
        assert!(is_allowed_release_file("mandrake-server.exe"));
        assert!(is_allowed_release_file("server.example.toml"));
        assert!(!is_allowed_release_file("server.toml"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let server_mode = fs::metadata(install_root.join("mandrake-server"))
                .expect("server meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(server_mode, 0o755);
        }

        assert_eq!(
            fs::read_to_string(install_root.join("server.toml")).expect("user server toml"),
            "custom_port = 3453\n"
        );

        assert_eq!(
            fs::read(install_root.join("mandrake-launcher")).expect("new launcher"),
            b"new-launcher"
        );
        assert_eq!(
            fs::read(install_root.join("mandrake")).expect("new game"),
            b"new-game"
        );
        assert_eq!(
            fs::read_to_string(install_root.join("mandrake.toml")).expect("user toml"),
            "user_setting = true\n"
        );
        assert_eq!(
            fs::read(install_root.join("plugins/custom.plugin")).expect("user mod"),
            b"my-mod"
        );

        let leftover_stage = fs::read_dir(&install_root)
            .expect("read install")
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(STAGE_DIR_PREFIX)
            });
        assert!(!leftover_stage, "staging directory must be cleaned up");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_zip_install_swaps_launcher_to_old_preserves_config_and_cleans_up_on_startup() {
        let dir = fresh_temp_dir("win-install");
        let install_root = dir.join("install");
        fs::create_dir_all(&install_root).expect("create install");
        fs::write(
            install_root.join("mandrake-launcher.exe"),
            b"old-win-launcher",
        )
        .unwrap();
        fs::write(install_root.join("mandrake.exe"), b"old-win-game").unwrap();
        fs::write(install_root.join("mandrake.toml"), b"keep_me = 1\n").unwrap();
        fs::write(install_root.join("user_notes.old"), b"do-not-delete").unwrap();

        let zip_bytes = build_stored_zip(&[
            ("mandrake-launcher.exe", b"new-win-launcher"),
            ("mandrake.exe", b"new-win-game"),
            ("mandrake-ballistic.exe", b"new-win-ballistic"),
            ("mandrake-server.exe", b"new-win-server"),
            ("server.example.toml", b"port = 3453\n"),
            ("server.toml", b"CLOBBER_SERVER_TOML"),
            ("README.txt", b"windows readme"),
            ("mandrake.toml", b"CLOBBER_ATTEMPT"),
        ]);
        let zip_path = dir.join("mandrake-v0.2.0-windows-x86_64.zip");
        fs::write(&zip_path, &zip_bytes).unwrap();
        fs::write(install_root.join("server.toml"), b"keep_server = 1\n").unwrap();

        let updated = install_windows_zip(&zip_path, &install_root).expect("install win zip");
        assert!(updated.contains(&"mandrake-launcher.exe".to_owned()));
        assert!(updated.contains(&"mandrake-server.exe".to_owned()));
        assert!(updated.contains(&"server.example.toml".to_owned()));
        assert!(!updated.contains(&"mandrake.toml".to_owned()));
        assert!(!updated.contains(&"server.toml".to_owned()));
        assert_eq!(
            fs::read_to_string(install_root.join("server.toml")).unwrap(),
            "keep_server = 1\n"
        );

        assert_eq!(
            fs::read(install_root.join("mandrake-launcher.exe")).unwrap(),
            b"new-win-launcher"
        );
        assert_eq!(
            fs::read(install_root.join("mandrake-launcher.exe.old")).unwrap(),
            b"old-win-launcher"
        );
        assert_eq!(
            fs::read_to_string(install_root.join("mandrake.toml")).unwrap(),
            "keep_me = 1\n"
        );

        let removed = cleanup_stale_backups_in(&install_root);
        assert_eq!(removed, 1);
        assert!(!install_root.join("mandrake-launcher.exe.old").exists());
        assert!(install_root.join("user_notes.old").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_bundle_swap_preserves_config_and_cleans_up_old_bundles() {
        let dir = fresh_temp_dir("macos-install");
        let install_root = dir.join("Applications");
        let stage_dir = dir.join("stage");

        let old_launcher = install_root.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
        fs::create_dir_all(old_launcher.parent().unwrap()).unwrap();
        fs::write(&old_launcher, b"old-mac-launcher").unwrap();
        fs::write(install_root.join("mandrake.toml"), b"mac_user = true\n").unwrap();

        let new_launcher = stage_dir.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
        fs::create_dir_all(new_launcher.parent().unwrap()).unwrap();
        fs::write(&new_launcher, b"new-mac-launcher").unwrap();
        let new_ballistic =
            stage_dir.join("Mandrake Ballistic.app/Contents/MacOS/mandrake-ballistic");
        fs::create_dir_all(new_ballistic.parent().unwrap()).unwrap();
        fs::write(&new_ballistic, b"new-mac-ballistic").unwrap();
        fs::write(stage_dir.join("README.txt"), b"mac readme").unwrap();
        fs::write(stage_dir.join("mandrake.toml"), b"CLOBBER").unwrap();

        let installed = install_macos_staged(&stage_dir, &install_root).expect("macos swap");
        assert!(installed.contains(&"Mandrake.app".to_owned()));
        assert!(installed.contains(&"Mandrake Ballistic.app".to_owned()));
        assert!(installed.contains(&"README.txt".to_owned()));
        assert!(!installed.contains(&"mandrake.toml".to_owned()));

        assert_eq!(
            fs::read(install_root.join("Mandrake.app/Contents/MacOS/mandrake-launcher")).unwrap(),
            b"new-mac-launcher"
        );
        assert_eq!(
            fs::read(install_root.join("Mandrake.app.old/Contents/MacOS/mandrake-launcher"))
                .unwrap(),
            b"old-mac-launcher"
        );
        assert_eq!(
            fs::read_to_string(install_root.join("mandrake.toml")).unwrap(),
            "mac_user = true\n"
        );

        let removed = cleanup_stale_backups_in(&install_root);
        assert_eq!(removed, 1);
        assert!(!install_root.join("Mandrake.app.old").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_location_detection_and_dev_build_and_readonly_guards() {
        assert!(looks_like_dev_build(Path::new(
            "/opt/dev/mandrake/target/debug/mandrake-launcher"
        )));
        assert!(looks_like_dev_build(Path::new(
            "/opt/dev/mandrake/target/x86_64-unknown-linux-gnu/release/mandrake-launcher"
        )));
        assert!(!looks_like_dev_build(Path::new(
            "/opt/mandrake/mandrake-launcher"
        )));
        assert!(!looks_like_dev_build(Path::new(
            "/Applications/Mandrake.app/Contents/MacOS/mandrake-launcher"
        )));

        let mac_loc = detect_install_location(
            Path::new("/Applications/Mandrake.app/Contents/MacOS/mandrake-launcher"),
            "macos",
        )
        .expect("macos loc");
        assert!(mac_loc.is_macos_bundle);
        assert_eq!(mac_loc.install_root, PathBuf::from("/Applications"));
        assert_eq!(
            mac_loc.launcher_exe,
            PathBuf::from("/Applications/Mandrake.app/Contents/MacOS/mandrake-launcher")
        );

        let linux_loc =
            detect_install_location(Path::new("/opt/mandrake/mandrake-launcher"), "linux")
                .expect("linux loc");
        assert!(!linux_loc.is_macos_bundle);
        assert_eq!(linux_loc.install_root, PathBuf::from("/opt/mandrake"));

        let dev_err = check_can_self_update(
            Path::new("/opt/dev/project/target/release/mandrake-launcher"),
            "linux",
        )
        .expect_err("dev build must be refused");
        assert!(dev_err.contains("target/"));

        let mac_non_bundle =
            check_can_self_update(Path::new("/usr/local/bin/mandrake-launcher"), "macos")
                .expect_err("macos non-bundle must be refused");
        assert!(mac_non_bundle.contains("Mandrake.app"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = fresh_temp_dir("readonly-guard");
            let ro_dir = dir.join("ro_install");
            fs::create_dir_all(&ro_dir).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

            let ro_res = check_install_writable(&ro_dir);
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
            let _ = fs::remove_dir_all(&dir);

            if std::env::var("USER").as_deref() != Ok("root") {
                let err = ro_res.expect_err("read-only dir must be refused");
                assert!(err.contains("not writable"), "unexpected err: {err}");
            }
        }
    }

    #[test]
    fn forwarded_relaunch_args_keeps_config_and_theme_and_drops_oneshot_flags() {
        let args = vec![
            "mandrake-launcher".to_owned(),
            "--config-dir".to_owned(),
            "/tmp/cfg".to_owned(),
            "--capture-tabs".to_owned(),
            "/tmp/shots".to_owned(),
            "--theme".to_owned(),
            "dark".to_owned(),
            "--scale".to_owned(),
            "150".to_owned(),
            "--report-crash".to_owned(),
            "/tmp/crash.json".to_owned(),
        ];
        assert_eq!(
            forwarded_relaunch_args(args),
            vec![
                "--config-dir",
                "/tmp/cfg",
                "--theme",
                "dark",
                "--scale",
                "150"
            ]
        );
    }

    #[test]
    fn streaming_http_download_verifies_sha256_and_reports_progress() {
        let payload = vec![b'M'; 128 * 1024 + 37];
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server_payload = payload.clone();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    server_payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&server_payload);
                let _ = stream.flush();
            }
        });

        let dir = fresh_temp_dir("http-stream");
        let dest = dir.join("downloaded.bin");
        let mut progress_events = Vec::new();
        let (bytes, actual_sha) = download_file_with_sha256(
            &format!("http://{addr}/mandrake-v0.2.0-linux-x86_64.tar.gz"),
            &dest,
            None,
            |d, t| progress_events.push((d, t)),
        )
        .expect("download from loopback");
        handle.join().expect("server thread");

        assert_eq!(bytes, payload.len() as u64);
        assert_eq!(actual_sha, expected_sha);
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(progress_events.len() >= 2);
        assert_eq!(
            progress_events.first(),
            Some(&(0, Some(payload.len() as u64)))
        );
        assert_eq!(
            progress_events.last(),
            Some(&(payload.len() as u64, Some(payload.len() as u64)))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_verify_and_install_verifies_checksum_and_aborts_on_mismatch() {
        let gz = gzip_tar_bytes(&[
            build_tar_entry("mandrake/", 0o755, b'5', b"", None),
            build_tar_entry(
                "mandrake/mandrake-launcher",
                0o755,
                b'0',
                b"v2-launcher",
                None,
            ),
            build_tar_entry("mandrake/mandrake", 0o755, b'0', b"v2-game", None),
        ]);
        let good_sha = sha256_hex(&gz);
        let asset_name = "mandrake-v0.2.0-linux-x86_64.tar.gz";
        let good_sums = format!("{good_sha}  {asset_name}\n");
        let bad_sums = format!("{}  {asset_name}\n", "0".repeat(64));

        let spawn_server = |archive_body: Vec<u8>, sums_body: Vec<u8>| {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("addr");
            let handle = std::thread::spawn(move || {
                for _ in 0..2 {
                    if let Ok((mut stream, _)) = listener.accept() {
                        let mut req = [0u8; 2048];
                        let n = stream.read(&mut req).unwrap_or(0);
                        let req_str = String::from_utf8_lossy(&req[..n]);
                        let body = if req_str.contains("SHA256SUMS.txt") {
                            &sums_body
                        } else {
                            &archive_body
                        };
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(body);
                        let _ = stream.flush();
                    }
                }
            });
            (addr, handle)
        };

        let target = ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        };

        let dir = fresh_temp_dir("e2e-verify");
        let install_root = dir.join("install");
        fs::create_dir_all(&install_root).unwrap();
        fs::write(install_root.join("mandrake-launcher"), b"v1-launcher").unwrap();
        fs::write(install_root.join("mandrake.toml"), b"user = 1\n").unwrap();

        let location = InstallLocation {
            install_root: install_root.clone(),
            launcher_exe: install_root.join("mandrake-launcher"),
            is_macos_bundle: false,
        };

        let (bad_addr, bad_handle) = spawn_server(gz.clone(), bad_sums.into_bytes());
        let bad_release = ReleaseInfo {
            tag_name: "v0.2.0".to_owned(),
            version: SemVer::parse("v0.2.0").unwrap(),
            html_url: GITHUB_RELEASES_PAGE_URL.to_owned(),
            body: String::new(),
            asset: Some(ReleaseAsset {
                name: asset_name.to_owned(),
                download_url: format!("http://{bad_addr}/{asset_name}"),
                size: gz.len() as u64,
            }),
            archive_format: Some(ArchiveFormat::TarGz),
            checksums_asset: Some(ReleaseAsset {
                name: "SHA256SUMS.txt".to_owned(),
                download_url: format!("http://{bad_addr}/SHA256SUMS.txt"),
                size: 100,
            }),
        };

        let mut stages = Vec::new();
        let err = download_verify_and_install(
            &bad_release,
            &location,
            target,
            |_, _| {},
            |s| stages.push(s.to_owned()),
        )
        .expect_err("checksum mismatch must abort");
        bad_handle.join().unwrap();
        assert!(err.contains("mismatch"));
        assert_eq!(stages, vec!["verifying"]);
        assert_eq!(
            fs::read(install_root.join("mandrake-launcher")).unwrap(),
            b"v1-launcher"
        );

        let (good_addr, good_handle) = spawn_server(gz.clone(), good_sums.into_bytes());
        let good_release = ReleaseInfo {
            asset: Some(ReleaseAsset {
                name: asset_name.to_owned(),
                download_url: format!("http://{good_addr}/{asset_name}"),
                size: gz.len() as u64,
            }),
            checksums_asset: Some(ReleaseAsset {
                name: "SHA256SUMS.txt".to_owned(),
                download_url: format!("http://{good_addr}/SHA256SUMS.txt"),
                size: 100,
            }),
            ..bad_release
        };

        stages.clear();
        let outcome = download_verify_and_install(
            &good_release,
            &location,
            target,
            |_, _| {},
            |s| stages.push(s.to_owned()),
        )
        .expect("matching checksum installs cleanly");
        good_handle.join().unwrap();
        assert_eq!(stages, vec!["verifying", "installing"]);
        assert!(
            outcome
                .updated_files
                .contains(&"mandrake-launcher".to_owned())
        );
        assert_eq!(
            fs::read(install_root.join("mandrake-launcher")).unwrap(),
            b"v2-launcher"
        );
        assert_eq!(
            fs::read_to_string(install_root.join("mandrake.toml")).unwrap(),
            "user = 1\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_checksums_asset_and_missing_entry_abort_before_archive_download() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let target = ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        };
        let asset_name = "mandrake-v0.2.0-linux-x86_64.tar.gz";
        let dir = fresh_temp_dir("missing-sums");
        let install_root = dir.join("install");
        fs::create_dir_all(&install_root).unwrap();
        let location = InstallLocation {
            install_root: install_root.clone(),
            launcher_exe: install_root.join("mandrake-launcher"),
            is_macos_bundle: false,
        };

        let no_sums_release = ReleaseInfo {
            tag_name: "v0.2.0".to_owned(),
            version: SemVer::parse("v0.2.0").unwrap(),
            html_url: GITHUB_RELEASES_PAGE_URL.to_owned(),
            body: String::new(),
            asset: Some(ReleaseAsset {
                name: asset_name.to_owned(),
                download_url: "https://github.com/bbeazley/mandrake/releases/download/v0.2.0/mandrake-v0.2.0-linux-x86_64.tar.gz".to_owned(),
                size: 100,
            }),
            archive_format: Some(ArchiveFormat::TarGz),
            checksums_asset: None,
        };
        let err =
            download_verify_and_install(&no_sums_release, &location, target, |_, _| {}, |_| {})
                .expect_err("missing SHA256SUMS.txt must be rejected");
        assert!(err.contains("SHA256SUMS.txt"));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let archive_hits = Arc::new(AtomicUsize::new(0));
        let archive_hits_bg = Arc::clone(&archive_hits);
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 2048];
                let n = stream.read(&mut req).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req[..n]);
                if !req_str.contains("SHA256SUMS.txt") {
                    archive_hits_bg.fetch_add(1, Ordering::Relaxed);
                }
                let body = format!("{}  other-platform.zip\n", "a".repeat(64));
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });

        let missing_entry_release = ReleaseInfo {
            asset: Some(ReleaseAsset {
                name: asset_name.to_owned(),
                download_url: format!("http://{addr}/{asset_name}"),
                size: 100,
            }),
            checksums_asset: Some(ReleaseAsset {
                name: "SHA256SUMS.txt".to_owned(),
                download_url: format!("http://{addr}/SHA256SUMS.txt"),
                size: 100,
            }),
            ..no_sums_release
        };
        let err = download_verify_and_install(
            &missing_entry_release,
            &location,
            target,
            |_, _| {},
            |_| {},
        )
        .expect_err("missing asset entry in SHA256SUMS.txt must fail fast");
        handle.join().unwrap();
        assert!(err.contains("does not contain a checksum entry"));
        assert_eq!(
            archive_hits.load(Ordering::Relaxed),
            0,
            "archive must not be downloaded when SHA256SUMS.txt lacks the target entry"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn github_host_allowlist_and_non_loopback_http_rejected() {
        let spoofed_userinfo_url = format!("https://{}@evil.example/SHA256SUMS.txt", "github.com");
        let payload = serde_json::json!({
            "tag_name": "v0.4.0",
            "html_url": "https://evil.example/releases/v0.4.0",
            "body": "",
            "assets": [
                {
                    "name": "mandrake-v0.4.0-linux-x86_64.tar.gz",
                    "browser_download_url": "https://evil.example/mandrake-v0.4.0-linux-x86_64.tar.gz",
                    "size": 123
                },
                {
                    "name": "mandrake-v0.4.0-windows-x86_64.zip",
                    "browser_download_url": "https://objects.githubusercontent.com/bucket/mandrake-v0.4.0-windows-x86_64.zip",
                    "size": 456
                },
                {
                    "name": "mandrake-v0.4.0-macos-arm64.zip",
                    "browser_download_url": "https://release-assets.githubusercontent.com/item/mandrake-v0.4.0-macos-arm64.zip",
                    "size": 789
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": spoofed_userinfo_url,
                    "size": 64
                }
            ]
        });
        let bytes = serde_json::to_vec(&payload).unwrap();

        let linux_info = parse_github_release(
            &bytes,
            ReleaseTarget {
                os: "linux",
                arch: "x86_64",
            },
        )
        .expect("parse");
        assert_eq!(linux_info.html_url, GITHUB_RELEASES_PAGE_URL);
        assert!(linux_info.asset.is_none());
        assert!(linux_info.checksums_asset.is_none());

        let win_info = parse_github_release(
            &bytes,
            ReleaseTarget {
                os: "windows",
                arch: "x86_64",
            },
        )
        .expect("parse win");
        assert!(win_info.asset.is_some());

        let mac_info = parse_github_release(
            &bytes,
            ReleaseTarget {
                os: "macos",
                arch: "aarch64",
            },
        )
        .expect("parse mac");
        assert!(mac_info.asset.is_some());

        for bad_url in [
            "http://github.com/bbeazley/mandrake/releases/download/v0.4.0/SHA256SUMS.txt",
            "https://github.com.evil.example/SHA256SUMS.txt",
            spoofed_userinfo_url.as_str(),
            "http://192.168.1.50/SHA256SUMS.txt",
        ] {
            assert!(
                !is_allowed_github_download_url(bad_url),
                "expected rejection for {bad_url}"
            );
            assert!(fetch_checksums_text(bad_url).is_err());
        }
    }

    #[test]
    fn tar_hardening_rejects_overflow_dir_payload_dir_cap_and_duplicate_entries() {
        let dir = fresh_temp_dir("tar-hardening");

        let pax_record = format!("29 size={}\n", u64::MAX);
        assert_eq!(pax_record.len(), 29);
        let overflow_gz = gzip_tar_bytes(&[
            build_tar_entry("PaxHeader", 0o644, b'x', pax_record.as_bytes(), None),
            build_tar_entry("mandrake/", 0o755, b'5', b"", None),
        ]);
        let mut dec = GzDecoder::new(Cursor::new(overflow_gz));
        let err = extract_tar_reader_to_dir(&mut dec, &dir.join("overflow"), Some("mandrake"))
            .expect_err("u64::MAX size + pad must fail with overflow");
        assert!(err.contains("overflow"), "unexpected err: {err}");

        let nonzero_dir_gz = gzip_tar_bytes(&[build_tar_entry(
            "mandrake/subdir",
            0o755,
            b'5',
            b"bad-dir-payload",
            None,
        )]);
        let mut dec = GzDecoder::new(Cursor::new(nonzero_dir_gz));
        let err = extract_tar_reader_to_dir(&mut dec, &dir.join("dir_payload"), Some("mandrake"))
            .expect_err("non-zero size on b'5' dir must fail");
        assert!(err.contains("non-zero size"), "unexpected err: {err}");

        let many_dirs: Vec<Vec<u8>> = (0..=MAX_TAR_ENTRIES)
            .map(|i| build_tar_entry(&format!("mandrake/d{i}"), 0o755, b'5', b"", None))
            .collect();
        let cap_gz = gzip_tar_bytes(&many_dirs);
        let mut dec = GzDecoder::new(Cursor::new(cap_gz));
        let err = extract_tar_reader_to_dir(&mut dec, &dir.join("dir_cap"), Some("mandrake"))
            .expect_err("excessive b'5' dirs must exceed entry cap");
        assert!(err.contains("maximum entry limit"), "unexpected err: {err}");

        let dup_tar_gz = gzip_tar_bytes(&[
            build_tar_entry("mandrake/mandrake-launcher", 0o755, b'0', b"one", None),
            build_tar_entry("mandrake/./mandrake-launcher", 0o755, b'0', b"two", None),
        ]);
        let mut dec = GzDecoder::new(Cursor::new(dup_tar_gz));
        let err = extract_tar_reader_to_dir(&mut dec, &dir.join("dup_tar"), Some("mandrake"))
            .expect_err("duplicate normalized tar paths must be rejected");
        assert!(err.contains("duplicate"), "unexpected err: {err}");

        let dup_zip_bytes = build_stored_zip(&[
            ("mandrake/mandrake-launcher.exe", b"one"),
            ("mandrake-launcher.exe", b"two"),
        ]);
        let dup_zip_path = dir.join("dup.zip");
        fs::write(&dup_zip_path, &dup_zip_bytes).unwrap();
        let win_root = dir.join("win_install");
        fs::create_dir_all(&win_root).unwrap();
        let err = install_windows_zip(&dup_zip_path, &win_root)
            .expect_err("duplicate normalized zip paths must be rejected");
        assert!(err.contains("duplicate"), "unexpected err: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_zip_prevalidation_symlink_checks_and_rollback() {
        let dir = fresh_temp_dir("macos-hardening");

        let bad_zip = build_stored_zip(&[("../escape.txt", b"evil")]);
        let bad_zip_path = dir.join("bad-mac.zip");
        fs::write(&bad_zip_path, &bad_zip).unwrap();
        let err = validate_macos_zip_archive(&bad_zip_path)
            .expect_err("unsafe path in macOS zip must be rejected before ditto");
        assert!(err.contains("unsafe") || err.contains("Refused"));

        let good_zip = build_stored_zip(&[
            ("Mandrake.app/Contents/MacOS/mandrake-launcher", b"bin"),
            ("README.txt", b"readme"),
        ]);
        let good_zip_path = dir.join("good-mac.zip");
        fs::write(&good_zip_path, &good_zip).unwrap();
        assert!(validate_macos_zip_archive(&good_zip_path).is_ok());

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            let install_root = dir.join("apps_sym");
            fs::create_dir_all(&install_root).unwrap();
            let stage_top = dir.join("stage_top_sym");
            let launcher = stage_top.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
            fs::create_dir_all(launcher.parent().unwrap()).unwrap();
            fs::write(&launcher, b"bin").unwrap();
            symlink("/etc/hosts", stage_top.join("README.txt")).unwrap();
            let err = install_macos_staged(&stage_top, &install_root)
                .expect_err("top-level symlink must be rejected");
            assert!(err.contains("symlink"), "unexpected err: {err}");

            let stage_esc = dir.join("stage_esc_sym");
            let launcher = stage_esc.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
            fs::create_dir_all(launcher.parent().unwrap()).unwrap();
            fs::write(&launcher, b"bin").unwrap();
            symlink(
                "../../../outside",
                stage_esc.join("Mandrake.app/Contents/escape"),
            )
            .unwrap();
            let err = install_macos_staged(&stage_esc, &install_root)
                .expect_err("bundle-escaping symlink must be rejected");
            assert!(err.contains("escaping"), "unexpected err: {err}");

            let stage_ok = dir.join("stage_ok_sym");
            let launcher = stage_ok.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
            fs::create_dir_all(launcher.parent().unwrap()).unwrap();
            fs::write(&launcher, b"bin-ok").unwrap();
            let res_dir = stage_ok.join("Mandrake.app/Contents/Resources");
            fs::create_dir_all(&res_dir).unwrap();
            symlink("../MacOS/mandrake-launcher", res_dir.join("launcher-link")).unwrap();
            let ok_install_root = dir.join("apps_ok_sym");
            fs::create_dir_all(&ok_install_root).unwrap();
            assert!(install_macos_staged(&stage_ok, &ok_install_root).is_ok());

            if std::env::var("USER").as_deref() != Ok("root") {
                let rb_root = dir.join("apps_rollback");
                let old_m = rb_root.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
                fs::create_dir_all(old_m.parent().unwrap()).unwrap();
                fs::write(&old_m, b"v1-launcher").unwrap();
                let old_b =
                    rb_root.join("Mandrake Ballistic.app/Contents/MacOS/mandrake-ballistic");
                fs::create_dir_all(old_b.parent().unwrap()).unwrap();
                fs::write(&old_b, b"v1-ballistic").unwrap();

                let locked_parent = rb_root.join("Mandrake Ballistic.app.old/locked");
                fs::create_dir_all(&locked_parent).unwrap();
                fs::write(locked_parent.join("blocker"), b"x").unwrap();
                fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o555)).unwrap();

                let rb_stage = dir.join("stage_rollback");
                let new_m = rb_stage.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
                fs::create_dir_all(new_m.parent().unwrap()).unwrap();
                fs::write(&new_m, b"v2-launcher").unwrap();
                let new_b =
                    rb_stage.join("Mandrake Ballistic.app/Contents/MacOS/mandrake-ballistic");
                fs::create_dir_all(new_b.parent().unwrap()).unwrap();
                fs::write(&new_b, b"v2-ballistic").unwrap();

                let err = install_macos_staged(&rb_stage, &rb_root)
                    .expect_err("blocked second bundle backup removal must trigger rollback");
                fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o755)).unwrap();
                assert!(err.contains("Mandrake Ballistic.app.old"), "err: {err}");
                assert_eq!(
                    fs::read(rb_root.join("Mandrake.app/Contents/MacOS/mandrake-launcher"))
                        .unwrap(),
                    b"v1-launcher",
                    "Mandrake.app must be rolled back to v1 on partial failure"
                );
                assert!(
                    !rb_root.join("Mandrake.app.old").exists(),
                    "Mandrake.app.old must be restored during rollback"
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn forwarded_relaunch_args_omits_stale_cli_theme_or_scale_when_changed_in_session() {
        let raw: Vec<String> = [
            "mandrake-launcher",
            "--config-dir",
            "/tmp/cfg",
            "--theme",
            "dark",
            "--scale",
            "175%",
            "--capture-tabs",
            "/tmp/shots",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        assert_eq!(
            forwarded_relaunch_args_with_overrides(raw.clone(), true, true),
            vec![
                "--config-dir",
                "/tmp/cfg",
                "--theme",
                "dark",
                "--scale",
                "175%"
            ]
        );
        assert_eq!(
            forwarded_relaunch_args_with_overrides(raw.clone(), false, true),
            vec!["--config-dir", "/tmp/cfg", "--scale", "175%"]
        );
        assert_eq!(
            forwarded_relaunch_args_with_overrides(raw.clone(), true, false),
            vec!["--config-dir", "/tmp/cfg", "--theme", "dark"]
        );
        assert_eq!(
            forwarded_relaunch_args_with_overrides(raw, false, false),
            vec!["--config-dir", "/tmp/cfg"]
        );

        let raw_eq: Vec<String> = [
            "mandrake-launcher",
            "--config-dir=/tmp/cfg",
            "--theme=light",
            "--scale=150%",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            forwarded_relaunch_args_with_overrides(raw_eq, false, false),
            vec!["--config-dir=/tmp/cfg"]
        );
    }

    #[test]
    fn future_proof_release_file_and_executable_and_macos_bundle_allowlists() {
        for allowed in [
            "mandrake",
            "mandrake.exe",
            "mandrake.sh",
            "mandrake-launcher",
            "mandrake-launcher.exe",
            "mandrake-ballistic",
            "mandrake-ballistic.exe",
            "mandrake-server",
            "mandrake-server.exe",
            "mandrake-replay_tool",
            "mandrake-replay_tool.exe",
            "mandrake-0tool-2",
            "mandrake.original.toml",
            "server.example.toml",
            "future.tool.example.toml",
            "custom_cfg.original.toml",
            "README.txt",
            "THIRD_PARTY_NOTICES.md",
            "LICENSE-MIT",
            "LICENSE-APACHE-2.0",
        ] {
            assert!(
                is_allowed_release_file(allowed),
                "expected allowed release file: {allowed}"
            );
        }

        for rejected in [
            "",
            ".hidden",
            ".example.toml",
            ".mandrake-server",
            "mandrake-",
            "mandrake-.exe",
            "mandrake--bad",
            "mandrake-_bad",
            "mandrake-Server",
            "mandrake-server.toml",
            "mandrake-server.exe.exe",
            "mandrake-server.old",
            "mandrake-server.dll",
            "mandrake.toml",
            "server.toml",
            "launcher.toml",
            "controls.toml",
            "presets.toml",
            "evil.exe",
            "foo..bar.example.toml",
            ".foo.example.toml",
            "sub/mandrake-server",
            "sub\\mandrake-server.exe",
            "LICENSE-",
            "LICENSE-../evil",
        ] {
            assert!(
                !is_allowed_release_file(rejected),
                "expected rejected release file: {rejected}"
            );
        }

        #[cfg(unix)]
        {
            for exec in [
                "mandrake",
                "mandrake.sh",
                "mandrake-launcher",
                "mandrake-ballistic",
                "mandrake-server",
                "mandrake-future_tool2",
            ] {
                assert!(
                    is_executable_release_file(exec),
                    "expected executable: {exec}"
                );
            }
            for non_exec in [
                "mandrake.exe",
                "mandrake-server.exe",
                "mandrake-server.toml",
                "server.example.toml",
                "README.txt",
                "mandrake-",
                "mandrake--bad",
            ] {
                assert!(
                    !is_executable_release_file(non_exec),
                    "expected non-executable: {non_exec}"
                );
            }
        }

        for bundle in [
            "Mandrake.app",
            "Mandrake Ballistic.app",
            "Mandrake Server.app",
            "Mandrake Dedicated_Server-2.app",
        ] {
            assert!(
                is_allowed_macos_bundle(bundle),
                "expected allowed macOS bundle: {bundle}"
            );
        }

        for bad_bundle in [
            "Mandrake .app",
            "Mandrake  .app",
            "Mandrake  Server.app",
            "Mandrake Server .app",
            "Mandrake ../Evil.app",
            "Mandrake Foo/Bar.app",
            "Other.app",
            "Mandrake.app.old",
            "",
        ] {
            assert!(
                !is_allowed_macos_bundle(bad_bundle),
                "expected rejected macOS bundle: {bad_bundle}"
            );
        }
    }

    #[test]
    fn macos_staged_install_discovers_future_bundles_and_companion_binaries() {
        let dir = fresh_temp_dir("macos-future-bundles");
        let install_root = dir.join("Applications");
        let stage_dir = dir.join("stage");
        fs::create_dir_all(&install_root).unwrap();

        let new_launcher = stage_dir.join("Mandrake.app/Contents/MacOS/mandrake-launcher");
        fs::create_dir_all(new_launcher.parent().unwrap()).unwrap();
        fs::write(&new_launcher, b"mac-launcher").unwrap();

        let new_server_app = stage_dir.join("Mandrake Server.app/Contents/MacOS/mandrake-server");
        fs::create_dir_all(new_server_app.parent().unwrap()).unwrap();
        fs::write(&new_server_app, b"mac-server-app").unwrap();

        let ignored_app = stage_dir.join("Other.app/Contents/MacOS/other");
        fs::create_dir_all(ignored_app.parent().unwrap()).unwrap();
        fs::write(&ignored_app, b"ignored").unwrap();

        fs::write(stage_dir.join("mandrake-server"), b"cli-server").unwrap();
        fs::write(stage_dir.join("server.example.toml"), b"port = 3453\n").unwrap();
        fs::write(stage_dir.join("server.toml"), b"DO_NOT_INSTALL").unwrap();

        let installed = install_macos_staged(&stage_dir, &install_root).expect("macos install");
        assert_eq!(installed.first().map(String::as_str), Some("Mandrake.app"));
        assert!(installed.contains(&"Mandrake Server.app".to_owned()));
        assert!(installed.contains(&"mandrake-server".to_owned()));
        assert!(installed.contains(&"server.example.toml".to_owned()));
        assert!(!installed.contains(&"Other.app".to_owned()));
        assert!(!installed.contains(&"server.toml".to_owned()));

        assert_eq!(
            fs::read(install_root.join("Mandrake Server.app/Contents/MacOS/mandrake-server"))
                .unwrap(),
            b"mac-server-app"
        );
        assert_eq!(
            fs::read(install_root.join("mandrake-server")).unwrap(),
            b"cli-server"
        );
        assert!(!install_root.join("Other.app").exists());
        assert!(!install_root.join("server.toml").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
