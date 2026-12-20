use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use mandrake_common::desktop::write_replacing_private;

pub const KEYS_SUBDIR: &str = "bagrada_keys";
const MAX_DEVICE_KEY_BYTES: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
pub struct DeviceKey(String);

impl DeviceKey {
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            return Err("Bagrada device key cannot be empty.".to_owned());
        }
        if trimmed.len() > MAX_DEVICE_KEY_BYTES {
            return Err("Bagrada device key exceeds maximum allowed length.".to_owned());
        }
        if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err("Bagrada device key contains invalid control characters.".to_owned());
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey([REDACTED])")
    }
}

pub fn validate_title_slug(slug: &str) -> Result<&str, String> {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return Err(
            "Title slug must be 1 to 32 characters of lowercase a-z, 0-9, '-' or '_'.".to_owned(),
        );
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err("Title slug must start with a lowercase letter or digit.".to_owned());
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(
            "Title slug may only contain lowercase letters, digits, '-' and '_'.".to_owned(),
        );
    }
    Ok(slug)
}

pub fn normalize_title_slug(raw: &str) -> Result<String, String> {
    let lowered = raw.trim().to_ascii_lowercase();
    validate_title_slug(&lowered)?;
    Ok(lowered)
}

pub fn key_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(KEYS_SUBDIR)
}

pub fn key_file_path(config_dir: &Path, slug: &str) -> Result<PathBuf, String> {
    let valid = validate_title_slug(slug)?;
    Ok(key_dir(config_dir).join(format!("{valid}.key")))
}

fn ensure_private_key_dir(config_dir: &Path) -> Result<PathBuf, String> {
    let dir = key_dir(config_dir);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create Bagrada key folder {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
            format!(
                "Failed to set private permissions on {}: {e}",
                dir.display()
            )
        })?;
    }
    Ok(dir)
}

pub fn save_device_key(config_dir: &Path, slug: &str, raw_key: &str) -> Result<(), String> {
    let valid_slug = validate_title_slug(slug)?;
    let key = DeviceKey::new(raw_key)?;
    let dir = ensure_private_key_dir(config_dir)?;
    let path = dir.join(format!("{valid_slug}.key"));
    write_replacing_private(&path, key.as_str().as_bytes())
        .map_err(|e| format!("Failed to save Bagrada device key: {e}"))
}

pub fn load_device_key(config_dir: &Path, slug: &str) -> Result<Option<DeviceKey>, String> {
    let path = key_file_path(config_dir, slug)?;
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Failed to open Bagrada device key file: {e}")),
    };
    let mut buf = Vec::new();
    file.take((MAX_DEVICE_KEY_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read Bagrada device key file: {e}"))?;
    if buf.len() > MAX_DEVICE_KEY_BYTES {
        return Err("Stored Bagrada device key file exceeds maximum allowed size.".to_owned());
    }
    let text = String::from_utf8(buf)
        .map_err(|_| "Stored Bagrada device key file is not valid UTF-8.".to_owned())?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    DeviceKey::new(text).map(Some)
}

pub fn has_device_key(config_dir: &Path, slug: &str) -> bool {
    load_device_key(config_dir, slug).ok().flatten().is_some()
}

pub fn delete_device_key(config_dir: &Path, slug: &str) -> Result<bool, String> {
    let path = key_file_path(config_dir, slug)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Failed to remove Bagrada device key file: {e}")),
    }
}
