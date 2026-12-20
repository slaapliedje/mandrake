use std::collections::BTreeSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail, ensure};
use mandrake_common::game_options::{COOPERATIVE, HOST_OBSERVER};
use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription, PluginList};
use mandrake_net::game_kind::GameKind;
use mandrake_net::m3::M3_HOST_OBSERVER;
use mandrake_net::metaserver::wire::DEFAULT_LOGIN_PORT;
use mandrake_net::tfl::{DataChecksums, TflWireMode};

pub const DEFAULT_PORT: u16 = 3453;
pub const DEFAULT_ROOMS_CONTROL_BIND: &str = "127.0.0.1:3452";
pub const DEFAULT_MAX_ROOMS: usize = 8;
pub const MAX_ALLOWED_ROOMS: usize = 64;
pub const DEFAULT_ROOM_PORT_START: u16 = 3453;
pub const DEFAULT_ROOM_PORT_END: u16 = 3460;
pub const DEFAULT_ROOM_IDLE_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_ROOM_EMPTY_REAP_SECS: u64 = 30;
pub const DEFAULT_ROOM_CREATE_RATE_LIMIT: u32 = 5;
pub const DEFAULT_SERVER_MAX_DOWNLOAD_MB: u64 = 512;
pub const MAX_SERVER_DOWNLOAD_MB: u64 = 4096;
const TICKS_A_MINUTE: i32 = 1800;
pub const DEFAULT_TFL_DATA_WORDS: DataChecksums = [0x1841_8fcf, 0x22cb_50e1];

pub(crate) struct TableKeys<'a> {
    table: &'a dyn toml_edit::TableLike,
    seen: BTreeSet<&'static str>,
}

impl<'a> TableKeys<'a> {
    pub(crate) fn new(table: &'a dyn toml_edit::TableLike) -> Self {
        Self {
            table,
            seen: BTreeSet::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &'static str) -> Option<&'a toml_edit::Item> {
        self.seen.insert(key);
        self.table.get(key)
    }

    pub(crate) fn finish(self, prefix: &str) -> anyhow::Result<()> {
        for (key, _) in self.table.iter() {
            ensure!(
                self.seen.contains(key),
                if prefix.is_empty() {
                    format!("unknown key {key:?}")
                } else {
                    format!("unknown key {prefix} {key:?}")
                }
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub kind: GameKind,
    pub tfl_wire: TflWireMode,
    pub tfl_plugin: Option<String>,
    pub tfl_data_words: DataChecksums,
    tfl_data_words_explicit: bool,
    pub data_dir: PathBuf,
    pub plugins_dir: Option<PathBuf>,
    pub port: u16,
    pub name: String,
    pub films_dir: PathBuf,
    pub work_dir: PathBuf,
    pub download_url: Option<String>,
    download_url_explicit: bool,
    pub experimental_m3_maps: bool,
    pub myth3_data: Option<PathBuf>,
    pub m3_maps_dir: PathBuf,
    pub m3_assets_dir: PathBuf,
    pub game: GameConfig,
    pub metaserver: Option<MetaserverHostConfig>,
    pub rooms: RoomsConfig,
    pub plugins: ServerPluginsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPluginsConfig {
    pub allow_downloads: bool,
    pub allow_peer_uploads: bool,
    pub max_download_mb: u64,
    pub offered_plugins: Option<Vec<String>>,
}

impl Default for ServerPluginsConfig {
    fn default() -> Self {
        Self {
            allow_downloads: false,
            allow_peer_uploads: false,
            max_download_mb: DEFAULT_SERVER_MAX_DOWNLOAD_MB,
            offered_plugins: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedPluginsTable {
    pub allow_downloads: Option<bool>,
    pub allow_peer_uploads: Option<bool>,
    pub max_download_mb: Option<u64>,
    pub offered_plugins: Option<Vec<String>>,
}

pub(crate) fn parse_plugins_table(
    t: &dyn toml_edit::TableLike,
    allow_peer_uploads_key: bool,
) -> anyhow::Result<ParsedPluginsTable> {
    let mut keys = TableKeys::new(t);
    let allow_downloads = match keys.get("allow_downloads") {
        None => None,
        Some(item) => Some(
            item.as_bool()
                .ok_or_else(|| anyhow!("[plugins] allow_downloads: not true or false"))?,
        ),
    };
    let allow_peer_uploads = if allow_peer_uploads_key {
        match keys.get("allow_peer_uploads") {
            None => None,
            Some(item) => Some(
                item.as_bool()
                    .ok_or_else(|| anyhow!("[plugins] allow_peer_uploads: not true or false"))?,
            ),
        }
    } else {
        None
    };
    let max_download_mb = match integer(keys.get("max_download_mb"), "[plugins] max_download_mb")? {
        None => None,
        Some(mb) => {
            ensure!(
                (1..=MAX_SERVER_DOWNLOAD_MB as i64).contains(&mb),
                "[plugins] max_download_mb {mb}: must be 1..={MAX_SERVER_DOWNLOAD_MB}"
            );
            Some(mb as u64)
        }
    };
    let offered_plugins = match keys.get("offered_plugins") {
        None => None,
        Some(item) => {
            let arr = item
                .as_array()
                .ok_or_else(|| anyhow!("[plugins] offered_plugins: not an array"))?;
            let mut names = Vec::with_capacity(arr.len());
            for v in arr.iter() {
                let raw = v
                    .as_str()
                    .ok_or_else(|| anyhow!("[plugins] offered_plugins: not a string"))?;
                ensure!(
                    !raw.bytes().any(|b| b < 0x20 || b == 0x7f),
                    "[plugins] offered_plugins {raw:?}: contains control characters"
                );
                let clean = mandrake_common::plugin_registry::sanitize_peer_plugin_filename(raw)
                    .map_err(|e| anyhow!("[plugins] offered_plugins {raw:?}: {e}"))?;
                names.push(clean);
            }
            Some(names)
        }
    };
    keys.finish("[plugins]")?;
    Ok(ParsedPluginsTable {
        allow_downloads,
        allow_peer_uploads,
        max_download_mb,
        offered_plugins,
    })
}

impl ServerPluginsConfig {
    pub fn max_download_bytes(&self) -> u64 {
        self.max_download_mb << 20
    }

    fn parse(t: &dyn toml_edit::TableLike) -> anyhow::Result<Self> {
        let parsed = parse_plugins_table(t, true)?;
        Ok(Self {
            allow_downloads: parsed.allow_downloads.unwrap_or(false),
            allow_peer_uploads: parsed.allow_peer_uploads.unwrap_or(false),
            max_download_mb: parsed
                .max_download_mb
                .unwrap_or(DEFAULT_SERVER_MAX_DOWNLOAD_MB),
            offered_plugins: parsed.offered_plugins,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomsConfig {
    pub enabled: bool,
    pub max_rooms: usize,
    pub port_start: u16,
    pub port_end: u16,
    pub bind_addr: IpAddr,
    pub control_bind: String,
    pub allow_non_loopback_control: bool,
    pub idle_timeout_secs: u64,
    pub empty_reap_secs: u64,
    pub create_rate_limit_per_ip: u32,
    pub public_host: Option<String>,
}

impl Default for RoomsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_rooms: DEFAULT_MAX_ROOMS,
            port_start: DEFAULT_ROOM_PORT_START,
            port_end: DEFAULT_ROOM_PORT_END,
            bind_addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            control_bind: DEFAULT_ROOMS_CONTROL_BIND.to_owned(),
            allow_non_loopback_control: false,
            idle_timeout_secs: DEFAULT_ROOM_IDLE_TIMEOUT_SECS,
            empty_reap_secs: DEFAULT_ROOM_EMPTY_REAP_SECS,
            create_rate_limit_per_ip: DEFAULT_ROOM_CREATE_RATE_LIMIT,
            public_host: None,
        }
    }
}

impl RoomsConfig {
    fn parse(t: &dyn toml_edit::TableLike) -> anyhow::Result<Self> {
        let mut keys = TableKeys::new(t);
        let enabled = match keys.get("enabled") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("[rooms] enabled: not true or false"))?,
        };
        let max_rooms = match integer(keys.get("max_rooms"), "[rooms] max_rooms")? {
            None => DEFAULT_MAX_ROOMS,
            Some(n) => {
                ensure!(n >= 1, "[rooms] max_rooms {n}: must be at least 1");
                let clamped = (n as usize).clamp(1, MAX_ALLOWED_ROOMS);
                if n as usize > MAX_ALLOWED_ROOMS {
                    tracing::warn!(
                        "[rooms] max_rooms {n} exceeds {MAX_ALLOWED_ROOMS}; clamping to {clamped}"
                    );
                }
                clamped
            }
        };
        let port_start = match integer(keys.get("port_start"), "[rooms] port_start")? {
            None => DEFAULT_ROOM_PORT_START,
            Some(p) => {
                let port = u16::try_from(p).map_err(|_| anyhow!("[rooms] port_start {p}"))?;
                ensure!(port > 0, "[rooms] port_start must be non-zero");
                port
            }
        };
        let port_end = match integer(keys.get("port_end"), "[rooms] port_end")? {
            None => DEFAULT_ROOM_PORT_END,
            Some(p) => {
                let port = u16::try_from(p).map_err(|_| anyhow!("[rooms] port_end {p}"))?;
                ensure!(port > 0, "[rooms] port_end must be non-zero");
                port
            }
        };
        let bind_addr = match string(keys.get("bind_addr"), "[rooms] bind_addr")? {
            None => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            Some(raw) => raw
                .trim()
                .parse::<IpAddr>()
                .map_err(|e| anyhow!("[rooms] bind_addr {raw:?}: {e}"))?,
        };
        let allow_non_loopback_control = match keys.get("allow_non_loopback_control") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("[rooms] allow_non_loopback_control: not true or false"))?,
        };
        let control_bind = string(keys.get("control_bind"), "[rooms] control_bind")?
            .unwrap_or_else(|| DEFAULT_ROOMS_CONTROL_BIND.to_owned());
        let idle_timeout_secs =
            match integer(keys.get("idle_timeout_secs"), "[rooms] idle_timeout_secs")? {
                None => DEFAULT_ROOM_IDLE_TIMEOUT_SECS,
                Some(s) => u64::try_from(s)
                    .map_err(|_| anyhow!("[rooms] idle_timeout_secs {s}: must be non-negative"))?,
            };
        let empty_reap_secs = match integer(keys.get("empty_reap_secs"), "[rooms] empty_reap_secs")?
        {
            None => DEFAULT_ROOM_EMPTY_REAP_SECS,
            Some(s) => u64::try_from(s)
                .map_err(|_| anyhow!("[rooms] empty_reap_secs {s}: must be non-negative"))?,
        };
        let create_rate_limit_per_ip = match integer(
            keys.get("create_rate_limit_per_ip"),
            "[rooms] create_rate_limit_per_ip",
        )? {
            None => DEFAULT_ROOM_CREATE_RATE_LIMIT,
            Some(limit) => {
                let v = u32::try_from(limit)
                    .map_err(|_| anyhow!("[rooms] create_rate_limit_per_ip {limit}"))?;
                ensure!(
                    v >= 1,
                    "[rooms] create_rate_limit_per_ip must be at least 1"
                );
                v
            }
        };
        let public_host = match string(keys.get("public_host"), "[rooms] public_host")? {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    let (host, port) =
                        mandrake_common::invite_url::parse_host_and_optional_port(trimmed)
                            .map_err(|e| anyhow!("[rooms] public_host {raw:?}: {e}"))?;
                    Some(mandrake_common::invite_url::format_authority(&host, port))
                }
            }
        };
        keys.finish("[rooms]")?;
        if enabled {
            ensure!(
                port_end >= port_start,
                "[rooms] port_end ({port_end}) must be >= port_start ({port_start})"
            );
            let pool_size = usize::from(port_end - port_start) + 1;
            ensure!(
                pool_size >= max_rooms,
                "[rooms] port range {port_start}..={port_end} ({pool_size} ports) is smaller than max_rooms ({max_rooms})"
            );
            let control_addr: SocketAddr = control_bind
                .parse()
                .map_err(|e| anyhow!("[rooms] control_bind {control_bind:?}: {e}"))?;
            ensure!(
                control_addr.ip().is_loopback() || allow_non_loopback_control,
                "[rooms] control_bind {control_bind:?} must be loopback (set allow_non_loopback_control = true only if explicitly required)"
            );
            if !control_addr.ip().is_loopback() {
                tracing::warn!(
                    "[rooms] control_bind {control_bind:?} is non-loopback; keep it unreachable from the public internet"
                );
            }
        }
        Ok(Self {
            enabled,
            max_rooms,
            port_start,
            port_end,
            bind_addr,
            control_bind,
            allow_non_loopback_control,
            idle_timeout_secs,
            empty_reap_secs,
            create_rate_limit_per_ip,
            public_host,
        })
    }

    pub fn pool_ports(&self) -> impl Iterator<Item = u16> {
        self.port_start..=self.port_end
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct MetaserverHostConfig {
    pub host: String,
    pub port: u16,
    pub login: String,
    pub password: String,
    pub room_id: i16,
    pub advertised_port: Option<u16>,
    pub allow_private_proxy_connect: bool,
}

impl fmt::Debug for MetaserverHostConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetaserverHostConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("login", &self.login)
            .field("password", &"<redacted>")
            .field("room_id", &self.room_id)
            .field("advertised_port", &self.advertised_port)
            .field(
                "allow_private_proxy_connect",
                &self.allow_private_proxy_connect,
            )
            .finish()
    }
}

pub const DEFAULT_DOWNLOAD_URL: &str = "http://{host}:8080/plugins/";

#[derive(Debug, Clone, Default)]
pub struct GameConfig {
    pub description_file: Option<PathBuf>,
    pub map: Option<[u8; 4]>,
    pub game_type: Option<i16>,
    pub time_limit_minutes: Option<i32>,
    pub difficulty: Option<i16>,
    pub max_players: Option<i16>,
    pub cooperative: Option<bool>,
    pub password: String,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("config {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        Config::parse(&text, base).with_context(|| format!("config {}", path.display()))
    }

    pub fn parse(text: &str, base: &Path) -> anyhow::Result<Config> {
        let doc = toml_edit::Document::parse(text.to_string()).map_err(|e| anyhow!("{e}"))?;
        let mut root = TableKeys::new(doc.as_table());
        let data_dir = string(root.get("data_dir"), "data_dir")?
            .map(|s| base.join(s))
            .ok_or_else(|| anyhow!("no data_dir"))?;
        let game_kind_raw = string(root.get("game_kind"), "game_kind")?;
        let game_item = root.get("game");
        let (kind, game) = match (game_kind_raw.as_deref(), game_item) {
            (Some(_), Some(item)) if item.is_str() => {
                bail!("game and game_kind cannot both be set as strings")
            }
            (None, Some(item)) if item.is_str() => {
                let raw = item.as_str().expect("checked is_str");
                (parse_game_kind(raw)?, GameConfig::default())
            }
            (raw, item) => {
                let kind = match raw {
                    None => GameKind::Myth2,
                    Some(s) => parse_game_kind(s)?,
                };
                let game = match item {
                    None => GameConfig::default(),
                    Some(item) => {
                        let t = item
                            .as_table_like()
                            .ok_or_else(|| anyhow!("[game] is not a table"))?;
                        GameConfig::parse(t, base)?
                    }
                };
                (kind, game)
            }
        };
        let tfl_wire_raw = string(root.get("tfl_wire"), "tfl_wire")?;
        let has_tfl_wire = tfl_wire_raw.is_some();
        let tfl_wire = match tfl_wire_raw.as_deref() {
            None | Some("mandrake") => TflWireMode::Mandrake,
            Some("1.5") => TflWireMode::Stock15,
            Some(other) => bail!("tfl_wire {other:?}: \"mandrake\" or \"1.5\""),
        };
        ensure!(
            kind == GameKind::Tfl || !has_tfl_wire,
            "tfl_wire is a TFL instance's (game_kind = \"tfl\")"
        );
        let tfl_plugin = string(root.get("tfl_plugin"), "tfl_plugin")?;
        ensure!(
            kind == GameKind::Tfl || tfl_plugin.is_none(),
            "tfl_plugin is a TFL instance's (game_kind = \"tfl\")"
        );
        let tfl_words_item = root.get("tfl_data_words");
        let has_tfl_words = tfl_words_item.is_some();
        let tfl_data_words = match tfl_words_item {
            None if kind == GameKind::Tfl => {
                let active_plugin_checksum = tfl_plugin
                    .as_deref()
                    .and_then(|spec| find_tfl_plugin(&data_dir, spec))
                    .map(|p| p.checksum);
                mandrake_tag::tag_files::tfl_data_checksums(&data_dir, active_plugin_checksum)
                    .unwrap_or(DEFAULT_TFL_DATA_WORDS)
            }
            None => DEFAULT_TFL_DATA_WORDS,
            Some(item) => {
                let words: Vec<u32> = item
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_integer().and_then(|v| u32::try_from(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                ensure!(
                    words.len() == 2,
                    "tfl_data_words: two 32-bit words, the install's first and second data checksums"
                );
                [words[0], words[1]]
            }
        };
        ensure!(
            kind == GameKind::Tfl || !has_tfl_words,
            "tfl_data_words is a TFL instance's (game_kind = \"tfl\")"
        );
        let port = match integer(root.get("port"), "port")? {
            None => DEFAULT_PORT,
            Some(p) => u16::try_from(p).map_err(|_| anyhow!("port {p}"))?,
        };
        let raw_download_url = string(root.get("download_url"), "download_url")?;
        let download_url_explicit = raw_download_url.is_some();
        let download_url = match raw_download_url {
            None => Some(DEFAULT_DOWNLOAD_URL.to_string()),
            Some(u) if u.is_empty() => None,
            Some(u) => {
                ensure!(
                    (u.starts_with("http://") || u.starts_with("https://"))
                        && u.ends_with('/')
                        && u.len() <= mandrake_net::ours::DOWNLOADS_URL_MAX
                        && !u.contains(char::is_control),
                    "download_url {u:?}: an http:// or https:// URL ending in /"
                );
                Some(u)
            }
        };
        let download_url =
            download_url.filter(|_| matches!(kind, GameKind::Myth2 | GameKind::Myth3));
        let plugins_dir = string(root.get("plugins_dir"), "plugins_dir")?.map(|s| base.join(s));
        let experimental_m3_maps = match root.get("experimental_m3_maps") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("experimental_m3_maps: not true or false"))?,
        };
        ensure!(
            kind == GameKind::Myth2 || !experimental_m3_maps,
            "experimental_m3_maps is only supported for Myth II (game_kind = \"myth2\")"
        );
        let myth3_data = string(root.get("myth3_data"), "myth3_data")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| base.join(s));
        ensure!(
            kind == GameKind::Myth2 || myth3_data.is_none(),
            "myth3_data is only supported for Myth II (game_kind = \"myth2\")"
        );
        let explicit_m3_maps_dir = string(root.get("m3_maps_dir"), "m3_maps_dir")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| base.join(s));
        ensure!(
            kind == GameKind::Myth2 || explicit_m3_maps_dir.is_none(),
            "m3_maps_dir is only supported for Myth II (game_kind = \"myth2\")"
        );
        let m3_maps_dir =
            explicit_m3_maps_dir.unwrap_or_else(|| base.join(mandrake_m3_in_m2::M3_MAPS_SUBDIR));
        let explicit_m3_assets_dir = string(root.get("m3_assets_dir"), "m3_assets_dir")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| base.join(s));
        ensure!(
            kind == GameKind::Myth2 || explicit_m3_assets_dir.is_none(),
            "m3_assets_dir is only supported for Myth II (game_kind = \"myth2\")"
        );
        let m3_assets_dir = explicit_m3_assets_dir
            .unwrap_or_else(|| base.join(mandrake_m3_in_m2::M3_ASSETS_SUBDIR));
        let name = string(root.get("name"), "name")?.unwrap_or_else(|| match kind {
            GameKind::Myth3 => "Myth III Server".into(),
            GameKind::Myth2 | GameKind::Tfl => "Myth II Server".into(),
        });
        let films_dir = string(root.get("films_dir"), "films_dir")?
            .map(|s| base.join(s))
            .unwrap_or_else(|| base.join("films"));
        let work_dir = string(root.get("work_dir"), "work_dir")?
            .map(|s| base.join(s))
            .unwrap_or_else(|| base.join("work"));
        let metaserver = match root.get("metaserver") {
            None => None,
            Some(item) => {
                let t = item
                    .as_table_like()
                    .ok_or_else(|| anyhow!("[metaserver] is not a table"))?;
                Some(MetaserverHostConfig::parse(t)?)
            }
        };
        ensure!(
            matches!(kind, GameKind::Myth2 | GameKind::Myth3) || metaserver.is_none(),
            "[metaserver] is only supported for Myth II (game_kind = \"myth2\") and Myth III (game_kind = \"myth3\")"
        );
        let rooms = match root.get("rooms") {
            None => RoomsConfig::default(),
            Some(item) => {
                let t = item
                    .as_table_like()
                    .ok_or_else(|| anyhow!("[rooms] is not a table"))?;
                RoomsConfig::parse(t)?
            }
        };
        ensure!(
            !(rooms.enabled && metaserver.is_some()),
            "[rooms] and [metaserver] cannot both be enabled"
        );
        let plugins = match root.get("plugins") {
            None => ServerPluginsConfig::default(),
            Some(item) => {
                let t = item
                    .as_table_like()
                    .ok_or_else(|| anyhow!("[plugins] is not a table"))?;
                ServerPluginsConfig::parse(t)?
            }
        };
        root.finish("")?;
        Ok(Config {
            kind,
            tfl_wire,
            tfl_plugin,
            tfl_data_words,
            tfl_data_words_explicit: has_tfl_words,
            data_dir,
            download_url,
            download_url_explicit,
            experimental_m3_maps,
            myth3_data,
            m3_maps_dir,
            m3_assets_dir,
            plugins_dir,
            port,
            name,
            films_dir,
            work_dir,
            game,
            metaserver,
            rooms,
            plugins,
        })
    }

    pub fn effective_download_url(&self) -> Option<&str> {
        let url = self.download_url.as_deref()?;
        if self.plugins.allow_downloads
            || (self.download_url_explicit
                && url != DEFAULT_DOWNLOAD_URL
                && !self.is_own_public_plugins_url(url))
        {
            Some(url)
        } else {
            None
        }
    }

    fn is_own_public_plugins_url(&self, url: &str) -> bool {
        let Some(host) = self.rooms.public_host.as_deref() else {
            return false;
        };
        url.eq_ignore_ascii_case(&format!("https://{host}/plugins/"))
            || url.eq_ignore_ascii_case(&format!("http://{host}/plugins/"))
            || url.eq_ignore_ascii_case(&format!("https://{host}/api/plugins/"))
            || url.eq_ignore_ascii_case(&format!("http://{host}/api/plugins/"))
    }

    pub fn resolve_tfl_plugin(
        &self,
    ) -> anyhow::Result<Option<mandrake_tag::tag_files::TflExternalPlugin>> {
        let Some(spec) = self.tfl_plugin.as_deref() else {
            return Ok(None);
        };
        let plugin = find_tfl_plugin(&self.data_dir, spec).ok_or_else(|| {
            anyhow!(
                "tfl_plugin {spec:?}: not found in {}/tags/plugins",
                self.data_dir.display()
            )
        })?;
        Ok(Some(plugin))
    }

    pub fn game_dir(&self) -> anyhow::Result<PathBuf> {
        let Some(plugins) = self
            .plugins_dir
            .as_ref()
            .filter(|_| matches!(self.kind, GameKind::Myth2 | GameKind::Myth3))
        else {
            return Ok(self.data_dir.clone());
        };
        if same(plugins, &self.data_dir.join("plugins")) {
            return Ok(self.data_dir.clone());
        }
        let dir = self.work_dir.join("game");
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        }
        std::fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        let abs = |p: &Path| std::fs::canonicalize(p).with_context(|| format!("{}", p.display()));
        for e in std::fs::read_dir(&self.data_dir)
            .with_context(|| format!("data_dir {}", self.data_dir.display()))?
        {
            let e = e?;
            if e.file_name() != "plugins" {
                link(&abs(&e.path())?, &dir.join(e.file_name()))?;
            }
        }
        link(&abs(plugins)?, &dir.join("plugins"))?;
        Ok(dir)
    }

    pub fn description(&self) -> anyhow::Result<GameDescription> {
        let g = &self.game;
        let mut d = match &g.description_file {
            Some(path) => {
                let bytes = std::fs::read(path)
                    .with_context(|| format!("description_file {}", path.display()))?;
                let m = mandrake_net::wire::Message::decode(&bytes)
                    .map_err(|e| anyhow!("description_file {}: {e}", path.display()))?;
                GameDescription::from_body(&m.body)
                    .map_err(|e| anyhow!("description_file {}: {e}", path.display()))?
            }
            None if self.kind == GameKind::Tfl => {
                let plugin = self.resolve_tfl_plugin()?;
                let words = if self.tfl_data_words_explicit {
                    self.tfl_data_words
                } else {
                    mandrake_tag::tag_files::tfl_data_checksums(
                        &self.data_dir,
                        plugin.as_ref().map(|p| p.checksum),
                    )
                    .unwrap_or(self.tfl_data_words)
                };
                mandrake_session::net::tfl_host_description(
                    &mandrake_session::Text(self.name.as_bytes().to_vec()),
                    &mandrake_session::Text(g.password.as_bytes().to_vec()),
                    words,
                )
            }
            None if self.kind == GameKind::Myth3 => mandrake_session::net::m3_host_description(
                &mandrake_session::Text(self.name.as_bytes().to_vec()),
                &mandrake_session::Text(g.password.as_bytes().to_vec()),
                mandrake_session::m3::m3_dir_foundation_checksum(&self.data_dir),
                None,
                PluginList::default(),
            ),
            None => mandrake_session::net::host_description(
                &mandrake_session::Text(self.name.as_bytes().to_vec()),
                &mandrake_session::Text(g.password.as_bytes().to_vec()),
                0,
            ),
        };
        let kind_ok = if self.kind == GameKind::Tfl && d.parameters.version == 0 {
            true
        } else {
            GameKind::of(&d) == self.kind
        };
        ensure!(
            kind_ok,
            "description_file: a {:?} game on a {:?} server",
            GameKind::of(&d),
            self.kind
        );
        d.game_name = self.name.as_bytes().to_vec();
        if let Some(mesh) = g.map {
            d.parameters.mesh = mesh;
            if g.description_file.is_none()
                && self.kind == GameKind::Myth2
                && self.experimental_m3_maps
            {
                let sources = mandrake_m3_in_m2::discover_m3_assets_with_dirs(
                    Some(&self.m3_assets_dir),
                    Some(&self.m3_maps_dir),
                    self.myth3_data.as_deref(),
                );
                if let Ok(catalog) = mandrake_m3_in_m2::M3MapsetCatalog::build(sources) {
                    let target = mandrake_common::FourCC::new(mesh);
                    if let Some((mapset, map_entry)) = catalog
                        .mapsets
                        .iter()
                        .find_map(|ms| ms.maps.iter().find(|m| m.id == target).map(|m| (ms, m)))
                    {
                        d.map_name = mandrake_rec::mac_roman::encode(&map_entry.name);
                        let virtual_plugin =
                            mandrake_session::m3_in_m2::virtual_plugin_for_mapset(mapset);
                        d.plugins = PluginList::for_entry_point(
                            Some(mandrake_common::game_options::GAMEPLAY_1_8_5 as i16),
                            &[virtual_plugin],
                        );
                        d.parameters.plugin_count = d.plugins.0.len() as u16;
                    }
                }
            }
        }
        if let Some(t) = g.game_type {
            d.parameters.game_type = t;
        }
        if let Some(m) = g.time_limit_minutes {
            d.parameters.time_limit = m
                .checked_mul(TICKS_A_MINUTE)
                .ok_or_else(|| anyhow!("[game] time_limit_minutes {m} overflows ticks"))?;
        }
        if let Some(v) = g.difficulty {
            d.parameters.difficulty = v;
        }
        if let Some(v) = g.max_players {
            d.parameters.max_players = v;
        }
        match g.cooperative {
            Some(true) => d.parameters.options |= COOPERATIVE,
            Some(false) => d.parameters.options &= !COOPERATIVE,
            None => {}
        }
        match self.kind {
            GameKind::Myth2 => d.parameters.options |= HOST_OBSERVER,
            GameKind::Myth3 => d.parameters.options |= M3_HOST_OBSERVER,
            GameKind::Tfl => {}
        }
        if g.password.is_empty() {
            d.flags &= !FLAG_PASSWORD;
        } else {
            d.flags |= FLAG_PASSWORD;
        }
        ensure!(d.parameters.mesh != [0; 4], "[game]: no map");
        Ok(d)
    }
}

impl MetaserverHostConfig {
    fn parse(t: &dyn toml_edit::TableLike) -> anyhow::Result<Self> {
        let mut keys = TableKeys::new(t);
        let raw_host = string(keys.get("host"), "[metaserver] host")?
            .ok_or_else(|| anyhow!("[metaserver] host is required"))?;
        let explicit_port = match integer(keys.get("port"), "[metaserver] port")? {
            None => None,
            Some(p) => {
                let port = u16::try_from(p).map_err(|_| anyhow!("[metaserver] port {p}"))?;
                ensure!(port > 0, "[metaserver] port must be non-zero");
                Some(port)
            }
        };
        let default_port = explicit_port.unwrap_or(DEFAULT_LOGIN_PORT);
        let (host, port) = mandrake_session::metaserver::parse_host_port(&raw_host, default_port);
        ensure!(!host.trim().is_empty(), "[metaserver] host cannot be empty");
        ensure!(port > 0, "[metaserver] port must be non-zero");
        let login = string(keys.get("login"), "[metaserver] login")?.unwrap_or_default();
        let password = string(keys.get("password"), "[metaserver] password")?.unwrap_or_default();
        let room_id = match integer(keys.get("room_id"), "[metaserver] room_id")? {
            None => 0,
            Some(r) => i16::try_from(r).map_err(|_| anyhow!("[metaserver] room_id {r}"))?,
        };
        let advertised_port =
            match integer(keys.get("advertised_port"), "[metaserver] advertised_port")? {
                None => None,
                Some(p) => {
                    let port = u16::try_from(p)
                        .map_err(|_| anyhow!("[metaserver] advertised_port {p}"))?;
                    ensure!(port > 0, "[metaserver] advertised_port must be non-zero");
                    Some(port)
                }
            };
        let allow_private_proxy_connect = match keys.get("allow_private_proxy_connect") {
            None => false,
            Some(item) => item
                .as_bool()
                .ok_or_else(|| anyhow!("[metaserver] allow_private_proxy_connect: not a bool"))?,
        };
        keys.finish("[metaserver]")?;
        Ok(Self {
            host,
            port,
            login,
            password,
            room_id,
            advertised_port,
            allow_private_proxy_connect,
        })
    }
}

impl GameConfig {
    fn parse(t: &dyn toml_edit::TableLike, base: &Path) -> anyhow::Result<GameConfig> {
        let mut keys = TableKeys::new(t);
        let map = match string(keys.get("map"), "map")? {
            None => None,
            Some(m) => {
                let b = m.as_bytes();
                ensure!(
                    b.len() == 4,
                    "[game] map {m:?}: a mesh tag is four characters"
                );
                Some([b[0], b[1], b[2], b[3]])
            }
        };
        let cooperative = match keys.get("cooperative") {
            None => None,
            Some(i) => Some(
                i.as_bool()
                    .ok_or_else(|| anyhow!("[game] cooperative: not true or false"))?,
            ),
        };
        let description_file =
            string(keys.get("description_file"), "description_file")?.map(|s| base.join(s));
        let game_type = short(&mut keys, "game_type")?;
        let time_limit_minutes = integer(keys.get("time_limit_minutes"), "time_limit_minutes")?
            .map(|v| i32::try_from(v).map_err(|_| anyhow!("time_limit_minutes {v}")))
            .transpose()?;
        let difficulty = short(&mut keys, "difficulty")?;
        let max_players = short(&mut keys, "max_players")?;
        let password = string(keys.get("password"), "password")?.unwrap_or_default();
        keys.finish("[game]")?;
        Ok(GameConfig {
            description_file,
            map,
            game_type,
            time_limit_minutes,
            difficulty,
            max_players,
            cooperative,
            password,
        })
    }
}

fn find_tfl_plugin(
    data_dir: &Path,
    spec: &str,
) -> Option<mandrake_tag::tag_files::TflExternalPlugin> {
    let plugins = mandrake_tag::tag_files::tfl_external_plugins(data_dir);
    if let Some(found) = plugins.iter().find(|p| p.name.eq_ignore_ascii_case(spec)) {
        return Some(found.clone());
    }
    if let Some(found) = plugins.iter().find(|p| {
        p.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(spec))
            || p.path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(spec))
    }) {
        return Some(found.clone());
    }
    let hex = spec
        .strip_prefix("0x")
        .or_else(|| spec.strip_prefix("0X"))
        .unwrap_or(spec);
    if let Ok(checksum) = u32::from_str_radix(hex, 16) {
        return plugins.into_iter().find(|p| p.checksum == checksum);
    }
    None
}

fn parse_game_kind(raw: &str) -> anyhow::Result<GameKind> {
    match raw {
        "myth2" => Ok(GameKind::Myth2),
        "tfl" => Ok(GameKind::Tfl),
        "myth3" => Ok(GameKind::Myth3),
        other => bail!("game_kind {other:?}: \"myth2\", \"tfl\", or \"myth3\""),
    }
}

fn short(keys: &mut TableKeys<'_>, key: &'static str) -> anyhow::Result<Option<i16>> {
    integer(keys.get(key), key)?
        .map(|v| i16::try_from(v).map_err(|_| anyhow!("[game] {key} {v}")))
        .transpose()
}

fn string(item: Option<&toml_edit::Item>, key: &str) -> anyhow::Result<Option<String>> {
    match item {
        None => Ok(None),
        Some(i) => match i.as_str() {
            Some(s) => Ok(Some(s.to_string())),
            None => bail!("{key}: not a string"),
        },
    }
}

fn integer(item: Option<&toml_edit::Item>, key: &str) -> anyhow::Result<Option<i64>> {
    match item {
        None => Ok(None),
        Some(i) => match i.as_integer() {
            Some(v) => Ok(Some(v)),
            None => bail!("{key}: not an integer"),
        },
    }
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(from, to)
        .with_context(|| format!("link {} -> {}", to.display(), from.display()))
}

#[cfg(not(unix))]
fn link(_from: &Path, _to: &Path) -> anyhow::Result<()> {
    bail!("plugins_dir apart from data_dir needs symbolic links (Unix)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_reads_with_its_defaults_and_paths() {
        let c = Config::parse(
            "data_dir = \"/data/myth2\"\nname = \"Ours\"\n[game]\nmap = \"wabe\"\n\
             time_limit_minutes = 1\ngame_type = 4\n",
            Path::new("/etc/m2"),
        )
        .unwrap();
        assert_eq!(c.data_dir, PathBuf::from("/data/myth2"));
        assert_eq!(c.port, DEFAULT_PORT);
        assert_eq!(c.films_dir, PathBuf::from("/etc/m2/films"));
        assert_eq!(c.m3_maps_dir, PathBuf::from("/etc/m2/m3_maps"));
        assert_eq!(c.m3_assets_dir, PathBuf::from("/etc/m2/m3_assets"));
        assert_eq!(c.download_url.as_deref(), Some(DEFAULT_DOWNLOAD_URL));
        let d = c.description().unwrap();
        assert_eq!(&d.parameters.mesh, b"wabe");
        assert_eq!(d.parameters.time_limit, 1800);
        assert_eq!(d.parameters.game_type, 4);
        assert_eq!(d.game_name, b"Ours");
        assert_ne!(
            d.parameters.options & HOST_OBSERVER,
            0,
            "Server is Observer"
        );
        assert_eq!(d.flags & FLAG_PASSWORD, 0);
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let base = Path::new(".");
        assert!(Config::parse("port = 1\n", base).is_err(), "no data_dir");
        assert!(Config::parse("data_dir = \"d\"\nprot = 1\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\nport = 70000\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\n[game]\nmap = \"long\"\nx = 1\n", base).is_err());
        assert!(Config::parse("data_dir = \"d\"\n[game]\nmap = \"abc\"\n", base).is_err());
        let url =
            |u: &str| Config::parse(&format!("data_dir = \"d\"\ndownload_url = \"{u}\"\n"), base);
        assert_eq!(url("").unwrap().download_url, None);
        assert_eq!(
            url("https://myth.example/plugins/")
                .unwrap()
                .download_url
                .as_deref(),
            Some("https://myth.example/plugins/")
        );
        assert!(url("ftp://x/").is_err());
        assert!(url("http://x/plugins").is_err());
        assert!(Config::parse("data_dir = \"d\"\ngame_kind = \"tfl2\"\n", base).is_err());
        assert!(
            Config::parse("data_dir = \"d\"\ntfl_data_words = [1, 2]\n", base).is_err(),
            "a Myth II instance's"
        );
        assert!(
            Config::parse(
                "data_dir = \"d\"\ngame_kind = \"tfl\"\ntfl_data_words = [1]\n",
                base
            )
            .is_err()
        );
        let overflow = Config::parse(
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\ntime_limit_minutes = 2000000\n",
            base,
        )
        .unwrap();
        assert!(overflow.description().is_err());
    }

    #[test]
    fn a_tfl_instance_offers_tfls_game_with_no_observer() {
        let c = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"/data/tfl\"\nplugins_dir = \"/data/plugins\"\n\
             name = \"TFL\"\n[game]\ntime_limit_minutes = 2\n",
            Path::new("/etc/m2"),
        )
        .unwrap();
        assert_eq!(c.kind, GameKind::Tfl);
        assert_eq!(c.tfl_data_words, DEFAULT_TFL_DATA_WORDS);
        assert_eq!(c.download_url, None, "no plugins");
        assert_eq!(c.game_dir().unwrap(), PathBuf::from("/data/tfl"));
        let d = c.description().unwrap();
        assert_eq!(GameKind::of(&d), GameKind::Tfl);
        assert_eq!(&d.parameters.mesh, b"58cm");
        assert_eq!(d.parameters.time_limit, 3600);
        assert_eq!(
            d.parameters.options & HOST_OBSERVER,
            0,
            "TFL has no observer"
        );
        assert_eq!(
            mandrake_net::tfl::check_data(&d, DEFAULT_TFL_DATA_WORDS),
            Ok(()),
            "our TFL clients' data words"
        );
        let words = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_data_words = [0x11, 0xffffffff]\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(words.tfl_data_words, [0x11, u32::MAX]);
        let d = words.description().unwrap();
        assert_eq!(mandrake_net::tfl::plugin_checksum(&d), None);

        assert_eq!(c.tfl_wire, TflWireMode::Mandrake);
        let wire15 = Config::parse(
            "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_wire = \"1.5\"\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(wire15.tfl_wire, TflWireMode::Stock15);
        assert!(
            Config::parse(
                "game_kind = \"tfl\"\ndata_dir = \"d\"\ntfl_wire = \"unknown\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth2\"\ndata_dir = \"d\"\ntfl_wire = \"1.5\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth2\"\ndata_dir = \"d\"\ntfl_plugin = \"ModA\"\n",
                Path::new("."),
            )
            .is_err()
        );
    }

    #[test]
    fn tfl_config_computes_real_checksums_and_resolves_external_plugin() {
        type SyntheticTag<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

        fn build_gor(
            name: &str,
            checksum: u32,
            gor_type: i16,
            tags: &[SyntheticTag<'_>],
        ) -> Vec<u8> {
            use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};
            let mut out = vec![0u8; GorHeader::DATA_START as usize];
            let mut dir = Vec::new();
            for &(group, id, tag_name, payload) in tags {
                let mut entry = [0u8; GorTagHeader::SIZE];
                let nb = tag_name.as_bytes();
                let nlen = nb.len().min(31);
                entry[..nlen].copy_from_slice(&nb[..nlen]);
                entry[0x20..0x24].copy_from_slice(&group);
                entry[0x24..0x28].copy_from_slice(&id);
                entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
                entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
                entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
                entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
                out.extend_from_slice(payload);
                dir.extend_from_slice(&entry);
            }
            let dir_off = out.len() as u32;
            out[0..2].copy_from_slice(&gor_type.to_be_bytes());
            out[2..4].copy_from_slice(&1u16.to_be_bytes());
            let nb = name.as_bytes();
            let nlen = nb.len().min(31);
            out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
            out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
            out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
            out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
            out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
            out.extend_from_slice(&dir);
            out
        }

        let tmp = std::env::temp_dir().join(format!(
            "mandrake_server_tfl_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let tags_dir = tmp.join("tags");
        let plugins_dir = tags_dir.join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        let mut mesh_bytes = vec![0u8; 0x110];
        mesh_bytes[0x4c..0x50].copy_from_slice(&1u32.to_be_bytes());
        std::fs::write(
            tags_dir.join("ARTSOUND.GOR"),
            build_gor(
                "ARTSOUND",
                0x1010_0000,
                0,
                &[(*b"soun", *b"s001", "s", &[1])],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("TAGS.GOR"),
            build_gor(
                "TAGS",
                0x0000_2020,
                0,
                &[(*b"mesh", *b"58cm", "base", &mesh_bytes)],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("PRIVATE.GOR"),
            build_gor(
                "PRIVATE",
                0x3333_4444,
                0,
                &[(*b"text", *b"t001", "p", b"ok")],
            ),
        )
        .unwrap();
        std::fs::write(
            plugins_dir.join("extra_pack.gor"),
            build_gor(
                "Extra Pack",
                0x5555_6666,
                1,
                &[(*b"mesh", *b"m001", "mod map", &mesh_bytes)],
            ),
        )
        .unwrap();

        let base_cfg = Config::parse(
            &format!(
                "game_kind = \"tfl\"\ndata_dir = {:?}\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(base_cfg.tfl_data_words, [0x1010_2020, 0x3333_4444]);
        let base_desc = base_cfg.description().unwrap();
        assert_eq!(
            mandrake_net::tfl::film_checksums(&base_desc),
            [0x1010_2020, 0x3333_4444]
        );

        let mod_cfg = Config::parse(
            &format!(
                "game_kind = \"tfl\"\ndata_dir = {:?}\ntfl_plugin = \"Extra Pack\"\n\
                 [game]\nmap = \"m001\"\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(mod_cfg.tfl_data_words, [0x1010_2020, 0x5555_6666]);
        let mod_desc = mod_cfg.description().unwrap();
        assert_eq!(
            mandrake_net::tfl::film_checksums(&mod_desc),
            [0x1010_2020, 0x5555_6666]
        );
        let name =
            crate::tfl_game::check_description_with_name(&tmp, base_cfg.tfl_data_words, &mod_desc)
                .unwrap();
        assert_eq!(name, b"mod map");
        let mut stock_desc = mod_desc.clone();
        stock_desc.parameters.version = 0;
        assert!(
            crate::tfl_game::check_description_with_name(
                &tmp,
                base_cfg.tfl_data_words,
                &stock_desc
            )
            .is_ok()
        );
        let mut unknown = mod_desc.clone();
        unknown.field_230 = 0x9999_8888;
        assert!(
            crate::tfl_game::check_description_with_name(&tmp, base_cfg.tfl_data_words, &unknown)
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_myth3_instance_offers_myth3_game_with_host_observer() {
        let c = Config::parse(
            "game_kind = \"myth3\"\ndata_dir = \"/data/myth3\"\nname = \"M3\"\n\
             [game]\ntime_limit_minutes = 2\n",
            Path::new("/etc/m3"),
        )
        .unwrap();
        assert_eq!(c.kind, GameKind::Myth3);
        let d = c.description().unwrap();
        assert_eq!(GameKind::of(&d), GameKind::Myth3);
        assert_eq!(&d.parameters.mesh, b"20ca");
        assert_eq!(d.parameters.time_limit, 3600);
        assert_ne!(
            d.parameters.options & M3_HOST_OBSERVER,
            0,
            "Myth III dedicated server must act as observer"
        );
        let alias = Config::parse(
            "game = \"myth3\"\ndata_dir = \"/data/myth3\"\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(alias.kind, GameKind::Myth3);
        assert_eq!(alias.name, "Myth III Server");
        assert!(
            Config::parse(
                "game_kind = \"myth3\"\ntfl_data_words = [1, 2]\ndata_dir = \"d\"\n",
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "game_kind = \"myth3\"\ngame = \"myth3\"\ndata_dir = \"d\"\n",
                Path::new("."),
            )
            .is_err()
        );
        let with_meta = Config::parse(
            "game_kind = \"myth3\"\ndata_dir = \"/data/myth3\"\nname = \"M3 Meta\"\n\
             [metaserver]\nhost = \"127.0.0.1:6321\"\nlogin = \"m3host\"\n\
             password = \"secret\"\nroom_id = 2\nadvertised_port = 3555\n\
             allow_private_proxy_connect = true\n",
            Path::new("."),
        )
        .unwrap();
        assert_eq!(with_meta.kind, GameKind::Myth3);
        let meta = with_meta.metaserver.as_ref().unwrap();
        assert_eq!(meta.host, "127.0.0.1");
        assert_eq!(meta.port, 6321);
        assert_eq!(meta.login, "m3host");
        assert_eq!(meta.password, "secret");
        assert_eq!(meta.room_id, 2);
        assert_eq!(meta.advertised_port, Some(3555));
        assert!(meta.allow_private_proxy_connect);
    }

    #[test]
    fn rooms_table_defaults_validation_and_limits() {
        let base = Path::new(".");
        let single = Config::parse("data_dir = \"d\"\n", base).unwrap();
        assert!(!single.rooms.enabled);
        assert_eq!(single.rooms.max_rooms, DEFAULT_MAX_ROOMS);
        assert_eq!(single.rooms.port_start, DEFAULT_ROOM_PORT_START);
        assert_eq!(single.rooms.port_end, DEFAULT_ROOM_PORT_END);
        assert_eq!(single.rooms.control_bind, DEFAULT_ROOMS_CONTROL_BIND);

        let multi = Config::parse(
            "data_dir = \"d\"\n[rooms]\nenabled = true\nmax_rooms = 4\nport_start = 4000\n\
             port_end = 4003\ncontrol_bind = \"127.0.0.1:4100\"\nidle_timeout_secs = 90\n\
             empty_reap_secs = 15\ncreate_rate_limit_per_ip = 3\npublic_host = \"play.example.com\"\n",
            base,
        )
        .unwrap();
        assert!(multi.rooms.enabled);
        assert_eq!(multi.rooms.max_rooms, 4);
        assert_eq!(multi.rooms.port_start, 4000);
        assert_eq!(multi.rooms.port_end, 4003);
        assert_eq!(multi.rooms.control_bind, "127.0.0.1:4100");
        assert_eq!(multi.rooms.idle_timeout_secs, 90);
        assert_eq!(multi.rooms.empty_reap_secs, 15);
        assert_eq!(multi.rooms.create_rate_limit_per_ip, 3);
        assert_eq!(multi.rooms.public_host.as_deref(), Some("play.example.com"));

        let clamped = Config::parse(
            "data_dir = \"d\"\n[rooms]\nenabled = true\nmax_rooms = 999\n\
             port_start = 5000\nport_end = 5100\n",
            base,
        )
        .unwrap();
        assert_eq!(clamped.rooms.max_rooms, MAX_ALLOWED_ROOMS);

        for bad in [
            "data_dir = \"d\"\n[rooms]\nenabled = true\nmax_rooms = 0\n",
            "data_dir = \"d\"\n[rooms]\nenabled = true\nmax_rooms = 4\nport_start = 4000\nport_end = 4001\n",
            "data_dir = \"d\"\n[rooms]\nenabled = true\nport_start = 4010\nport_end = 4000\n",
            "data_dir = \"d\"\n[rooms]\nenabled = true\ncontrol_bind = \"0.0.0.0:3452\"\n",
            "data_dir = \"d\"\n[rooms]\nenabled = true\npublic_host = \"https://bad/host\"\n",
            "data_dir = \"d\"\n[rooms]\nunknown = 1\n",
            "data_dir = \"d\"\n[rooms]\nenabled = true\n[metaserver]\nhost = \"127.0.0.1\"\nlogin = \"a\"\npassword = \"b\"\n",
        ] {
            assert!(Config::parse(bad, base).is_err(), "{bad}");
        }
    }

    #[test]
    fn plugins_table_parses_opt_in_and_rejects_stock_and_invalid_values() {
        let base = Path::new(".");
        let def = Config::parse("data_dir = \"d\"\n", base).unwrap();
        assert!(!def.plugins.allow_downloads);
        assert!(!def.plugins.allow_peer_uploads);
        assert_eq!(def.plugins.max_download_mb, DEFAULT_SERVER_MAX_DOWNLOAD_MB);
        assert!(def.plugins.offered_plugins.is_none());

        let enabled = Config::parse(
            "data_dir = \"d\"\n[plugins]\nallow_downloads = true\nallow_peer_uploads = true\nmax_download_mb = 128\noffered_plugins = [\"Desert Arena\"]\n",
            base,
        )
        .unwrap();
        assert!(enabled.plugins.allow_downloads);
        assert!(enabled.plugins.allow_peer_uploads);
        assert_eq!(enabled.plugins.max_download_mb, 128);
        assert_eq!(
            enabled.plugins.offered_plugins.as_deref(),
            Some(&["Desert Arena".to_owned()][..])
        );

        for bad in [
            "data_dir = \"d\"\n[plugins]\nallow_downloads = 1\n",
            "data_dir = \"d\"\n[plugins]\nmax_download_mb = 0\n",
            "data_dir = \"d\"\n[plugins]\noffered_plugins = [\"Patch 1.5\"]\n",
            "data_dir = \"d\"\n[plugins]\noffered_plugins = [\"../secret\"]\n",
            "data_dir = \"d\"\n[plugins]\nunknown = true\n",
        ] {
            assert!(Config::parse(bad, base).is_err(), "{bad}");
        }
    }

    #[test]
    fn effective_download_url_requires_allow_downloads_or_custom_external_url() {
        let base = Path::new(".");
        let default_off = Config::parse("data_dir = \"d\"\n", base).unwrap();
        assert_eq!(default_off.effective_download_url(), None);

        let explicit_default_off = Config::parse(
            "data_dir = \"d\"\ndownload_url = \"http://{host}:8080/plugins/\"\n",
            base,
        )
        .unwrap();
        assert_eq!(explicit_default_off.effective_download_url(), None);

        let self_public_host_off = Config::parse(
            "data_dir = \"d\"\ndownload_url = \"https://play.example.com/plugins/\"\n\
             [rooms]\nenabled = true\npublic_host = \"play.example.com\"\n",
            base,
        )
        .unwrap();
        assert_eq!(self_public_host_off.effective_download_url(), None);

        let default_on = Config::parse(
            "data_dir = \"d\"\n[plugins]\nallow_downloads = true\n",
            base,
        )
        .unwrap();
        assert_eq!(
            default_on.effective_download_url(),
            Some(DEFAULT_DOWNLOAD_URL)
        );

        let external_cdn = Config::parse(
            "data_dir = \"d\"\ndownload_url = \"https://cdn.example.com/myth-plugins/\"\n",
            base,
        )
        .unwrap();
        assert_eq!(
            external_cdn.effective_download_url(),
            Some("https://cdn.example.com/myth-plugins/")
        );
    }
}
