#[cfg(target_arch = "wasm32")]
use std::path::Path;
use std::sync::Arc;
#[cfg(target_arch = "wasm32")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_arch = "wasm32")]
use std::sync::mpsc::Sender;

use mandrake_common::plugin_fetch_io::resolve_existing_ci_vfs_path;
#[cfg(target_arch = "wasm32")]
use mandrake_common::plugin_registry::{ArchiveKind, sanitize_peer_plugin_filename};
use mandrake_common::plugin_registry::{is_protected_stock_archive_name, parse_http_url};
#[cfg(target_arch = "wasm32")]
use mandrake_session::plugin_fetch::{
    MissingPluginSpec, PluginFetchConfirmItem, PluginFetchEvent, PluginFetchSource,
};
use mandrake_tag::plugin_catalog::VerifiedMyth2Plugin;

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn verify_myth2_plugin_shared_type1(
    bytes: &Arc<Vec<u8>>,
    target_name: &str,
    checksum: u32,
    max_bytes: u64,
) -> Result<VerifiedMyth2Plugin, String> {
    if checksum == 0 || checksum == u32::MAX {
        return Err(format!("refused invalid plugin checksum 0x{checksum:08x}"));
    }
    if is_protected_stock_archive_name(target_name) {
        return Err(format!(
            "refused protected stock or patch archive `{target_name}`"
        ));
    }
    let len = bytes.len() as u64;
    if len > max_bytes {
        return Err(format!("{len} bytes, more than the cap of {max_bytes}"));
    }
    let verified = mandrake_tag::plugin_catalog::verify_myth2_plugin_shared(
        Arc::clone(bytes),
        target_name,
        Some(checksum),
        max_bytes,
    )?;
    if verified.header_type != mandrake_tag::tag_files::TYPE_PLUGIN {
        return Err(format!(
            "a file of type {}, not a plugin",
            verified.header_type
        ));
    }
    Ok(verified)
}

#[cfg(test)]
pub(crate) fn verify_myth2_plugin_bytes_type1(
    bytes: &[u8],
    target_name: &str,
    checksum: u32,
    max_bytes: u64,
) -> Result<VerifiedMyth2Plugin, String> {
    if checksum == 0 || checksum == u32::MAX {
        return Err(format!("refused invalid plugin checksum 0x{checksum:08x}"));
    }
    if is_protected_stock_archive_name(target_name) {
        return Err(format!(
            "refused protected stock or patch archive `{target_name}`"
        ));
    }
    let len = bytes.len() as u64;
    if len > max_bytes {
        return Err(format!("{len} bytes, more than the cap of {max_bytes}"));
    }
    let verified = mandrake_tag::plugin_catalog::verify_myth2_plugin_slice(
        bytes,
        target_name,
        Some(checksum),
        max_bytes,
    )?;
    if verified.header_type != mandrake_tag::tag_files::TYPE_PLUGIN {
        return Err(format!(
            "a file of type {}, not a plugin",
            verified.header_type
        ));
    }
    Ok(verified)
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn check_existing_vfs_plugin(
    dir_clean: &str,
    clean_target: &str,
    checksum: u32,
    max_bytes: u64,
) -> Result<(String, Option<VerifiedMyth2Plugin>), String> {
    let vfs = mandrake_common::game_vfs();
    let vfs_path = resolve_existing_ci_vfs_path(vfs, dir_clean, clean_target);
    if !vfs.exists(&vfs_path) {
        return Ok((vfs_path, None));
    }
    let existing = vfs
        .read_file_shared(&vfs_path)
        .map_err(|_| format!("refused to overwrite existing plugin file `{vfs_path}`"))?;
    match verify_myth2_plugin_shared_type1(&existing, clean_target, checksum, max_bytes) {
        Ok(verified) => Ok((vfs_path, Some(verified))),
        Err(_) => Err(format!(
            "refused to overwrite existing plugin file `{vfs_path}`"
        )),
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn resolve_wasm_plugin_base_urls(
    metaserver_host: Option<&str>,
    origin: Option<&crate::metaserver::WebOrigin>,
) -> Vec<String> {
    let mut bases = vec!["/plugins/".to_owned(), "/api/plugins/".to_owned()];
    let Some(raw) = metaserver_host else {
        return bases;
    };
    let trimmed = raw.trim();
    let candidate = if let Some(rest) = trimmed.strip_prefix("wss://") {
        Some(format!("https://{rest}"))
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        Some(format!("http://{rest}"))
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_owned())
    } else {
        None
    };
    let Some(url) = candidate else {
        return bases;
    };
    let Ok(parsed) = parse_http_url(&url) else {
        return bases;
    };
    let origin_parsed = origin.and_then(|o| {
        let scheme = if o.is_https { "https" } else { "http" };
        parse_http_url(&format!("{scheme}://{}/", o.host)).ok()
    });
    let same_origin = origin_parsed.as_ref().is_some_and(|o| {
        o.scheme == parsed.scheme && o.host == parsed.host && o.port == parsed.port
    });
    let https_ok = origin.is_none_or(|o| !o.is_https || parsed.scheme == "https");
    if !same_origin && https_ok {
        let host_part = if parsed.host.contains(':') {
            format!("[{}]", parsed.host)
        } else {
            parsed.host
        };
        let port_part = if (parsed.scheme == "https" && parsed.port == 443)
            || (parsed.scheme == "http" && parsed.port == 80)
        {
            String::new()
        } else {
            format!(":{}", parsed.port)
        };
        bases.push(format!(
            "{}://{host_part}{port_part}/plugins/",
            parsed.scheme
        ));
    }
    bases
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_and_install_browser_raw_plugin(
    url: &str,
    dir_clean: &str,
    clean_target: &str,
    expected_checksum: u32,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
    max_bytes: u64,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(VerifiedMyth2Plugin, u64), String> {
    let (vfs_path, existing) =
        check_existing_vfs_plugin(dir_clean, clean_target, expected_checksum, max_bytes)?;
    if let Some(verified) = existing {
        return Ok((verified.clone(), verified.file_size));
    }
    let (meta, bytes) =
        crate::web::web_fetch::fetch_bytes_bounded(url, max_bytes, cancel, on_progress).await?;
    let downloaded_len = bytes.len() as u64;
    if let Some(exp_len) = expected_size.filter(|&s| s > 0)
        && downloaded_len != exp_len
    {
        return Err(format!(
            "{clean_target}: downloaded size {downloaded_len} bytes does not match expected {exp_len} bytes"
        ));
    }
    if let Some(sha_to_check) = expected_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            meta.sha256_header
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    {
        let mut hasher = mandrake_common::report::Sha256::new();
        hasher.update(&bytes);
        let actual_sha = mandrake_common::report::hex_encode(&hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(sha_to_check) {
            return Err(format!(
                "{clean_target}: SHA-256 mismatch (got {actual_sha}, expected {})",
                sha_to_check.to_ascii_lowercase()
            ));
        }
    }
    let shared = Arc::new(bytes);
    let verified =
        verify_myth2_plugin_shared_type1(&shared, clean_target, expected_checksum, max_bytes)?;
    let raw_bytes = Arc::try_unwrap(shared).unwrap_or_else(|arc| (*arc).clone());
    crate::web::insert_game_file(&vfs_path, raw_bytes)?;
    Ok((verified, downloaded_len))
}

#[cfg(target_arch = "wasm32")]
pub(super) fn spawn_wasm_resolve(
    args: &crate::args::Args,
    source: PluginFetchSource,
    explicit: bool,
    plugins: Vec<MissingPluginSpec>,
    download_cap: u64,
    worker_cancel: Arc<AtomicBool>,
    tx: Sender<PluginFetchEvent>,
) {
    let origin = crate::web::site_origin();
    let base_urls = resolve_wasm_plugin_base_urls(args.metaserver_host.as_deref(), origin.as_ref());
    wasm_bindgen_futures::spawn_local(async move {
        let mut items = Vec::new();
        let mut unavailable = Vec::new();
        for spec in &plugins {
            if worker_cancel.load(Ordering::SeqCst) {
                return;
            }
            let spec_name = spec.display_name();
            let virtual_url =
                mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&spec.url));
            if spec.checksum == 0
                || spec.checksum == u32::MAX
                || mandrake_m3_in_m2::is_m3_virtual_url(&virtual_url)
                || is_protected_stock_archive_name(&spec_name)
            {
                unavailable.push(spec_name);
                continue;
            }
            let mut matched = None;
            for base in &base_urls {
                if worker_cancel.load(Ordering::SeqCst) {
                    return;
                }
                let url = format!("{base}{:08x}", spec.checksum);
                let Ok(meta) = crate::web::web_fetch::head_plugin(&url).await else {
                    continue;
                };
                if meta.status != 200 {
                    continue;
                }
                let Some(size_bytes) = meta
                    .content_length
                    .filter(|&len| len > 0 && len <= download_cap)
                else {
                    continue;
                };
                let Some(sha256) = meta.sha256_header else {
                    continue;
                };
                let raw_name = meta
                    .name_header
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&spec_name);
                let Ok(clean_name) = sanitize_peer_plugin_filename(raw_name) else {
                    continue;
                };
                if is_protected_stock_archive_name(&clean_name) {
                    continue;
                }
                if !spec_name.is_empty() && !clean_name.eq_ignore_ascii_case(&spec_name) {
                    continue;
                }
                matched = Some(PluginFetchConfirmItem {
                    plugin_name: clean_name.clone(),
                    plugin_checksum: spec.checksum,
                    source_url: url,
                    sha256,
                    size_bytes,
                    archive_kind: ArchiveKind::Raw,
                    checksum_mismatch_warning: None,
                    target_filename: clean_name,
                });
                break;
            }
            if let Some(item) = matched {
                if !items.iter().any(|existing: &PluginFetchConfirmItem| {
                    existing.plugin_name.eq_ignore_ascii_case(&item.plugin_name)
                        && existing.plugin_checksum == item.plugin_checksum
                }) {
                    items.push(item);
                }
            } else {
                unavailable.push(spec_name);
            }
        }
        let error = if items.is_empty() && !unavailable.is_empty() {
            Some("The server does not offer downloads for the missing plugin(s).".to_owned())
        } else {
            None
        };
        let _ = tx.send(PluginFetchEvent::Resolved {
            source,
            explicit,
            items,
            unavailable,
            error,
        });
    });
}

#[cfg(target_arch = "wasm32")]
pub(super) fn spawn_wasm_download(
    game_dir: &Path,
    source: PluginFetchSource,
    items: Vec<PluginFetchConfirmItem>,
    download_cap: u64,
    worker_cancel: Arc<AtomicBool>,
    tx: Sender<PluginFetchEvent>,
) {
    let plugins_dir = game_dir.join("plugins");
    let dir_str = plugins_dir.to_string_lossy().replace('\\', "/");
    let dir_clean = dir_str.trim_end_matches('/').to_owned();
    wasm_bindgen_futures::spawn_local(async move {
        let mut installed_names = Vec::new();
        let total_all: u64 = items
            .iter()
            .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
        let mut completed_bytes = 0u64;
        let mut result_err = None;

        for item in &items {
            if worker_cancel.load(Ordering::SeqCst) {
                result_err = Some("cancelled".to_owned());
                break;
            }
            let step = async {
                if is_protected_stock_archive_name(&item.target_filename)
                    || is_protected_stock_archive_name(&item.plugin_name)
                {
                    return Err(format!(
                        "refused protected stock or patch archive `{}`",
                        item.target_filename
                    ));
                }
                let clean_target = sanitize_peer_plugin_filename(&item.target_filename)
                    .map_err(|e| e.to_string())?;
                if item.archive_kind != ArchiveKind::Raw {
                    return Err(
                        "browser plugin downloads only support raw Myth II plugins".to_owned()
                    );
                }
                if item.plugin_checksum == 0 || item.plugin_checksum == u32::MAX {
                    return Err(format!(
                        "refused invalid plugin checksum 0x{:08x}",
                        item.plugin_checksum
                    ));
                }
                if item.size_bytes == 0 || item.size_bytes > download_cap {
                    return Err(format!(
                        "{}: declared size {} bytes exceeds cap of {download_cap} bytes",
                        item.plugin_name, item.size_bytes
                    ));
                }
                let item_name = item.plugin_name.clone();
                let mut report = |done: u64, total: u64| {
                    let _ = tx.send(PluginFetchEvent::Progress {
                        plugin_name: item_name.clone(),
                        done_bytes: completed_bytes.saturating_add(done),
                        total_bytes: total_all.max(completed_bytes.saturating_add(total)),
                    });
                };
                let (verified, _) = fetch_and_install_browser_raw_plugin(
                    &item.source_url,
                    &dir_clean,
                    &clean_target,
                    item.plugin_checksum,
                    Some(&item.sha256),
                    Some(item.size_bytes),
                    download_cap,
                    &worker_cancel,
                    &mut report,
                )
                .await?;
                Ok(verified.plugin_name)
            }
            .await;
            match step {
                Ok(name) => {
                    completed_bytes = completed_bytes.saturating_add(item.size_bytes);
                    installed_names.push(name);
                }
                Err(err) => {
                    result_err = Some(err);
                    break;
                }
            }
        }
        let _ = tx.send(PluginFetchEvent::Done {
            source,
            installed_plugins: installed_names,
            error: result_err,
        });
    });
}
