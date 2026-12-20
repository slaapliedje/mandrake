use mandrake_common::plugin_registry::{
    ArchiveKind, MAX_REGISTRY_MANIFEST_BYTES, PluginRegistryEntry, PluginRegistryManifest,
    REGISTRY_SCHEMA_VERSION, default_allowed_hosts, normalize_host, parse_checksum_u32_str,
};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use crate::toml_patch::{Value, table_text, with_values};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginsSettings {
    pub auto_fetch: bool,
    pub allow_peer_uploads: bool,
    pub registry_url: String,
    pub allowed_hosts: Vec<String>,
}

impl Default for PluginsSettings {
    fn default() -> Self {
        Self {
            auto_fetch: true,
            allow_peer_uploads: false,
            registry_url: String::new(),
            allowed_hosts: default_allowed_hosts(),
        }
    }
}

pub fn parse_plugins_table(text: &str) -> (PluginsSettings, Vec<String>) {
    let mut cfg = PluginsSettings::default();
    let mut problems = Vec::new();
    let doc = match toml_edit::Document::parse(text.to_owned()) {
        Ok(d) => d,
        Err(e) => {
            problems.push(format!("not TOML: {}", e.message().trim()));
            return (cfg, problems);
        }
    };
    for (key, item) in doc.as_table().iter() {
        match key {
            "auto_fetch" => match item.as_bool() {
                Some(v) => cfg.auto_fetch = v,
                None => problems.push("`auto_fetch` must be true or false".to_owned()),
            },
            "allow_peer_uploads" => match item.as_bool() {
                Some(v) => cfg.allow_peer_uploads = v,
                None => problems.push("`allow_peer_uploads` must be true or false".to_owned()),
            },
            "registry_url" => match item.as_str() {
                Some(s) => cfg.registry_url = s.trim().to_owned(),
                None => problems.push("`registry_url` must be a string".to_owned()),
            },
            "allowed_hosts" => match item.as_array() {
                Some(arr) => {
                    let mut hosts = Vec::with_capacity(arr.len());
                    let mut ok = true;
                    for val in arr.iter() {
                        let Some(raw) = val.as_str() else {
                            problems.push("`allowed_hosts` entries must be strings".to_owned());
                            ok = false;
                            break;
                        };
                        let norm = normalize_host(raw);
                        if norm.is_empty() {
                            problems
                                .push("`allowed_hosts` must not contain empty hosts".to_owned());
                            ok = false;
                            break;
                        }
                        if !hosts.contains(&norm) {
                            hosts.push(norm);
                        }
                    }
                    if ok {
                        cfg.allowed_hosts = hosts;
                    }
                }
                None => problems.push("`allowed_hosts` must be a list of strings".to_owned()),
            },
            _ => problems.push(format!(
                "unknown key `{key}` (expected auto_fetch, allow_peer_uploads, registry_url, allowed_hosts)"
            )),
        }
    }
    (cfg, problems)
}

pub fn read_plugins_settings(text: &str) -> PluginsSettings {
    let section = table_text(text, &["plugins"]);
    parse_plugins_table(&section).0
}

pub fn write_plugins_settings(text: &str, cfg: &PluginsSettings) -> Result<String, String> {
    let hosts: Vec<String> = cfg
        .allowed_hosts
        .iter()
        .map(|h| normalize_host(h))
        .filter(|h| !h.is_empty())
        .collect();
    with_values(
        text,
        &["plugins"],
        &[
            ("auto_fetch", Value::Bool(cfg.auto_fetch)),
            ("allow_peer_uploads", Value::Bool(cfg.allow_peer_uploads)),
            (
                "registry_url",
                Value::Str(cfg.registry_url.trim().to_owned()),
            ),
            ("allowed_hosts", Value::Strs(hosts)),
        ],
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_plugins_settings_file(path: &Path) -> PluginsSettings {
    std::fs::read_to_string(path)
        .map(|text| read_plugins_settings(&text))
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_plugins_settings_file(path: &Path, cfg: &PluginsSettings) -> Result<(), String> {
    crate::toml_patch::set_file_values(
        path,
        &["plugins"],
        &[
            ("auto_fetch", Value::Bool(cfg.auto_fetch)),
            ("allow_peer_uploads", Value::Bool(cfg.allow_peer_uploads)),
            (
                "registry_url",
                Value::Str(cfg.registry_url.trim().to_owned()),
            ),
            (
                "allowed_hosts",
                Value::Strs(
                    cfg.allowed_hosts
                        .iter()
                        .map(|h| normalize_host(h))
                        .filter(|h| !h.is_empty())
                        .collect(),
                ),
            ),
        ],
    )
}

pub fn parse_plugin_registry_manifest(bytes: &[u8]) -> Result<PluginRegistryManifest, String> {
    if bytes.len() > MAX_REGISTRY_MANIFEST_BYTES {
        return Err(format!(
            "plugin registry manifest exceeds {MAX_REGISTRY_MANIFEST_BYTES} bytes"
        ));
    }
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |idx| &bytes[idx..]);
    if trimmed.starts_with(b"{") {
        return PluginRegistryManifest::parse_json(bytes).map_err(|e| e.to_string());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|e| format!("plugin registry is not UTF-8: {e}"))?;
    match parse_manifest_toml(text) {
        Ok(manifest) => Ok(manifest),
        Err(toml_err) => PluginRegistryManifest::parse_json(bytes).map_err(|_| toml_err),
    }
}

fn parse_manifest_toml(text: &str) -> Result<PluginRegistryManifest, String> {
    let doc = toml_edit::Document::parse(text.to_owned())
        .map_err(|e| format!("invalid plugin registry TOML: {}", e.message().trim()))?;
    let schema_version = doc
        .get("schema_version")
        .and_then(|v| v.as_integer())
        .ok_or_else(|| "plugin registry TOML is missing integer schema_version".to_owned())?;
    let schema_version = u32::try_from(schema_version)
        .map_err(|_| format!("unsupported plugin registry schema_version {schema_version}"))?;
    if schema_version != REGISTRY_SCHEMA_VERSION {
        return Err(format!(
            "unsupported plugin registry schema_version {schema_version}"
        ));
    }

    let mut entries = Vec::new();
    if let Some(arr) = doc.get("entries").and_then(|i| i.as_array_of_tables()) {
        for (idx, table) in arr.iter().enumerate() {
            entries.push(parse_toml_entry(idx, table)?);
        }
    }

    let mut manifest = PluginRegistryManifest {
        schema_version,
        entries,
    };
    manifest.validate().map_err(|e| e.to_string())?;
    Ok(manifest)
}

fn parse_toml_entry(idx: usize, table: &toml_edit::Table) -> Result<PluginRegistryEntry, String> {
    let req_str = |key: &str| -> Result<String, String> {
        table
            .get(key)
            .and_then(|i| i.as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("entry #{idx} is missing string `{key}`"))
    };
    let name = req_str("name")?;
    let checksum_item = table
        .get("checksum")
        .ok_or_else(|| format!("entry #{idx} is missing `checksum`"))?;
    let checksum = if let Some(v) = checksum_item.as_integer() {
        u32::try_from(v).map_err(|_| format!("entry #{idx} checksum {v} out of range"))?
    } else if let Some(s) = checksum_item.as_str() {
        parse_checksum_u32_str(s).map_err(|e| format!("entry #{idx}: {e}"))?
    } else {
        return Err(format!("entry #{idx} `checksum` must be integer or string"));
    };
    let sha256 = req_str("sha256")?;
    let size_i64 = table
        .get("size_bytes")
        .and_then(|i| i.as_integer())
        .ok_or_else(|| format!("entry #{idx} is missing integer `size_bytes`"))?;
    let size_bytes = u64::try_from(size_i64)
        .map_err(|_| format!("entry #{idx} invalid size_bytes {size_i64}"))?;
    let url = req_str("url")?;
    let archive_kind = match req_str("archive_kind")?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "raw" => ArchiveKind::Raw,
        "zip" => ArchiveKind::Zip,
        other => {
            return Err(format!(
                "entry #{idx} invalid archive_kind `{other}` (expected raw or zip)"
            ));
        }
    };
    let filename = table
        .get("filename")
        .and_then(|i| i.as_str())
        .map(str::to_owned);
    let description = table
        .get("description")
        .and_then(|i| i.as_str())
        .map(str::to_owned);

    Ok(PluginRegistryEntry {
        name,
        checksum,
        sha256,
        size_bytes,
        url,
        archive_kind,
        filename,
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_CONF_TOML;

    #[test]
    fn shipped_defaults_for_plugins_table() {
        let cfg = read_plugins_settings(DEFAULT_CONF_TOML);
        assert!(cfg.auto_fetch);
        assert!(!cfg.allow_peer_uploads);
        assert!(cfg.registry_url.is_empty());
        assert_eq!(cfg.allowed_hosts, default_allowed_hosts());
    }

    #[test]
    fn write_and_read_plugins_settings_round_trip() {
        let base = "# comment\n[plugins]\n# keep me\nauto_fetch = true\n";
        let updated = write_plugins_settings(
            base,
            &PluginsSettings {
                auto_fetch: false,
                allow_peer_uploads: true,
                registry_url: "https://github.com/org/repo/raw/main/plugins.json".to_owned(),
                allowed_hosts: vec![
                    "github.com".to_owned(),
                    "RAW.GITHUBUSERCONTENT.COM".to_owned(),
                ],
            },
        )
        .expect("write");
        assert!(updated.contains("# comment"));
        assert!(updated.contains("# keep me"));
        let parsed = read_plugins_settings(&updated);
        assert!(!parsed.auto_fetch);
        assert!(parsed.allow_peer_uploads);
        assert_eq!(
            parsed.registry_url,
            "https://github.com/org/repo/raw/main/plugins.json"
        );
        assert_eq!(
            parsed.allowed_hosts,
            vec!["github.com", "raw.githubusercontent.com"]
        );
    }

    #[test]
    fn parses_toml_and_json_manifests() {
        let toml = r#"
schema_version = 1

[[entries]]
name = "Test Mod"
checksum = 0x12345678
sha256 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
size_bytes = 4096
url = "https://github.com/example/test-mod.zip"
archive_kind = "zip"
filename = "Test Mod"
"#;
        let parsed = parse_plugin_registry_manifest(toml.as_bytes()).expect("toml manifest");
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].checksum, 0x1234_5678);
        assert_eq!(parsed.entries[0].archive_kind, ArchiveKind::Zip);

        let json = parsed.to_json_vec().expect("serialize");
        let reparsed = parse_plugin_registry_manifest(&json).expect("json manifest");
        assert_eq!(parsed, reparsed);
    }
}
