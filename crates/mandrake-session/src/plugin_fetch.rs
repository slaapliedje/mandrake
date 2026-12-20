use std::path::PathBuf;

use crate::net::Plugin;
use crate::text::Text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingPluginSpec {
    pub name: Vec<u8>,
    pub url: Vec<u8>,
    pub checksum: u32,
}

impl MissingPluginSpec {
    pub fn from_net_plugin(plugin: &Plugin) -> Self {
        Self {
            name: mandrake_net::player_data::until_nul(&plugin.name).to_vec(),
            url: mandrake_net::player_data::until_nul(&plugin.url).to_vec(),
            checksum: plugin.checksum,
        }
    }

    pub fn from_film_plugin(plugin: &crate::films::FilmPlugin) -> Self {
        Self {
            name: mandrake_rec::mac_roman::encode(&plugin.name),
            url: mandrake_rec::mac_roman::encode(&plugin.url),
            checksum: plugin.checksum as u32,
        }
    }

    pub fn display_name(&self) -> String {
        mandrake_rec::mac_roman::decode(&self.name)
    }

    pub fn display_url(&self) -> String {
        mandrake_rec::mac_roman::decode(&self.url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFetchSource {
    Film { row: Option<usize>, path: PathBuf },
    NetLobby,
    MetaserverRoom { game_id: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFetchConfirmItem {
    pub plugin_name: String,
    pub plugin_checksum: u32,
    pub source_url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub archive_kind: mandrake_common::plugin_registry::ArchiveKind,
    pub checksum_mismatch_warning: Option<String>,
    pub target_filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFetchModal {
    Resolving {
        source: PluginFetchSource,
        message: Text,
    },
    Confirm {
        source: PluginFetchSource,
        items: Vec<PluginFetchConfirmItem>,
        unavailable: Vec<String>,
        message: Text,
    },
    Downloading {
        source: PluginFetchSource,
        plugin_name: Text,
        done_bytes: u64,
        total_bytes: u64,
        message: Text,
    },
    Notice {
        message: Text,
    },
}

impl PluginFetchModal {
    pub fn message(&self) -> &Text {
        match self {
            Self::Resolving { message, .. }
            | Self::Confirm { message, .. }
            | Self::Downloading { message, .. }
            | Self::Notice { message } => message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFetchEvent {
    Resolved {
        source: PluginFetchSource,
        explicit: bool,
        items: Vec<PluginFetchConfirmItem>,
        unavailable: Vec<String>,
        error: Option<String>,
    },
    Progress {
        plugin_name: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    Done {
        source: PluginFetchSource,
        installed_plugins: Vec<String>,
        error: Option<String>,
    },
}

pub fn missing_film_plugins(
    plugins: &[crate::films::FilmPlugin],
    installed: &[Plugin],
) -> Vec<MissingPluginSpec> {
    plugins
        .iter()
        .filter(|p| {
            let encoded = mandrake_rec::mac_roman::encode(&p.name);
            !crate::net::is_built_in_plugin_name(p.checksum as u32, &encoded)
                && !mandrake_m3_in_m2::is_m3_virtual_url(&p.url)
                && !installed.iter().any(|inst| {
                    let inst_name = mandrake_net::player_data::until_nul(&inst.name);
                    inst.checksum == p.checksum as u32 && inst_name.eq_ignore_ascii_case(&encoded)
                })
        })
        .map(MissingPluginSpec::from_film_plugin)
        .collect()
}

pub fn format_bytes(bytes: u64) -> String {
    let b = u128::from(bytes);
    if bytes >= 1024 * 1024 {
        let tenths = (b * 10 + 512 * 1024) / (1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= 1024 {
        let tenths = (b * 10 + 512) / 1024;
        format!("{}.{} KB", tenths / 10, tenths % 10)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_resolving_message(plugins: &[MissingPluginSpec]) -> Text {
    let mut names = String::new();
    for (i, plugin) in plugins.iter().take(3).enumerate() {
        if i > 0 {
            names.push_str(", ");
        }
        names.push_str(&plugin.display_name());
    }
    if plugins.len() > 3 {
        names.push_str(", ...");
    }
    let msg = if names.is_empty() {
        "Looking up missing plugins in registry...".to_owned()
    } else {
        format!("Looking up missing plugin(s):\r{names}")
    };
    Text(mandrake_rec::mac_roman::encode(&msg))
}

pub fn format_confirm_message(items: &[PluginFetchConfirmItem], unavailable: &[String]) -> Text {
    let mut lines = Vec::new();
    lines.push("Download and install missing plugin(s)?".to_owned());
    for item in items.iter().take(3) {
        let short_sha: String = item.sha256.chars().take(12).collect();
        let size = format_bytes(item.size_bytes);
        if item.source_url.starts_with("m2pt://") {
            lines.push(format!(
                "Host offers {} ({size}, sha256:{short_sha})",
                item.plugin_name
            ));
        } else if short_sha.is_empty() {
            lines.push(format!("{} ({size})", item.plugin_name));
        } else {
            lines.push(format!("{} ({size}, sha256:{short_sha})", item.plugin_name));
        }
        lines.push(format!("From: {}", item.source_url));
        if let Some(warn) = &item.checksum_mismatch_warning {
            lines.push(format!("Warning: {warn}"));
        }
    }
    if items.len() > 3 {
        lines.push(format!("...and {} more plugin(s).", items.len() - 3));
    }
    if !unavailable.is_empty() {
        lines.push(format!("Unavailable: {}", unavailable.join(", ")));
    }
    lines.push("Select Yes to install into plugins/, or No to cancel.".to_owned());
    Text(mandrake_rec::mac_roman::encode(&lines.join("\r")))
}

pub fn format_downloading_message(plugin_name: &str, done: u64, total: u64) -> Text {
    let msg = if total > 0 {
        format!(
            "Downloading plugin: {plugin_name}\r{} / {}",
            format_bytes(done),
            format_bytes(total)
        )
    } else {
        format!("Downloading plugin: {plugin_name}\r{}", format_bytes(done))
    };
    Text(mandrake_rec::mac_roman::encode(&msg))
}

pub fn format_unavailable_message(unavailable: &[String], error: Option<&str>) -> Text {
    let mut lines = Vec::new();
    if !unavailable.is_empty() {
        lines.push(format!(
            "Not found in curated registry: {}",
            unavailable.join(", ")
        ));
    }
    if let Some(err) = error {
        lines.push(err.to_owned());
    }
    if lines.is_empty() {
        lines.push("Required plugins could not be found.".to_owned());
    }
    Text(mandrake_rec::mac_roman::encode(&lines.join("\r")))
}

pub fn format_error_message(error: &str) -> Text {
    Text(mandrake_rec::mac_roman::encode(&format!(
        "Plugin download failed:\r{error}"
    )))
}
