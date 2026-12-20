use std::fmt;
use std::net::{IpAddr, SocketAddr};

use serde::{Deserialize, Deserializer};

use crate::zip::is_windows_reserved_name;

pub const REGISTRY_SCHEMA_VERSION: u32 = 1;
pub const MAX_REGISTRY_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_PLUGIN_ALLOWED_HOSTS: &[&str] = &[
    "tain.totalcodex.net",
    "github.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
];
pub const MAX_PEER_PLUGIN_NAME_LEN: usize = 64;

pub const PROTECTED_STOCK_ARCHIVE_NAMES: &[&str] = &[
    "small install",
    "medium install",
    "large install",
    "international small install",
    "international large install",
    "patch 1.2",
    "patch 1.3",
    "patch 1.4",
    "patch 1.5",
    "patch 1.8 interface",
    "patch 1.4 unity",
    "patch 1.5 unity",
    "patch 1.8.5 unity",
    "patch tfl",
    "patch mariusnet",
    "patch 1.8.5 maps",
    "myth ii interface (800x600)",
    "myth3_mp_base.tag",
    "ffpatch.tag",
    "ffpatch",
    "tags.gor",
    "artsound.gor",
    "cutscene.gor",
    "private.gor",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveKind {
    Raw,
    Zip,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginRegistryEntry {
    pub name: String,
    #[serde(deserialize_with = "deserialize_checksum_u32")]
    pub checksum: u32,
    pub sha256: String,
    pub size_bytes: u64,
    pub url: String,
    pub archive_kind: ArchiveKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginRegistryManifest {
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<PluginRegistryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryMatchQuality {
    Exact,
    ChecksumOnly,
    NameOnlyChecksumMismatch {
        expected_checksum: u32,
        registry_checksum: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryLookupMatch<'a> {
    pub entry: &'a PluginRegistryEntry,
    pub quality: RegistryMatchQuality,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    TooLarge { max_bytes: usize },
    InvalidJson(String),
    UnsupportedSchemaVersion(u32),
    InvalidEntry { index: usize, reason: String },
    InvalidUrl(String),
    InsecureScheme(String),
    HostNotAllowed(String),
    SsrfBlocked(String),
    UnsafeFilename(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { max_bytes } => {
                write!(f, "plugin registry manifest exceeds {max_bytes} bytes")
            }
            Self::InvalidJson(err) => write!(f, "invalid plugin registry JSON: {err}"),
            Self::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported plugin registry schema_version {v}")
            }
            Self::InvalidEntry { index, reason } => {
                write!(f, "invalid plugin registry entry #{index}: {reason}")
            }
            Self::InvalidUrl(msg) => write!(f, "invalid plugin URL: {msg}"),
            Self::InsecureScheme(url) => {
                write!(f, "refused non-HTTPS plugin URL `{url}`")
            }
            Self::HostNotAllowed(host) => {
                write!(
                    f,
                    "refused plugin URL host `{host}` (not in [plugins] allowed_hosts)"
                )
            }
            Self::SsrfBlocked(ip) => {
                write!(
                    f,
                    "refused connection to private or reserved address `{ip}`"
                )
            }
            Self::UnsafeFilename(name) => {
                write!(f, "refused unsafe plugin filename `{name}`")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

impl PluginRegistryManifest {
    pub fn empty() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }

    pub fn parse_json(bytes: &[u8]) -> Result<Self, RegistryError> {
        if bytes.len() > MAX_REGISTRY_MANIFEST_BYTES {
            return Err(RegistryError::TooLarge {
                max_bytes: MAX_REGISTRY_MANIFEST_BYTES,
            });
        }
        let mut manifest: Self =
            serde_json::from_slice(bytes).map_err(|e| RegistryError::InvalidJson(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn to_json_vec(&self) -> Result<Vec<u8>, RegistryError> {
        serde_json::to_vec_pretty(self).map_err(|e| RegistryError::InvalidJson(e.to_string()))
    }

    pub fn validate(&mut self) -> Result<(), RegistryError> {
        if self.schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(RegistryError::UnsupportedSchemaVersion(self.schema_version));
        }
        for (index, entry) in self.entries.iter_mut().enumerate() {
            entry.name = entry.name.trim().to_owned();
            if entry.name.is_empty() {
                return Err(RegistryError::InvalidEntry {
                    index,
                    reason: "name must not be empty".to_owned(),
                });
            }
            entry.sha256 = entry.sha256.trim().to_ascii_lowercase();
            if !is_valid_sha256_hex(&entry.sha256) {
                return Err(RegistryError::InvalidEntry {
                    index,
                    reason: "sha256 must be 64 hexadecimal characters".to_owned(),
                });
            }
            if entry.size_bytes == 0 {
                return Err(RegistryError::InvalidEntry {
                    index,
                    reason: "size_bytes must be greater than 0".to_owned(),
                });
            }
            entry.url = entry.url.trim().to_owned();
            if let Err(err) = parse_http_url(&entry.url) {
                return Err(RegistryError::InvalidEntry {
                    index,
                    reason: err.to_string(),
                });
            }
            if let Some(filename) = entry.filename.as_mut() {
                if filename.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err(RegistryError::InvalidEntry {
                        index,
                        reason: format!("unsafe filename `{filename}`"),
                    });
                }
                let trimmed = filename.trim().to_owned();
                if !is_safe_plugin_filename(&trimmed) || is_protected_stock_archive_name(&trimmed) {
                    return Err(RegistryError::InvalidEntry {
                        index,
                        reason: format!("unsafe filename `{trimmed}`"),
                    });
                }
                *filename = trimmed;
            }
        }
        Ok(())
    }

    pub fn lookup(&self, name: &str, checksum: u32) -> Option<RegistryLookupMatch<'_>> {
        let wanted = name.trim();
        if checksum != 0 {
            if let Some(entry) = self
                .entries
                .iter()
                .find(|e| e.checksum == checksum && !wanted.is_empty() && e.name == wanted)
            {
                return Some(RegistryLookupMatch {
                    entry,
                    quality: RegistryMatchQuality::Exact,
                });
            }
            if let Some(entry) = self.entries.iter().find(|e| {
                e.checksum == checksum && !wanted.is_empty() && e.name.eq_ignore_ascii_case(wanted)
            }) {
                return Some(RegistryLookupMatch {
                    entry,
                    quality: RegistryMatchQuality::Exact,
                });
            }
            if let Some(entry) = self.entries.iter().find(|e| e.checksum == checksum) {
                return Some(RegistryLookupMatch {
                    entry,
                    quality: RegistryMatchQuality::ChecksumOnly,
                });
            }
        }
        if !wanted.is_empty()
            && let Some(entry) = self
                .entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(wanted))
        {
            let quality = if checksum == 0 || entry.checksum == checksum {
                RegistryMatchQuality::Exact
            } else {
                RegistryMatchQuality::NameOnlyChecksumMismatch {
                    expected_checksum: checksum,
                    registry_checksum: entry.checksum,
                }
            };
            return Some(RegistryLookupMatch { entry, quality });
        }
        None
    }
}

pub fn default_allowed_hosts() -> Vec<String> {
    DEFAULT_PLUGIN_ALLOWED_HOSTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

pub fn parse_checksum_u32_str(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16)
            .map_err(|e| format!("invalid hex checksum `{trimmed}`: {e}"));
    }
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed
            .parse::<u32>()
            .map_err(|e| format!("invalid checksum `{trimmed}`: {e}"));
    }
    u32::from_str_radix(trimmed, 16).map_err(|e| format!("invalid checksum `{trimmed}`: {e}"))
}

fn deserialize_checksum_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ChecksumRepr {
        Int(u64),
        Str(String),
    }

    match ChecksumRepr::deserialize(deserializer)? {
        ChecksumRepr::Int(v) => u32::try_from(v)
            .map_err(|_| serde::de::Error::custom(format!("checksum {v} out of range for u32"))),
        ChecksumRepr::Str(s) => parse_checksum_u32_str(&s).map_err(serde::de::Error::custom),
    }
}

pub fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_protected_stock_archive_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && PROTECTED_STOCK_ARCHIVE_NAMES
            .iter()
            .any(|stock| stock.eq_ignore_ascii_case(trimmed))
}

pub fn sanitize_peer_plugin_filename(name: &str) -> Result<String, RegistryError> {
    if name.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(RegistryError::UnsafeFilename(name.to_owned()));
    }
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PEER_PLUGIN_NAME_LEN
        || trimmed.contains("..")
        || !is_safe_plugin_filename(trimmed)
        || is_protected_stock_archive_name(trimmed)
    {
        return Err(RegistryError::UnsafeFilename(name.to_owned()));
    }
    Ok(trimmed.to_owned())
}

pub fn parse_plugin_checksum_slug(slug: &str) -> Option<u32> {
    if slug.len() != 8 || !slug.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let checksum = u32::from_str_radix(slug, 16).ok()?;
    (checksum != 0 && checksum != u32::MAX).then_some(checksum)
}

pub fn is_safe_plugin_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.starts_with(' ')
        && !name.ends_with(' ')
        && !name.bytes().any(|b| b < 0x20 || b == 0x7f)
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        && !is_windows_reserved_name(name)
}

pub fn percent_decode_str(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn target_filename_for_raw_entry(entry: &PluginRegistryEntry) -> Result<String, RegistryError> {
    if let Some(filename) = entry.filename.as_deref() {
        if filename.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(RegistryError::UnsafeFilename(filename.to_owned()));
        }
        let trimmed = filename.trim();
        if !is_safe_plugin_filename(trimmed) || is_protected_stock_archive_name(trimmed) {
            return Err(RegistryError::UnsafeFilename(filename.to_owned()));
        }
        return Ok(trimmed.to_owned());
    }
    if let Ok(parsed) = parse_http_url(&entry.url) {
        let path_only = parsed.path_and_query.split(['?', '#']).next().unwrap_or("");
        if let Some(base) = path_only.rsplit('/').next().filter(|s| !s.is_empty())
            && let Some(decoded) = percent_decode_str(base)
            && is_safe_plugin_filename(&decoded)
        {
            if is_protected_stock_archive_name(&decoded) {
                return Err(RegistryError::UnsafeFilename(decoded));
            }
            return Ok(decoded);
        }
    }
    if is_safe_plugin_filename(&entry.name) && !is_protected_stock_archive_name(&entry.name) {
        return Ok(entry.name.clone());
    }
    Err(RegistryError::UnsafeFilename(entry.name.clone()))
}

pub fn target_filename_for_entry(
    entry: &PluginRegistryEntry,
) -> Result<Option<String>, RegistryError> {
    match entry.archive_kind {
        ArchiveKind::Raw => target_filename_for_raw_entry(entry).map(Some),
        ArchiveKind::Zip => match entry.filename.as_deref() {
            Some(filename) => {
                if filename.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err(RegistryError::UnsafeFilename(filename.to_owned()));
                }
                let trimmed = filename.trim();
                if !is_safe_plugin_filename(trimmed) || is_protected_stock_archive_name(trimmed) {
                    return Err(RegistryError::UnsafeFilename(filename.to_owned()));
                }
                Ok(Some(trimmed.to_owned()))
            }
            None => Ok(None),
        },
    }
}

pub fn parse_http_url(raw: &str) -> Result<ParsedUrl, RegistryError> {
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }
    let Some((scheme_raw, after_scheme)) = raw.split_once("://") else {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }
    let (authority, path_and_query) = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => {
            let (auth, rest) = after_scheme.split_at(idx);
            let clean_rest = rest.split('#').next().unwrap_or("");
            let path = if clean_rest.starts_with('/') {
                clean_rest.to_owned()
            } else {
                format!("/{clean_rest}")
            };
            (auth, path)
        }
        None => (after_scheme, "/".to_owned()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }

    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((inner, tail)) = after_open.split_once(']') else {
            return Err(RegistryError::InvalidUrl(raw.to_owned()));
        };
        if inner.is_empty() {
            return Err(RegistryError::InvalidUrl(raw.to_owned()));
        }
        let port = if tail.is_empty() {
            default_port
        } else if let Some(port_str) = tail.strip_prefix(':') {
            parse_port(port_str, raw)?
        } else {
            return Err(RegistryError::InvalidUrl(raw.to_owned()));
        };
        (normalize_host(inner), port)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err(RegistryError::InvalidUrl(raw.to_owned()));
        }
        (normalize_host(h), parse_port(port_str, raw)?)
    } else {
        (normalize_host(authority), default_port)
    };

    if host.is_empty() {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }

    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path_and_query,
    })
}

fn parse_port(port_str: &str, raw: &str) -> Result<u16, RegistryError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| RegistryError::InvalidUrl(raw.to_owned()))?;
    if port == 0 {
        return Err(RegistryError::InvalidUrl(raw.to_owned()));
    }
    Ok(port)
}

pub fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

pub fn is_loopback_host(host: &str) -> bool {
    let norm = normalize_host(host);
    if norm == "localhost" {
        return true;
    }
    norm.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn host_in_allowlist(host: &str, allowed_hosts: &[String]) -> bool {
    let norm = normalize_host(host);
    if norm.is_empty() {
        return false;
    }
    allowed_hosts.iter().any(|allowed| {
        let a = normalize_host(allowed);
        !a.is_empty() && a == norm
    })
}

pub fn is_disallowed_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ssrf_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ssrf_ipv4(mapped);
            }
            let seg = v6.segments();
            let is_ula = (seg[0] & 0xfe00) == 0xfc00;
            let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
            let is_site_local = (seg[0] & 0xffc0) == 0xfec0;
            let is_doc = seg[0] == 0x2001 && seg[1] == 0x0db8;
            v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || is_ula
                || is_link_local
                || is_site_local
                || is_doc
        }
    }
}

fn is_disallowed_ssrf_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let oct = v4.octets();
    let is_unspecified = oct[0] == 0;
    let is_cgnat = oct[0] == 100 && (oct[1] & 0xc0) == 64;
    let is_ietf_protocol = oct[0] == 192 && oct[1] == 0 && oct[2] == 0;
    let is_benchmarking = oct[0] == 198 && (oct[1] & 0xfe) == 18;
    let is_reserved_or_future = oct[0] >= 240;
    is_unspecified
        || v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || is_cgnat
        || is_ietf_protocol
        || is_benchmarking
        || is_reserved_or_future
}

pub fn validate_fetch_url(
    url: &str,
    allowed_hosts: &[String],
    allow_insecure_loopback_http: bool,
) -> Result<ParsedUrl, RegistryError> {
    let parsed = parse_http_url(url)?;
    match parsed.scheme.as_str() {
        "https" => {}
        "http" if allow_insecure_loopback_http && is_loopback_host(&parsed.host) => {}
        _ => return Err(RegistryError::InsecureScheme(url.to_owned())),
    }
    if !host_in_allowlist(&parsed.host, allowed_hosts) {
        return Err(RegistryError::HostNotAllowed(parsed.host));
    }
    if let Ok(ip) = parsed.host.parse::<IpAddr>() {
        let allowed_loopback = allow_insecure_loopback_http && ip.is_loopback();
        if !allowed_loopback && is_disallowed_ssrf_ip(ip) {
            return Err(RegistryError::SsrfBlocked(ip.to_string()));
        }
    }
    Ok(parsed)
}

pub fn validate_resolved_addrs<'a>(
    addrs: impl IntoIterator<Item = &'a SocketAddr>,
    allow_loopback: bool,
) -> Result<(), RegistryError> {
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        let ip = addr.ip();
        if allow_loopback && ip.is_loopback() {
            continue;
        }
        if is_disallowed_ssrf_ip(ip) {
            return Err(RegistryError::SsrfBlocked(ip.to_string()));
        }
    }
    if !saw_any {
        return Err(RegistryError::InvalidUrl(
            "hostname did not resolve to any address".to_owned(),
        ));
    }
    Ok(())
}

pub fn is_loopback_or_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return mapped.is_loopback() || mapped.is_private();
            }
            let is_ula = (v6.segments()[0] & 0xfe00) == 0xfc00;
            v6.is_loopback() || is_ula
        }
    }
}

pub fn is_link_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(mapped) => mapped.is_link_local(),
            None => (v6.segments()[0] & 0xffc0) == 0xfe80,
        },
    }
}

pub fn is_allowed_download_ip(ip: IpAddr, allow_local_lan: bool, allow_link_local: bool) -> bool {
    if !is_disallowed_ssrf_ip(ip) {
        return true;
    }
    if allow_local_lan && is_loopback_or_lan_ip(ip) {
        return true;
    }
    if allow_link_local && is_link_local_ip(ip) {
        return true;
    }
    false
}

pub fn validate_server_download_url(
    url: &str,
    allow_local_lan: bool,
    allow_link_local: bool,
) -> Result<ParsedUrl, RegistryError> {
    let parsed = parse_http_url(url)?;
    if is_loopback_host(&parsed.host) && !allow_local_lan {
        return Err(RegistryError::SsrfBlocked(parsed.host));
    }
    if let Ok(ip) = parsed.host.parse::<IpAddr>()
        && !is_allowed_download_ip(ip, allow_local_lan, allow_link_local)
    {
        return Err(RegistryError::SsrfBlocked(ip.to_string()));
    }
    Ok(parsed)
}

pub fn validate_resolved_download_addrs<'a>(
    addrs: impl IntoIterator<Item = &'a SocketAddr>,
    allow_local_lan: bool,
    allow_link_local: bool,
) -> Result<(), RegistryError> {
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        let ip = addr.ip();
        if !is_allowed_download_ip(ip, allow_local_lan, allow_link_local) {
            return Err(RegistryError::SsrfBlocked(ip.to_string()));
        }
    }
    if !saw_any {
        return Err(RegistryError::InvalidUrl(
            "hostname did not resolve to any address".to_owned(),
        ));
    }
    Ok(())
}

pub fn is_plausible_server_downloads_base(raw: &[u8]) -> bool {
    if raw.is_empty() || raw.len() > 1024 {
        return false;
    }
    let Ok(s) = std::str::from_utf8(raw) else {
        return false;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return true;
    }
    let expanded = trimmed.replace("{host}", "example.com");
    parse_http_url(&expanded).is_ok()
}

pub fn resolve_redirect_url(current: &ParsedUrl, location: &str) -> Result<String, RegistryError> {
    let location = location.trim();
    if location.is_empty() || location.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(RegistryError::InvalidUrl(location.to_owned()));
    }
    if location.contains("://") {
        return Ok(location.to_owned());
    }
    let host_part = if current.host.contains(':') {
        format!("[{}]", current.host)
    } else {
        current.host.clone()
    };
    let default_port = if current.scheme == "https" { 443 } else { 80 };
    let port_part = if current.port == default_port {
        String::new()
    } else {
        format!(":{}", current.port)
    };
    if let Some(after_slashes) = location.strip_prefix("//") {
        return Ok(format!("{}://{after_slashes}", current.scheme));
    }
    if location.starts_with('/') {
        let clean = location.split('#').next().unwrap_or(location);
        return Ok(format!(
            "{}://{host_part}{port_part}{clean}",
            current.scheme
        ));
    }
    let current_path = current
        .path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("/");
    let dir = match current_path.rfind('/') {
        Some(pos) => &current_path[..=pos],
        None => "/",
    };
    let clean = location.split('#').next().unwrap_or(location);
    Ok(format!(
        "{}://{host_part}{port_part}{dir}{clean}",
        current.scheme
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn sample_manifest() -> PluginRegistryManifest {
        let json = r#"{
            "schema_version": 1,
            "entries": [
                {
                    "name": "Mazzarin's Demise VI",
                    "checksum": "0x12345678",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "size_bytes": 1024,
                    "url": "https://tain.totalcodex.net/plugins/mazz6.zip",
                    "archive_kind": "zip",
                    "filename": "Mazzarin's Demise VI",
                    "description": "Classic coop scenario"
                },
                {
                    "name": "Renamed Pack",
                    "checksum": 287454020,
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "size_bytes": 2048,
                    "url": "https://github.com/example/mod.plug",
                    "archive_kind": "raw"
                }
            ]
        }"#;
        PluginRegistryManifest::parse_json(json.as_bytes()).expect("valid manifest")
    }

    #[test]
    fn manifest_lookup_priority_matches_exact_then_checksum_then_ci_name() {
        let m = sample_manifest();
        let exact = m
            .lookup("mazzarin's demise vi", 0x1234_5678)
            .expect("exact case-insensitive");
        assert_eq!(exact.quality, RegistryMatchQuality::Exact);
        assert_eq!(exact.entry.checksum, 0x1234_5678);

        let by_crc = m
            .lookup("Something Else", 0x1234_5678)
            .expect("by checksum");
        assert_eq!(by_crc.quality, RegistryMatchQuality::ChecksumOnly);
        assert_eq!(by_crc.entry.name, "Mazzarin's Demise VI");

        let by_name_mismatch = m
            .lookup("MAZZARIN'S DEMISE VI", 0xdead_beef)
            .expect("by ci name");
        assert_eq!(
            by_name_mismatch.quality,
            RegistryMatchQuality::NameOnlyChecksumMismatch {
                expected_checksum: 0xdead_beef,
                registry_checksum: 0x1234_5678,
            }
        );

        let dec_crc = m.lookup("x", 287_454_020).expect("decimal checksum");
        assert_eq!(dec_crc.quality, RegistryMatchQuality::ChecksumOnly);
        assert_eq!(dec_crc.entry.name, "Renamed Pack");
    }

    #[test]
    fn validate_fetch_url_enforces_https_allowlist_and_blocks_userinfo_or_ssrf() {
        let allowed = default_allowed_hosts();
        assert!(validate_fetch_url("https://github.com/org/plugin.zip", &allowed, false).is_ok());
        assert!(matches!(
            validate_fetch_url("http://github.com/org/plugin.zip", &allowed, false),
            Err(RegistryError::InsecureScheme(_))
        ));
        assert!(matches!(
            validate_fetch_url("https://evil.example/plugin.zip", &allowed, false),
            Err(RegistryError::HostNotAllowed(_))
        ));
        let userinfo_url = format!("https://github.com{}evil.example/p.zip", '@');
        assert!(matches!(
            validate_fetch_url(&userinfo_url, &allowed, false),
            Err(RegistryError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_fetch_url(
                "https://169.254.169.254/latest",
                &["169.254.169.254".into()],
                false
            ),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(matches!(
            validate_fetch_url("https://127.0.0.1/p.zip", &["127.0.0.1".into()], false),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(
            validate_fetch_url("http://127.0.0.1:8080/p.zip", &["127.0.0.1".into()], true).is_ok()
        );
    }

    #[test]
    fn ssrf_ip_filter_blocks_private_loopback_link_local_cgnat_and_ula() {
        let blocked: &[IpAddr] = &[
            Ipv4Addr::new(127, 0, 0, 1).into(),
            Ipv4Addr::new(10, 1, 2, 3).into(),
            Ipv4Addr::new(172, 16, 0, 1).into(),
            Ipv4Addr::new(192, 168, 1, 1).into(),
            Ipv4Addr::new(169, 254, 169, 254).into(),
            Ipv4Addr::new(100, 64, 0, 1).into(),
            Ipv4Addr::new(0, 0, 0, 0).into(),
            Ipv6Addr::LOCALHOST.into(),
            Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1).into(),
            Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1).into(),
            Ipv4Addr::new(127, 0, 0, 1).to_ipv6_mapped().into(),
        ];
        for ip in blocked {
            assert!(is_disallowed_ssrf_ip(*ip), "expected blocked IP {ip}");
        }
        assert!(!is_disallowed_ssrf_ip(
            Ipv4Addr::new(140, 82, 114, 4).into()
        ));
    }

    #[test]
    fn redirect_resolution_handles_relative_and_rejects_downgrade() {
        let cur = parse_http_url("https://github.com/org/repo/releases/download/v1/mod.zip")
            .expect("parsed");
        assert_eq!(
            resolve_redirect_url(&cur, "/objects/mod.zip").unwrap(),
            "https://github.com/objects/mod.zip"
        );
        assert_eq!(
            resolve_redirect_url(&cur, "https://objects.githubusercontent.com/abc").unwrap(),
            "https://objects.githubusercontent.com/abc"
        );
        let allowed = default_allowed_hosts();
        let redir = resolve_redirect_url(&cur, "http://github.com/down").unwrap();
        assert!(matches!(
            validate_fetch_url(&redir, &allowed, false),
            Err(RegistryError::InsecureScheme(_))
        ));
    }

    #[test]
    fn percent_decoded_raw_filenames_and_zip_optional_filenames_and_control_char_rejection() {
        let raw_percent = PluginRegistryEntry {
            name: "Mazzarin's Demise VI".to_owned(),
            checksum: 0x1234_5678,
            sha256: "a".repeat(64),
            size_bytes: 1024,
            url: "https://tain.totalcodex.net/files/Mazzarin%27s%20Demise%20VI".to_owned(),
            archive_kind: ArchiveKind::Raw,
            filename: None,
            description: None,
        };
        assert_eq!(
            target_filename_for_raw_entry(&raw_percent).unwrap(),
            "Mazzarin's Demise VI"
        );
        assert_eq!(
            target_filename_for_entry(&raw_percent).unwrap(),
            Some("Mazzarin's Demise VI".to_owned())
        );

        let raw_traversal_url = PluginRegistryEntry {
            name: "../evil".to_owned(),
            url: "https://tain.totalcodex.net/files/..%2Fevil".to_owned(),
            ..raw_percent.clone()
        };
        assert!(target_filename_for_raw_entry(&raw_traversal_url).is_err());

        let raw_protected_url = PluginRegistryEntry {
            name: "Safe Fallback".to_owned(),
            url: "https://tain.totalcodex.net/files/Patch%201.5".to_owned(),
            ..raw_percent.clone()
        };
        assert!(target_filename_for_raw_entry(&raw_protected_url).is_err());

        let zip_without_filename = PluginRegistryEntry {
            url: "https://tain.totalcodex.net/files/mazz6_bundle.zip".to_owned(),
            archive_kind: ArchiveKind::Zip,
            filename: None,
            ..raw_percent.clone()
        };
        assert_eq!(
            target_filename_for_entry(&zip_without_filename).unwrap(),
            None
        );

        let zip_with_filename = PluginRegistryEntry {
            filename: Some("Mazzarin's Demise VI".to_owned()),
            ..zip_without_filename
        };
        assert_eq!(
            target_filename_for_entry(&zip_with_filename).unwrap(),
            Some("Mazzarin's Demise VI".to_owned())
        );

        assert!(sanitize_peer_plugin_filename("Mod\r\n").is_err());
        assert!(sanitize_peer_plugin_filename("\nMod").is_err());
        assert!(sanitize_peer_plugin_filename("Mod\tName").is_err());
        assert!(sanitize_peer_plugin_filename("Mod\x7f").is_err());
        assert_eq!(
            sanitize_peer_plugin_filename("  Mazzarin's Demise  ").unwrap(),
            "Mazzarin's Demise"
        );
    }

    #[test]
    fn server_download_ssrf_guard_blocks_local_from_public_peer_and_allows_lan_peer() {
        assert!(matches!(
            validate_server_download_url("http://127.0.0.1:8080/plugins/12345678", false, false),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(matches!(
            validate_server_download_url("http://localhost:8080/plugins/12345678", false, false),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(matches!(
            validate_server_download_url("http://192.168.1.50:8080/plugins/12345678", false, false),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(
            validate_server_download_url("http://127.0.0.1:8080/plugins/12345678", true, false)
                .is_ok()
        );
        assert!(
            validate_server_download_url("http://192.168.1.50:8080/plugins/12345678", true, false)
                .is_ok()
        );
        assert!(matches!(
            validate_server_download_url("http://169.254.169.254/latest/meta-data", true, false),
            Err(RegistryError::SsrfBlocked(_))
        ));
        assert!(is_plausible_server_downloads_base(
            b"http://{host}:8080/plugins/"
        ));
        assert!(is_plausible_server_downloads_base(b"/plugins/"));
        assert!(!is_plausible_server_downloads_base(b"file:///etc/passwd"));
        assert!(!is_plausible_server_downloads_base(b"//evil.example/p/"));
    }
}
