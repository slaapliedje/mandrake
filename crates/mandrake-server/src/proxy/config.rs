use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, ensure};

use crate::config::{TableKeys, parse_plugins_table};
use crate::http::{Request, percent_decode};
use crate::site::SiteConfig;

use super::{
    DEFAULT_MAX_CONNECTIONS, DEFAULT_MAX_DOWNLOADS, DEFAULT_MAX_FILE_TRANSFERS,
    DEFAULT_METASERVER_PATH,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustedProxy {
    Loopback,
    V4 {
        network: u32,
        mask: u32,
        prefix: u8,
    },
    V6 {
        network: u128,
        mask: u128,
        prefix: u8,
    },
}

pub(crate) fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
    }
}

impl TrustedProxy {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let trimmed = raw.trim();
        ensure!(!trimmed.is_empty(), "trusted_proxies entry cannot be empty");
        if trimmed.eq_ignore_ascii_case("loopback") {
            return Ok(Self::Loopback);
        }
        if let Some((addr_part, prefix_part)) = trimmed.split_once('/') {
            let addr = normalize_ip(
                addr_part
                    .trim()
                    .parse::<IpAddr>()
                    .map_err(|e| anyhow!("trusted_proxies {raw:?}: {e}"))?,
            );
            let prefix: u8 = prefix_part
                .trim()
                .parse()
                .map_err(|e| anyhow!("trusted_proxies {raw:?}: invalid prefix: {e}"))?;
            return match addr {
                IpAddr::V4(v4) => {
                    ensure!(
                        prefix <= 32,
                        "trusted_proxies {raw:?}: IPv4 prefix must be 0..=32"
                    );
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - prefix)
                    };
                    Ok(Self::V4 {
                        network: u32::from(v4) & mask,
                        mask,
                        prefix,
                    })
                }
                IpAddr::V6(v6) => {
                    ensure!(
                        prefix <= 128,
                        "trusted_proxies {raw:?}: IPv6 prefix must be 0..=128"
                    );
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u128::MAX << (128 - prefix)
                    };
                    Ok(Self::V6 {
                        network: u128::from(v6) & mask,
                        mask,
                        prefix,
                    })
                }
            };
        }
        let addr = normalize_ip(
            trimmed
                .parse::<IpAddr>()
                .map_err(|e| anyhow!("trusted_proxies {raw:?}: {e}"))?,
        );
        match addr {
            IpAddr::V4(v4) => Ok(Self::V4 {
                network: u32::from(v4),
                mask: u32::MAX,
                prefix: 32,
            }),
            IpAddr::V6(v6) => Ok(Self::V6 {
                network: u128::from(v6),
                mask: u128::MAX,
                prefix: 128,
            }),
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        match self {
            Self::Loopback => ip.is_loopback(),
            Self::V4 { network, mask, .. } => {
                matches!(ip, IpAddr::V4(v4) if (u32::from(v4) & *mask) == *network)
            }
            Self::V6 { network, mask, .. } => {
                matches!(ip, IpAddr::V6(v6) if (u128::from(v6) & *mask) == *network)
            }
        }
    }
}

pub fn parse_trusted_proxies_csv(raw: &str) -> anyhow::Result<Vec<TrustedProxy>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(TrustedProxy::parse)
        .collect()
}

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub listen: String,
    pub path: String,
    pub target: String,
    pub targets: BTreeMap<String, String>,
    pub metaserver: Option<MetaserverProxyConfig>,
    pub max_sessions: usize,
    pub max_connections: usize,
    pub site: SiteConfig,
    pub max_downloads: usize,
    pub max_file_transfers: usize,
    pub rooms_control_url: Option<String>,
    pub public_host: Option<String>,
    pub trusted_proxies: Vec<TrustedProxy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverProxyConfig {
    pub path: String,
    pub login: Option<String>,
    pub rooms: BTreeMap<String, String>,
    pub games: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMode {
    GameGreeting,
    GameNoGreeting,
    RawTcp,
}

impl ProxyConfig {
    pub fn load(path: &Path) -> anyhow::Result<ProxyConfig> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("config {}", path.display()))?;
        ProxyConfig::parse(&text).with_context(|| format!("config {}", path.display()))
    }

    pub fn parse(text: &str) -> anyhow::Result<ProxyConfig> {
        let doc = toml_edit::Document::parse(text.to_string()).map_err(|e| anyhow!("{e}"))?;
        let mut root = TableKeys::new(doc.as_table());
        let path = opt_str(&mut root, "path", "/myth2-ws")?;
        ensure!(
            path.starts_with('/') && !path.ends_with('/') || path == "/",
            "path {path:?}: starts with / and doesn't end with one"
        );
        let mut targets = BTreeMap::new();
        if let Some(t) = root.get("targets") {
            let t = t
                .as_table_like()
                .ok_or_else(|| anyhow!("[targets] is not a table"))?;
            for (name, v) in t.iter() {
                let v = v
                    .as_str()
                    .ok_or_else(|| anyhow!("targets.{name}: not a string"))?;
                targets.insert(name.to_string(), v.to_string());
            }
        }
        let metaserver = match root.get("metaserver") {
            None => None,
            Some(item) => Some(parse_metaserver_config(item, &path)?),
        };
        let max_sessions = match root.get("max_sessions") {
            None => 64,
            Some(i) => usize::try_from(
                i.as_integer()
                    .ok_or_else(|| anyhow!("max_sessions: not an integer"))?,
            )?,
        };
        let max_connections = match root.get("max_connections") {
            None => max_sessions.saturating_mul(4).max(DEFAULT_MAX_CONNECTIONS),
            Some(i) => usize::try_from(
                i.as_integer()
                    .ok_or_else(|| anyhow!("max_connections: not an integer"))?,
            )?,
        };
        let max_downloads = match root.get("max_downloads") {
            None => DEFAULT_MAX_DOWNLOADS,
            Some(i) => usize::try_from(
                i.as_integer()
                    .ok_or_else(|| anyhow!("max_downloads: not an integer"))?,
            )?,
        };
        let max_file_transfers = match root.get("max_file_transfers") {
            None => DEFAULT_MAX_FILE_TRANSFERS,
            Some(i) => usize::try_from(
                i.as_integer()
                    .ok_or_else(|| anyhow!("max_file_transfers: not an integer"))?,
            )?,
        };
        let offered_plugins = match root.get("offered_plugins") {
            None => None,
            Some(i) => Some(
                i.as_array()
                    .ok_or_else(|| anyhow!("offered_plugins: not an array"))?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| anyhow!("offered_plugins: not a string"))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?,
            ),
        };
        let listen = opt_str(&mut root, "listen", "0.0.0.0:8080")?;
        let target = opt_str(&mut root, "target", "127.0.0.1:3453")?;
        let experimental_m3_maps = match root.get("experimental_m3_maps") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("experimental_m3_maps: not true or false"))?,
        };
        let serve_m3_maps = match root.get("serve_m3_maps") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("serve_m3_maps: not true or false"))?,
        };
        let rooms_control_url = match root.get("rooms_control_url") {
            None => None,
            Some(i) => {
                let raw = i
                    .as_str()
                    .ok_or_else(|| anyhow!("rooms_control_url: not a string"))?;
                if raw.trim().is_empty() {
                    None
                } else {
                    Some(validate_loopback_control_url(raw)?)
                }
            }
        };
        let public_host = match root.get("public_host") {
            None => None,
            Some(i) => {
                let raw = i
                    .as_str()
                    .ok_or_else(|| anyhow!("public_host: not a string"))?;
                if raw.trim().is_empty() {
                    None
                } else {
                    Some(validate_public_authority(raw)?)
                }
            }
        };
        let trusted_proxies = match root.get("trusted_proxies") {
            None => vec![TrustedProxy::Loopback],
            Some(item) => {
                let arr = item
                    .as_array()
                    .ok_or_else(|| anyhow!("trusted_proxies: not an array"))?;
                let mut rules = Vec::with_capacity(arr.len());
                for v in arr.iter() {
                    let raw = v
                        .as_str()
                        .ok_or_else(|| anyhow!("trusted_proxies: not a string"))?;
                    rules.push(TrustedProxy::parse(raw)?);
                }
                rules
            }
        };
        let parsed_plugins = match root.get("plugins") {
            None => Default::default(),
            Some(p_item) => {
                let pt = p_item
                    .as_table_like()
                    .ok_or_else(|| anyhow!("[plugins] is not a table"))?;
                parse_plugins_table(pt, false)?
            }
        };
        ensure!(
            !(offered_plugins.is_some() && parsed_plugins.offered_plugins.is_some()),
            "cannot specify both root offered_plugins and [plugins] offered_plugins"
        );
        let offered_plugins = offered_plugins.or(parsed_plugins.offered_plugins);
        let site = SiteConfig {
            web_root: opt_dir(&mut root, "web_root")?,
            game_dir: opt_dir(&mut root, "game_dir")?,
            plugins_dir: opt_dir(&mut root, "plugins_dir")?,
            downloads_dir: opt_dir(&mut root, "downloads_dir")?,
            offered_plugins,
            allow_downloads: parsed_plugins.allow_downloads,
            max_download_bytes: parsed_plugins.max_download_mb.map(|mb| mb << 20),
            tfl_dir: opt_dir(&mut root, "tfl_dir")?,
            experimental_m3_maps,
            serve_m3_maps,
            m3_maps_dir: opt_dir(&mut root, "m3_maps_dir")?,
            m3_assets_dir: opt_dir(&mut root, "m3_assets_dir")?,
            myth3_data: opt_dir(&mut root, "myth3_data")?,
        };
        root.finish("")?;
        Ok(ProxyConfig {
            listen,
            path,
            target,
            targets,
            metaserver,
            max_sessions,
            max_connections,
            site,
            max_downloads,
            max_file_transfers,
            rooms_control_url,
            public_host,
            trusted_proxies,
        })
    }

    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|rule| rule.contains(ip))
    }

    pub fn resolve_client_ip(
        &self,
        peer: Option<IpAddr>,
        xff: Option<&str>,
        x_real_ip: Option<&str>,
    ) -> IpAddr {
        let peer_ip = normalize_ip(peer.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        if !self.is_trusted_proxy(peer_ip) {
            return peer_ip;
        }
        let mut fallback_trusted: Option<IpAddr> = None;
        if let Some(raw) = xff {
            for part in raw.rsplit(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    break;
                }
                let Ok(parsed) = trimmed.parse::<IpAddr>() else {
                    break;
                };
                let ip = normalize_ip(parsed);
                if !self.is_trusted_proxy(ip) {
                    return ip;
                }
                fallback_trusted = Some(ip);
            }
        }
        if let Some(raw) = x_real_ip
            && let Ok(parsed) = raw.trim().parse::<IpAddr>()
        {
            let ip = normalize_ip(parsed);
            if !self.is_trusted_proxy(ip) || fallback_trusted.is_none() {
                return ip;
            }
        }
        fallback_trusted.unwrap_or(peer_ip)
    }

    pub fn route(&self, path: &str) -> Option<&str> {
        self.route_with_mode(path).map(|(target, _)| target)
    }

    pub fn route_with_mode(&self, path: &str) -> Option<(&str, RouteMode)> {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        if let Some(ms) = &self.metaserver
            && path
                .strip_prefix(ms.path.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            return ms.route(path, query);
        }
        let game = extract_game_query(query);
        let name = if path == self.path || path == "/" {
            game
        } else {
            let rest = if self.path == "/" {
                path.strip_prefix('/')?
            } else {
                path.strip_prefix(self.path.as_str())?.strip_prefix('/')?
            };
            if rest.is_empty() || rest.contains('/') || game.is_some() {
                return None;
            }
            Some(rest)
        };
        let target = match name {
            None => Some(self.target.as_str()),
            Some(n) => self.targets.get(n).map(String::as_str),
        }?;
        Some((target, RouteMode::GameGreeting))
    }
}

impl MetaserverProxyConfig {
    fn route(&self, path: &str, query: &str) -> Option<(&str, RouteMode)> {
        let rest = path.strip_prefix(self.path.as_str())?.strip_prefix('/')?;
        if rest == "login" {
            if !query.is_empty() {
                return None;
            }
            return self.login.as_deref().map(|t| (t, RouteMode::RawTcp));
        }
        if let Some(room_raw) = rest.strip_prefix("room/") {
            if !query.is_empty() || room_raw.is_empty() || room_raw.contains('/') {
                return None;
            }
            let room_id = percent_decode(room_raw)?;
            if !is_safe_allowlist_key(&room_id) {
                return None;
            }
            return self
                .rooms
                .get(&room_id)
                .map(|t| (t.as_str(), RouteMode::RawTcp));
        }
        if rest == "game" {
            let key = parse_target_query(query)?;
            return self
                .games
                .get(&key)
                .map(|t| (t.as_str(), RouteMode::GameNoGreeting));
        }
        if let Some(name_raw) = rest.strip_prefix("game/") {
            if !query.is_empty() || name_raw.is_empty() || name_raw.contains('/') {
                return None;
            }
            let name = percent_decode(name_raw)?;
            if !is_safe_allowlist_key(&name) {
                return None;
            }
            return self
                .games
                .get(&name)
                .map(|t| (t.as_str(), RouteMode::GameNoGreeting));
        }
        None
    }
}

fn parse_metaserver_config(
    item: &toml_edit::Item,
    game_path: &str,
) -> anyhow::Result<MetaserverProxyConfig> {
    let table = item
        .as_table_like()
        .ok_or_else(|| anyhow!("[metaserver] is not a table"))?;
    let mut ms = TableKeys::new(table);
    let path = opt_str(&mut ms, "path", DEFAULT_METASERVER_PATH)?;
    ensure!(
        path.starts_with('/')
            && !path.ends_with('/')
            && path != "/"
            && path != "/healthz"
            && path != game_path
            && !path.contains('?')
            && !path.contains('#')
            && !path.chars().any(char::is_whitespace)
            && !path.split('/').any(|seg| seg == "." || seg == ".."),
        "metaserver.path {path:?}: must be a clean non-root path distinct from {game_path:?}"
    );
    let login = match ms.get("login") {
        None => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| anyhow!("metaserver.login: not a string"))?;
            ensure!(!s.is_empty(), "metaserver.login: empty target");
            Some(s.to_string())
        }
    };
    let rooms = parse_allowlist_table(ms.get("rooms"), "metaserver.rooms")?;
    let games = parse_allowlist_table(ms.get("games"), "metaserver.games")?;
    ms.finish("metaserver.")?;
    Ok(MetaserverProxyConfig {
        path,
        login,
        rooms,
        games,
    })
}

fn parse_allowlist_table(
    item: Option<&toml_edit::Item>,
    label: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let Some(item) = item else {
        return Ok(map);
    };
    let table = item
        .as_table_like()
        .ok_or_else(|| anyhow!("[{label}] is not a table"))?;
    for (key, value) in table.iter() {
        ensure!(
            is_safe_allowlist_key(key),
            "{label}.{key:?}: invalid allowlist key"
        );
        let target = value
            .as_str()
            .ok_or_else(|| anyhow!("{label}.{key}: not a string"))?;
        ensure!(!target.is_empty(), "{label}.{key}: empty target");
        map.insert(key.to_string(), target.to_string());
    }
    Ok(map)
}

fn is_safe_allowlist_key(key: &str) -> bool {
    !key.is_empty()
        && key != "."
        && key != ".."
        && !key
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'&'))
}

fn parse_target_query(query: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let mut target: Option<String> = None;
    for part in query.split('&') {
        if part.is_empty() {
            return None;
        }
        let (key, val) = part.split_once('=')?;
        if key.is_empty() {
            return None;
        }
        if key == "target" {
            if target.is_some() || val.is_empty() {
                return None;
            }
            let decoded = percent_decode(val)?;
            if !is_safe_allowlist_key(&decoded) {
                return None;
            }
            target = Some(decoded);
        }
    }
    target
}

fn opt_str(root: &mut TableKeys<'_>, key: &'static str, default: &str) -> anyhow::Result<String> {
    match root.get(key) {
        None => Ok(default.to_string()),
        Some(i) => Ok(i
            .as_str()
            .ok_or_else(|| anyhow!("{key}: not a string"))?
            .to_string()),
    }
}

fn opt_dir(root: &mut TableKeys<'_>, key: &'static str) -> anyhow::Result<Option<PathBuf>> {
    match root.get(key) {
        None => Ok(None),
        Some(i) => Ok(Some(
            i.as_str()
                .ok_or_else(|| anyhow!("{key}: not a string"))?
                .into(),
        )),
    }
}

pub fn validate_loopback_control_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "rooms_control_url is empty");
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
        .ok_or_else(|| anyhow!("rooms_control_url {raw:?}: must use http:// on loopback"))?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    ensure!(
        !authority.is_empty()
            && !authority.chars().any(char::is_whitespace)
            && !authority.chars().any(char::is_control)
            && !authority.contains(['/', '\\', '?', '#', '@']),
        "rooms_control_url {raw:?}: must be a clean http://host:port loopback authority"
    );
    let addrs: Vec<SocketAddr> = if let Ok(sa) = authority.parse::<SocketAddr>() {
        vec![sa]
    } else {
        authority
            .to_socket_addrs()
            .map_err(|e| anyhow!("rooms_control_url {raw:?}: {e}"))?
            .collect()
    };
    ensure!(
        !addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback() && a.port() > 0),
        "rooms_control_url {raw:?}: non-loopback address is forbidden"
    );
    Ok(format!("http://{authority}"))
}

pub fn validate_public_authority(raw: &str) -> anyhow::Result<String> {
    let (host, port) = mandrake_common::invite_url::parse_host_and_optional_port(raw.trim())
        .map_err(|e| anyhow!("invalid authority {raw:?}: {e}"))?;
    Ok(mandrake_common::invite_url::format_authority(&host, port))
}

pub(crate) fn split_authority_host(authority: &str) -> &str {
    if let Some(close) = authority.find(']')
        && authority.starts_with('[')
    {
        return &authority[..=close];
    }
    authority
        .split_once(':')
        .map_or(authority, |(host, _)| host)
}

pub(crate) fn split_path_and_query(path: &str) -> (&str, &str) {
    let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
    let path_only = path_only.split('#').next().unwrap_or("");
    (path_only, query)
}

pub(crate) fn extract_room_query(query: &str) -> Option<&str> {
    if query.is_empty() {
        return None;
    }
    query.split('&').find_map(|kv| kv.strip_prefix("room="))
}

pub(crate) fn extract_game_query(query: &str) -> Option<&str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("game="))
        .filter(|g| !g.is_empty())
}

pub(crate) fn public_authority_and_scheme(
    config: &ProxyConfig,
    req: &Request,
    peer_is_trusted_proxy: bool,
) -> (String, &'static str) {
    let authority = config
        .public_host
        .clone()
        .or_else(|| {
            if peer_is_trusted_proxy
                && let Some(raw) = req.header("x-forwarded-host")
                && let Some(last) = raw.rsplit(',').next()
                && let Ok(valid) = validate_public_authority(last)
            {
                return Some(valid);
            }
            req.header("host")
                .and_then(|raw| validate_public_authority(raw).ok())
        })
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    let scheme = if peer_is_trusted_proxy
        && let Some(proto_hdr) = req.header("x-forwarded-proto")
        && let Some(last_proto) = proto_hdr.rsplit(',').next()
    {
        let proto = last_proto.trim();
        if proto.eq_ignore_ascii_case("http") {
            "http"
        } else if proto.eq_ignore_ascii_case("https") {
            "https"
        } else {
            default_scheme_for_authority(&authority)
        }
    } else {
        default_scheme_for_authority(&authority)
    };
    (authority, scheme)
}

fn default_scheme_for_authority(authority: &str) -> &'static str {
    let host_only = split_authority_host(authority);
    if host_only == "localhost" || host_only == "127.0.0.1" || host_only == "[::1]" {
        "http"
    } else {
        "https"
    }
}
