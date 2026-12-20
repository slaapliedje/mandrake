use std::path::Path;

use mandrake_common::plugin_fetch_io::FetchUrlPolicy;
use mandrake_common::plugin_registry::{
    ArchiveKind, PluginRegistryEntry, RegistryMatchQuality, is_protected_stock_archive_name,
    sanitize_peer_plugin_filename, target_filename_for_entry,
};
use mandrake_session::plugin_fetch::{MissingPluginSpec, PluginFetchConfirmItem};

use super::PeerQueryTarget;
use super::http::{EMPTY_REGISTRY_URL_ERR, fetch_manifest_with_policy};

pub(crate) struct ResolvePluginsOutcome {
    pub(crate) items: Vec<PluginFetchConfirmItem>,
    pub(crate) unavailable: Vec<String>,
    pub(crate) error: Option<String>,
}

enum EntryReject {
    Unavailable { label: String, reason: String },
}

fn to_confirm_item(
    spec: &MissingPluginSpec,
    entry: &PluginRegistryEntry,
    quality: RegistryMatchQuality,
    max_bytes: u64,
    policy: &FetchUrlPolicy,
) -> Result<PluginFetchConfirmItem, EntryReject> {
    let spec_name = spec.display_name();
    if let RegistryMatchQuality::NameOnlyChecksumMismatch {
        expected_checksum,
        registry_checksum,
    } = quality
        && spec.checksum != 0
    {
        return Err(EntryReject::Unavailable {
            label: format!(
                "{spec_name} (requires 0x{expected_checksum:08x}, registry has 0x{registry_checksum:08x})"
            ),
            reason: format!(
                "Registry checksum 0x{registry_checksum:08x} for `{}` does not match required 0x{expected_checksum:08x}.",
                entry.name
            ),
        });
    }

    if entry.size_bytes == 0 || entry.size_bytes > max_bytes {
        return Err(EntryReject::Unavailable {
            label: format!("{spec_name} (exceeds size limit)"),
            reason: format!(
                "{}: size {} bytes exceeds download cap of {max_bytes} bytes",
                entry.name, entry.size_bytes
            ),
        });
    }

    policy
        .validate_url(&entry.url)
        .map_err(|reason| EntryReject::Unavailable {
            label: spec_name.clone(),
            reason,
        })?;

    let target_filename = target_filename_for_entry(entry)
        .map_err(|e| EntryReject::Unavailable {
            label: spec_name.clone(),
            reason: e.to_string(),
        })?
        .unwrap_or_default();

    if !target_filename.is_empty()
        && (is_protected_stock_archive_name(&target_filename)
            || mandrake_tag::tag_files::REQUIRED_PATCHES
                .iter()
                .any(|patch| patch.eq_ignore_ascii_case(target_filename.trim())))
    {
        return Err(EntryReject::Unavailable {
            label: spec_name,
            reason: format!("refused protected patch target filename `{target_filename}`"),
        });
    }

    Ok(PluginFetchConfirmItem {
        plugin_name: entry.name.clone(),
        plugin_checksum: entry.checksum,
        source_url: entry.url.clone(),
        sha256: entry.sha256.clone(),
        size_bytes: entry.size_bytes,
        archive_kind: entry.archive_kind,
        checksum_mismatch_warning: None,
        target_filename,
    })
}

pub(crate) fn resolve_missing_plugins_with_policy(
    registry_url: &str,
    cache_path: Option<&Path>,
    sidecar_path: Option<&Path>,
    plugins: &[MissingPluginSpec],
    max_bytes: u64,
    policy: &FetchUrlPolicy,
) -> Result<ResolvePluginsOutcome, String> {
    let manifest =
        fetch_manifest_with_policy(registry_url, cache_path, sidecar_path, policy, false)?;
    let mut items: Vec<PluginFetchConfirmItem> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();
    let mut first_entry_err: Option<String> = None;

    for spec in plugins {
        let name = spec.display_name();
        if let Some(found) = manifest.lookup(&name, spec.checksum) {
            match to_confirm_item(spec, found.entry, found.quality, max_bytes, policy) {
                Ok(item) => {
                    if !items.iter().any(|existing| {
                        existing.plugin_name.eq_ignore_ascii_case(&item.plugin_name)
                            && existing.plugin_checksum == item.plugin_checksum
                    }) {
                        items.push(item);
                    }
                }
                Err(EntryReject::Unavailable { label, reason }) => {
                    unavailable.push(label);
                    if first_entry_err.is_none() {
                        first_entry_err = Some(reason);
                    }
                }
            }
        } else {
            unavailable.push(name);
        }
    }
    Ok(ResolvePluginsOutcome {
        items,
        unavailable,
        error: first_entry_err,
    })
}

fn peer_offer_matches_spec_name(offer_name: &str, spec: &MissingPluginSpec) -> bool {
    let spec_name = spec.display_name();
    if spec_name.is_empty() {
        return true;
    }
    offer_name.eq_ignore_ascii_case(&spec_name)
}

pub(crate) fn resolve_peer_socket(target: &PeerQueryTarget) -> Option<std::net::SocketAddr> {
    match target {
        PeerQueryTarget::Socket(addr) => Some(*addr),
        PeerQueryTarget::HostPort {
            host,
            port,
            allow_private,
        } => {
            if let Ok(ip) = host.trim().parse::<std::net::IpAddr>()
                && !crate::net_game::proxy_target_allowed(ip, *allow_private)
            {
                return None;
            }
            let addr =
                crate::net_game::resolve(&mandrake_conf::format_host_port(host, *port)).ok()?;
            crate::net_game::proxy_target_allowed(addr.ip(), *allow_private).then_some(addr)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_missing_plugins_with_peer_and_policy(
    peer: Option<&PeerQueryTarget>,
    registry_url: &str,
    cache_path: Option<&Path>,
    sidecar_path: Option<&Path>,
    plugins: &[MissingPluginSpec],
    max_bytes: u64,
    policy: &FetchUrlPolicy,
) -> Result<ResolvePluginsOutcome, String> {
    let mut items: Vec<PluginFetchConfirmItem> = Vec::new();
    let mut resolved_indices = vec![false; plugins.len()];
    let mut peer_notice: Option<String> = None;

    if let Some(target) = peer {
        if let Some(addr) = resolve_peer_socket(target) {
            let mut query_checksums = Vec::new();
            for spec in plugins {
                if spec.checksum == 0 || spec.checksum == u32::MAX {
                    continue;
                }
                let virtual_url = mandrake_rec::mac_roman::decode(
                    mandrake_net::player_data::until_nul(&spec.url),
                );
                if mandrake_m3_in_m2::is_m3_virtual_url(&virtual_url)
                    || is_protected_stock_archive_name(&spec.display_name())
                {
                    continue;
                }
                if !query_checksums.contains(&spec.checksum) {
                    query_checksums.push(spec.checksum);
                }
            }
            if !query_checksums.is_empty() {
                tracing::info!(
                    "plugin-fetch: querying host {addr} via M2PT for {} plugin(s)",
                    query_checksums.len()
                );
                match mandrake_net::plugin_transfer::query_peer_plugins(
                    addr,
                    &query_checksums,
                    mandrake_net::plugin_transfer::M2PT_QUERY_TIMEOUT,
                ) {
                    Ok(offers) => {
                        tracing::info!(
                            "plugin-fetch: host {addr} offered {} plugin(s)",
                            offers.len()
                        );
                        for (idx, spec) in plugins.iter().enumerate() {
                            if let Some(offer) = offers.iter().find(|o| o.checksum == spec.checksum)
                                && !is_protected_stock_archive_name(&offer.name)
                                && offer.size_bytes > 0
                                && offer.size_bytes <= max_bytes
                                && let Ok(clean_name) = sanitize_peer_plugin_filename(&offer.name)
                                && peer_offer_matches_spec_name(&clean_name, spec)
                            {
                                resolved_indices[idx] = true;
                                if !items.iter().any(|existing| {
                                    existing.plugin_name.eq_ignore_ascii_case(&clean_name)
                                        && existing.plugin_checksum == offer.checksum
                                }) {
                                    items.push(PluginFetchConfirmItem {
                                        plugin_name: clean_name.clone(),
                                        plugin_checksum: offer.checksum,
                                        source_url:
                                            mandrake_net::plugin_transfer::format_m2pt_source_url(
                                                addr,
                                                offer.checksum,
                                            ),
                                        sha256: mandrake_common::report::hex_encode(&offer.sha256),
                                        size_bytes: offer.size_bytes,
                                        archive_kind: ArchiveKind::Raw,
                                        checksum_mismatch_warning: None,
                                        target_filename: clean_name,
                                    });
                                }
                            }
                        }
                    }
                    Err(mandrake_net::plugin_transfer::PeerTransferError::UnsupportedHost) => {
                        tracing::debug!(
                            "plugin-fetch: host {addr} did not answer M2PT query (unsupported or timed out)"
                        );
                    }
                    Err(err) => {
                        tracing::info!("plugin-fetch: M2PT query to {addr} failed: {err}");
                        peer_notice = Some(err.to_string());
                    }
                }
            } else {
                tracing::debug!(
                    "plugin-fetch: skipping M2PT query to {addr} (no eligible checksums)"
                );
            }
        } else {
            tracing::debug!(
                "plugin-fetch: skipping M2PT query (could not resolve or allow peer target)"
            );
        }
    }

    let remaining: Vec<MissingPluginSpec> = plugins
        .iter()
        .enumerate()
        .filter(|(idx, _)| !resolved_indices[*idx])
        .map(|(_, s)| s.clone())
        .collect();
    if remaining.is_empty() {
        return Ok(ResolvePluginsOutcome {
            items,
            unavailable: Vec::new(),
            error: None,
        });
    }

    let has_registry = !registry_url.trim().is_empty() || sidecar_path.is_some_and(Path::is_file);
    if !has_registry {
        let unavailable = remaining
            .iter()
            .map(MissingPluginSpec::display_name)
            .collect();
        let error = if items.is_empty() {
            Some(peer_notice.unwrap_or_else(|| EMPTY_REGISTRY_URL_ERR.to_owned()))
        } else {
            peer_notice
        };
        return Ok(ResolvePluginsOutcome {
            items,
            unavailable,
            error,
        });
    }

    match resolve_missing_plugins_with_policy(
        registry_url,
        cache_path,
        sidecar_path,
        &remaining,
        max_bytes,
        policy,
    ) {
        Ok(reg_outcome) => {
            for item in reg_outcome.items {
                if !items.iter().any(|existing| {
                    existing.plugin_name.eq_ignore_ascii_case(&item.plugin_name)
                        && existing.plugin_checksum == item.plugin_checksum
                }) {
                    items.push(item);
                }
            }
            let err = reg_outcome.error.or(peer_notice);
            Ok(ResolvePluginsOutcome {
                items,
                unavailable: reg_outcome.unavailable,
                error: err,
            })
        }
        Err(reg_err) => {
            if items.is_empty() {
                if let Some(p_err) = peer_notice {
                    Err(format!("{p_err} ({reg_err})"))
                } else {
                    Err(reg_err)
                }
            } else {
                Ok(ResolvePluginsOutcome {
                    items,
                    unavailable: remaining
                        .iter()
                        .map(MissingPluginSpec::display_name)
                        .collect(),
                    error: Some(reg_err),
                })
            }
        }
    }
}
