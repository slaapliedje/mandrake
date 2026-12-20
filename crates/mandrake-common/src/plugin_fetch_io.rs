#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, SystemTime};

use crate::VirtualFileSystem;
use crate::plugin_registry::{ParsedUrl, validate_fetch_url};
#[cfg(not(target_arch = "wasm32"))]
use crate::plugin_registry::{PluginRegistryManifest, resolve_redirect_url};

pub const MAX_HTTP_REDIRECTS: usize = 5;
pub const MANIFEST_CACHE_TTL_SECS: u64 = 15 * 60;
pub const PLUGIN_REGISTRY_SIDECAR_NAMES: &[&str] = &[
    "plugin-registry.toml",
    "plugin-registry.json",
    "plugin_registry.json",
];

#[derive(Clone, Debug)]
pub struct FetchUrlPolicy {
    pub allowed_hosts: Vec<String>,
    pub allow_insecure_loopback_http: bool,
}

impl FetchUrlPolicy {
    pub fn production(allowed_hosts: Vec<String>) -> Self {
        Self {
            allowed_hosts,
            allow_insecure_loopback_http: false,
        }
    }

    pub fn for_loopback_tests(allowed_hosts: Vec<String>) -> Self {
        Self {
            allowed_hosts,
            allow_insecure_loopback_http: true,
        }
    }

    pub fn validate_url(&self, url: &str) -> Result<ParsedUrl, String> {
        validate_fetch_url(url, &self.allowed_hosts, self.allow_insecure_loopback_http)
            .map_err(|e| e.to_string())
    }
}

pub fn resolve_existing_ci_vfs_path(
    vfs: &dyn VirtualFileSystem,
    dir: &str,
    file_name: &str,
) -> String {
    let dir_clean = dir.trim_end_matches(['/', '\\']);
    let exact = if dir_clean.is_empty() {
        file_name.to_owned()
    } else {
        format!("{dir_clean}/{file_name}")
    };
    let mut matches: Vec<String> = Vec::new();
    for entry in vfs.list_dir(dir_clean) {
        if !vfs.is_file(&entry) {
            continue;
        }
        let Some(base) = entry.rsplit(['/', '\\']).next() else {
            continue;
        };
        if base == file_name {
            return entry;
        }
        if base.eq_ignore_ascii_case(file_name) {
            matches.push(entry);
        }
    }
    matches.sort();
    matches.into_iter().next().unwrap_or(exact)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_existing_ci_path(dir: &Path, file_name: &str) -> PathBuf {
    let exact = dir.join(file_name);
    let Ok(entries) = fs::read_dir(dir) else {
        return exact;
    };
    let target = std::ffi::OsStr::new(file_name);
    let mut matches: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let os_name = entry.file_name();
        if os_name == target {
            return dir.join(os_name);
        }
        if os_name.to_string_lossy().eq_ignore_ascii_case(file_name) {
            matches.push(dir.join(os_name));
        }
    }
    matches.sort();
    matches.into_iter().next().unwrap_or(exact)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_plugin_registry_sidecar(config_dir: &Path) -> PathBuf {
    for &name in PLUGIN_REGISTRY_SIDECAR_NAMES {
        let candidate = config_dir.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    config_dir.join(PLUGIN_REGISTRY_SIDECAR_NAMES[0])
}

#[cfg(not(target_arch = "wasm32"))]
pub fn plugin_registry_cache_path_in_dir(config_dir: &Path, registry_url: &str) -> PathBuf {
    let mut hasher = crate::report::Sha256::new();
    hasher.update(registry_url.trim().as_bytes());
    let key = crate::report::hex_encode(&hasher.finalize());
    config_dir
        .join("cache")
        .join(format!("plugin_registry_{}.json", &key[..16]))
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct HttpResponseHead {
    pub status: u16,
    pub location: Option<String>,
    pub content_length: Option<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
pub fn http_get_with_validated_redirects<R>(
    initial_url: &str,
    policy: &FetchUrlPolicy,
    mut send_get: impl FnMut(&str) -> Result<(HttpResponseHead, R), String>,
) -> Result<(String, HttpResponseHead, R), String> {
    let mut current_url = initial_url.trim().to_owned();
    for hop in 0..=MAX_HTTP_REDIRECTS {
        let parsed = policy.validate_url(&current_url)?;
        let (head, resp) = send_get(&current_url)?;
        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_HTTP_REDIRECTS {
                return Err(format!(
                    "too many redirects (exceeded limit of {MAX_HTTP_REDIRECTS}) starting from {initial_url}"
                ));
            }
            let location = head
                .location
                .as_deref()
                .ok_or_else(|| format!("redirect HTTP {} missing Location header", head.status))?;
            let next_url = resolve_redirect_url(&parsed, location).map_err(|e| e.to_string())?;
            policy.validate_url(&next_url)?;
            current_url = next_url;
            continue;
        }
        if head.status != 200 {
            return Err(format!(
                "server returned HTTP {} for {current_url}",
                head.status
            ));
        }
        return Ok((current_url, head, resp));
    }
    Err(format!("too many redirects from {initial_url}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_bounded_stream(
    reader: &mut dyn Read,
    content_length: Option<u64>,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    if let Some(len) = content_length
        && len > max_bytes
    {
        return Err(format!(
            "response size {len} bytes exceeds limit of {max_bytes}"
        ));
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err("cancelled".to_owned());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("failed reading HTTP body: {e}"))?;
        if n == 0 {
            break;
        }
        let next_len = (out.len() as u64).saturating_add(n as u64);
        if next_len > max_bytes {
            return Err(format!("response exceeded limit of {max_bytes} bytes"));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
pub struct StagingPartFile {
    path: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl StagingPartFile {
    pub fn create(dir: &Path, prefix: &str) -> Result<(Self, File), String> {
        static PART_SEQ: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let pid = std::process::id();
        loop {
            let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".{prefix}-{pid}-{seq}.part"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok((Self { path }, file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for StagingPartFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn stream_to_staging_file(
    reader: &mut dyn Read,
    mut part_file: File,
    label: &str,
    content_length: Option<u64>,
    expected_size: u64,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, String> {
    if let Some(len) = content_length
        && len > max_bytes
    {
        return Err(format!(
            "{label}: response Content-Length {len} exceeds cap of {max_bytes} bytes"
        ));
    }
    let expected_total = if expected_size > 0 {
        expected_size
    } else {
        content_length.unwrap_or(0)
    };
    on_progress(0, expected_total);

    let mut buf = [0u8; 32 * 1024];
    let mut downloaded = 0u64;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err("cancelled".to_owned());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("failed downloading {label}: {e}"))?;
        if n == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded > max_bytes {
            return Err(format!(
                "{label}: downloaded stream exceeds cap of {max_bytes} bytes"
            ));
        }
        part_file
            .write_all(&buf[..n])
            .map_err(|e| format!("failed writing staging file: {e}"))?;
        on_progress(downloaded, expected_total.max(downloaded));
    }
    part_file
        .sync_all()
        .map_err(|e| format!("failed flushing staging file: {e}"))?;
    drop(part_file);

    if expected_size > 0 && downloaded != expected_size {
        return Err(format!(
            "{label}: downloaded size {downloaded} bytes does not match manifest size {expected_size} bytes"
        ));
    }
    Ok(downloaded)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_cached_manifest_if_fresh(
    cache_path: &Path,
    parse_manifest: fn(&[u8]) -> Result<PluginRegistryManifest, String>,
) -> Option<PluginRegistryManifest> {
    let meta = fs::metadata(cache_path).ok()?;
    let modified = meta.modified().ok()?;
    let age = SystemTime::now().duration_since(modified).ok()?;
    if age > Duration::from_secs(MANIFEST_CACHE_TTL_SECS) {
        return None;
    }
    let bytes = fs::read(cache_path).ok()?;
    parse_manifest(&bytes).ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_manifest_cache(cache_path: &Path, manifest: &PluginRegistryManifest) {
    let Ok(bytes) = manifest.to_json_vec() else {
        return;
    };
    let _ = crate::desktop::write_replacing(cache_path, &bytes);
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn fetch_manifest_with_sidecar_and_cache(
    registry_url: &str,
    cache_path: Option<&Path>,
    sidecar_path: Option<&Path>,
    policy: &FetchUrlPolicy,
    force_refresh: bool,
    empty_url_err: &str,
    parse_manifest: fn(&[u8]) -> Result<PluginRegistryManifest, String>,
    fetch_remote: impl FnOnce(&str) -> Result<Vec<u8>, String>,
) -> Result<PluginRegistryManifest, String> {
    let trimmed_url = registry_url.trim();
    if trimmed_url.is_empty() {
        if let Some(sidecar) = sidecar_path
            && sidecar.is_file()
        {
            let bytes = fs::read(sidecar).map_err(|e| format!("{}: {e}", sidecar.display()))?;
            return parse_manifest(&bytes);
        }
        return Err(empty_url_err.to_owned());
    }

    policy.validate_url(trimmed_url)?;
    if !force_refresh
        && let Some(cache) = cache_path
        && let Some(cached) = read_cached_manifest_if_fresh(cache, parse_manifest)
    {
        return Ok(cached);
    }

    let fetch_res = (|| -> Result<PluginRegistryManifest, String> {
        let bytes = fetch_remote(trimmed_url)?;
        let manifest = parse_manifest(&bytes)?;
        if let Some(cache) = cache_path {
            write_manifest_cache(cache, &manifest);
        }
        Ok(manifest)
    })();

    if fetch_res.is_err()
        && let Some(cache) = cache_path
        && cache.is_file()
        && let Ok(bytes) = fs::read(cache)
        && let Ok(stale) = parse_manifest(&bytes)
    {
        return Ok(stale);
    }
    fetch_res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryVfs;

    #[test]
    fn vfs_case_insensitive_lookup_reuses_existing_casing() {
        struct CaseInsensitiveFileVfs {
            files: Vec<String>,
            list_enabled: bool,
        }

        impl VirtualFileSystem for CaseInsensitiveFileVfs {
            fn read_file(&self, path: &str) -> Result<Vec<u8>, crate::M2Error> {
                Err(crate::M2Error::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    path,
                )))
            }

            fn open_reader(
                &self,
                path: &str,
            ) -> Result<Box<dyn crate::SeekableRead + Send>, crate::M2Error> {
                Err(crate::M2Error::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    path,
                )))
            }

            fn exists(&self, path: &str) -> bool {
                self.is_file(path)
            }

            fn is_file(&self, path: &str) -> bool {
                self.files.iter().any(|f| f.eq_ignore_ascii_case(path))
            }

            fn list_dir(&self, dir: &str) -> Vec<String> {
                if !self.list_enabled {
                    return Vec::new();
                }
                let prefix = format!("{}/", dir.trim_end_matches('/'));
                self.files
                    .iter()
                    .filter(|f| {
                        f.len() > prefix.len() && f[..prefix.len()].eq_ignore_ascii_case(&prefix)
                    })
                    .cloned()
                    .collect()
            }
        }

        let vfs = MemoryVfs::new();
        vfs.insert("/game/plugins/chimera", b"old".to_vec());
        assert_eq!(
            resolve_existing_ci_vfs_path(&vfs, "/game/plugins", "Chimera"),
            "/game/plugins/chimera"
        );
        assert_eq!(
            resolve_existing_ci_vfs_path(&vfs, "/game/plugins", "NewMod"),
            "/game/plugins/NewMod"
        );

        vfs.insert("/game/plugins/Chimera", b"upper".to_vec());
        assert_eq!(
            resolve_existing_ci_vfs_path(&vfs, "/game/plugins", "chimera"),
            "/game/plugins/chimera"
        );
        assert_eq!(
            resolve_existing_ci_vfs_path(&vfs, "/game/plugins", "Chimera"),
            "/game/plugins/Chimera"
        );
        assert_eq!(
            resolve_existing_ci_vfs_path(&vfs, "/game/plugins", "CHIMERA"),
            "/game/plugins/Chimera"
        );

        let ci_vfs = CaseInsensitiveFileVfs {
            files: vec!["/game/plugins/Chimera".to_owned()],
            list_enabled: true,
        };
        assert!(ci_vfs.is_file("/game/plugins/chimera"));
        assert_eq!(
            resolve_existing_ci_vfs_path(&ci_vfs, "/game/plugins", "chimera"),
            "/game/plugins/Chimera"
        );

        let no_list_ci_vfs = CaseInsensitiveFileVfs {
            files: vec!["/game/plugins/Chimera".to_owned()],
            list_enabled: false,
        };
        assert_eq!(
            resolve_existing_ci_vfs_path(&no_list_ci_vfs, "/game/plugins", "chimera"),
            "/game/plugins/chimera"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn disk_case_insensitive_lookup_preserves_on_disk_casing_and_prefers_exact() {
        let dir =
            std::env::temp_dir().join(format!("mandrake-common-ci-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(dir.join("Chimera"), b"v1").unwrap();
        assert_eq!(
            resolve_existing_ci_path(&dir, "chimera"),
            dir.join("Chimera")
        );
        assert_eq!(
            resolve_existing_ci_path(&dir, "CHIMERA"),
            dir.join("Chimera")
        );
        assert_eq!(
            resolve_existing_ci_path(&dir, "Chimera"),
            dir.join("Chimera")
        );
        assert_eq!(resolve_existing_ci_path(&dir, "NewMod"), dir.join("NewMod"));
        assert_eq!(
            resolve_existing_ci_path(&dir.join("missing"), "NewMod"),
            dir.join("missing").join("NewMod")
        );

        fs::write(dir.join("chimera"), b"v2").unwrap();
        if fs::read_dir(&dir).unwrap().count() == 2 {
            assert_eq!(
                resolve_existing_ci_path(&dir, "chimera"),
                dir.join("chimera")
            );
            assert_eq!(
                resolve_existing_ci_path(&dir, "Chimera"),
                dir.join("Chimera")
            );
            assert_eq!(
                resolve_existing_ci_path(&dir, "CHIMERA"),
                dir.join("Chimera")
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sidecar_resolution_prefers_toml_then_hyphen_json_then_underscore_json() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-common-sidecar-order-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        assert_eq!(
            resolve_plugin_registry_sidecar(&dir),
            dir.join("plugin-registry.toml")
        );

        fs::write(dir.join("plugin_registry.json"), b"{}").unwrap();
        assert_eq!(
            resolve_plugin_registry_sidecar(&dir),
            dir.join("plugin_registry.json")
        );

        fs::write(dir.join("plugin-registry.json"), b"{}").unwrap();
        assert_eq!(
            resolve_plugin_registry_sidecar(&dir),
            dir.join("plugin-registry.json")
        );

        fs::write(dir.join("plugin-registry.toml"), b"schema_version = 1\n").unwrap();
        assert_eq!(
            resolve_plugin_registry_sidecar(&dir),
            dir.join("plugin-registry.toml")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
