use std::path::Path;

use mandrake_common::plugin_fetch_io::FetchUrlPolicy;

pub(crate) fn format_plugins_registry_status(
    cfg: &mandrake_conf::plugin_settings::PluginsSettings,
) -> String {
    let url = if cfg.registry_url.trim().is_empty() {
        "<unset>"
    } else {
        cfg.registry_url.trim()
    };
    let hosts = if cfg.allowed_hosts.is_empty() {
        "<none>".to_owned()
    } else {
        cfg.allowed_hosts.join(", ")
    };
    format!(
        "auto_fetch: {}, registry_url: {url}, allowed_hosts: [{hosts}]",
        if cfg.auto_fetch { "on" } else { "off" }
    )
}

pub(crate) enum RegistryCommandOutcome {
    Status(String),
    Updated(String),
    RefreshRequested,
}

pub(crate) fn apply_plugins_registry_args(
    cfg: &mut mandrake_conf::plugin_settings::PluginsSettings,
    save_path: Option<&Path>,
    args: &[String],
    allow_refresh: bool,
) -> Result<RegistryCommandOutcome, String> {
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        None | Some("status") if args.len() <= 1 => Ok(RegistryCommandOutcome::Status(
            format_plugins_registry_status(cfg),
        )),
        Some("url") => {
            let Some(raw) = args.get(1) else {
                return Err("usage: plugins.registry url <https://...|clear>".to_owned());
            };
            if args.len() > 2 {
                return Err("usage: plugins.registry url <https://...|clear>".to_owned());
            }
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("clear") || trimmed.is_empty() {
                cfg.registry_url.clear();
            } else {
                let policy = FetchUrlPolicy::production(cfg.allowed_hosts.clone());
                policy.validate_url(trimmed)?;
                cfg.registry_url = trimmed.to_owned();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = save_path {
                mandrake_conf::plugin_settings::write_plugins_settings_file(path, cfg)?;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = save_path;
            Ok(RegistryCommandOutcome::Updated(
                format_plugins_registry_status(cfg),
            ))
        }
        Some("auto") => {
            let Some(val) = args.get(1) else {
                return Err("usage: plugins.registry auto <on|off>".to_owned());
            };
            if args.len() > 2 {
                return Err("usage: plugins.registry auto <on|off>".to_owned());
            }
            cfg.auto_fetch = match val.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                _ => return Err("usage: plugins.registry auto <on|off>".to_owned()),
            };
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = save_path {
                mandrake_conf::plugin_settings::write_plugins_settings_file(path, cfg)?;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = save_path;
            Ok(RegistryCommandOutcome::Updated(
                format_plugins_registry_status(cfg),
            ))
        }
        Some("refresh") if args.len() == 1 => {
            if !allow_refresh {
                return Err(
                    "plugins.registry refresh must be run from a menu or lobby; run `plugins.registry status|url|auto` here."
                        .to_owned(),
                );
            }
            Ok(RegistryCommandOutcome::RefreshRequested)
        }
        _ => Err("usage: plugins.registry [status|url <URL>|auto on|off|refresh]".to_owned()),
    }
}

pub(crate) fn format_plugins_peer_uploads_status(
    cfg: &mandrake_conf::plugin_settings::PluginsSettings,
) -> String {
    format!(
        "peer_uploads: {}",
        if cfg.allow_peer_uploads { "on" } else { "off" }
    )
}

pub(crate) fn apply_plugins_peer_uploads_args(
    cfg: &mut mandrake_conf::plugin_settings::PluginsSettings,
    save_path: Option<&Path>,
    args: &[String],
) -> Result<(bool, String), String> {
    match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("status") if args.len() <= 1 => {
            Ok((false, format_plugins_peer_uploads_status(cfg)))
        }
        Some("on" | "true" | "1") if args.len() == 1 => {
            cfg.allow_peer_uploads = true;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = save_path {
                mandrake_conf::plugin_settings::write_plugins_settings_file(path, cfg)?;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = save_path;
            Ok((true, format_plugins_peer_uploads_status(cfg)))
        }
        Some("off" | "false" | "0") if args.len() == 1 => {
            cfg.allow_peer_uploads = false;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = save_path {
                mandrake_conf::plugin_settings::write_plugins_settings_file(path, cfg)?;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = save_path;
            Ok((true, format_plugins_peer_uploads_status(cfg)))
        }
        _ => Err("usage: plugins.peer_uploads [status|on|off]".to_owned()),
    }
}
