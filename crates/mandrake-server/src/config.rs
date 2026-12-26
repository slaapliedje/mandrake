use std::collections::BTreeSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail, ensure};
use mandrake_common::game_options::{
    CARRY_VETERANS, COOPERATIVE, HOST_OBSERVER, UNIT_TRADING, VETERANS,
};
use mandrake_net::game_description::{
    FLAG_PASSWORD, GameDescription, MAX_PLUGINS, Plugin, PluginList,
};
use mandrake_net::game_kind::GameKind;
use mandrake_net::m3::M3_HOST_OBSERVER;
use mandrake_net::metaserver::wire::DEFAULT_LOGIN_PORT;
use mandrake_net::tfl::{DataChecksums, TflWireMode};

pub const DEFAULT_PORT: u16 = 3453;
pub const DEFAULT_SERVER_NAME: &str = "Myth II Server";
pub const DEFAULT_MYTH2_MAP: [u8; 4] = *b"85gi";
pub const DEFAULT_MYTH2_GAME_TYPE: i16 = 0;
pub const DEFAULT_MYTH2_TIME_LIMIT_MINUTES: i32 = 10;
pub const DEFAULT_MYTH2_MAX_PLAYERS: i16 = 16;
pub const SERVER_TOML_NAME: &str = "server.toml";

const MISSING_MYTH2_DATA_HELP: &str = "\
could not find a complete Myth II 1.8.5 installation (tags/ and required 1.8.5 patches in plugins/).

To start mandrake-server:
  1. Place mandrake-server inside your Myth II folder (the folder containing tags/), or configure your Myth II folder in mandrake-launcher; OR
  2. Copy server.example.toml to server.toml, set data_dir to your Myth II folder, and run mandrake-server (or pass mandrake-server path/to/server.toml).";

#[derive(Debug, Clone)]
pub enum ResolvedConfig {
    LoadedFile { config: Config, path: PathBuf },
    AutoDiscovered(Config),
}

pub(crate) struct DiscoveryInputs<'a> {
    pub cwd: Option<&'a Path>,
    pub exe_dir: Option<&'a Path>,
    pub os_config_base: Option<&'a Path>,
    pub home_dir: Option<&'a Path>,
    pub env_myth2_data_dir: Option<&'a Path>,
}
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
const TICKS_A_SECOND: i32 = 30;
const TICKS_A_MINUTE: i32 = 1800;
const MAX_PLANNING_TIME_SECONDS: i64 = 600;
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
    pub bot_params: Option<PathBuf>,
    pub bot_policy: Option<PathBuf>,
    pub lobby_message: Option<String>,
    pub game: GameConfig,
    pub metaserver: Option<MetaserverHostConfig>,
    pub rooms: RoomsConfig,
    pub plugins: ServerPluginsConfig,
    /// Where a controlling program connects (`[control] bind`), on this machine only.
    pub control: Option<SocketAddr>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationEntry {
    pub map: [u8; 4],
    pub game_type: Option<i16>,
    pub time_limit_minutes: Option<i32>,
    pub plugins: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct GameConfig {
    pub description_file: Option<PathBuf>,
    pub map: Option<[u8; 4]>,
    pub plugins: Vec<String>,
    pub game_type: Option<i16>,
    pub time_limit_minutes: Option<i32>,
    pub planning_time_seconds: Option<i32>,
    pub difficulty: Option<i16>,
    pub max_players: Option<i16>,
    pub cooperative: Option<bool>,
    pub unit_trading: Option<bool>,
    pub veterans: Option<bool>,
    pub password: String,
    pub rotation: Vec<RotationEntry>,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("config {}", path.display()))?;
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Config::parse(&text, base).with_context(|| format!("config {}", path.display()))
    }

    pub fn is_complete_myth2_data_dir(dir: &Path) -> bool {
        let tags = dir.join("tags");
        let has_foundation = mandrake_tag::tag_files::FOUNDATION_FILES
            .iter()
            .chain(mandrake_tag::tag_files::INTERNATIONAL_FILES.iter())
            .any(|name| tags.join(name).is_file());
        has_foundation && mandrake_tag::tag_files::engine_tag_files(dir, &[]).complete()
    }

    pub fn default_myth2(data_dir: PathBuf, base_dir: &Path) -> Config {
        let os_cfg = mandrake_common::user_dirs::os_config_base();
        Self::default_myth2_with_os_config(data_dir, base_dir, os_cfg.as_deref())
    }

    pub(crate) fn default_myth2_with_os_config(
        data_dir: PathBuf,
        base_dir: &Path,
        os_config_base: Option<&Path>,
    ) -> Config {
        let (films_dir, work_dir) = if mandrake_common::user_dirs::dir_is_writable(base_dir) {
            (base_dir.join("films"), base_dir.join("work"))
        } else {
            let temp_root = std::env::temp_dir().join("mandrake-server");
            let films = os_config_base
                .filter(|cfg_base| {
                    cfg_base
                        .ancestors()
                        .find(|p| p.is_dir())
                        .is_some_and(mandrake_common::user_dirs::dir_is_writable)
                })
                .map(|cfg_base| {
                    cfg_base
                        .join(mandrake_common::user_dirs::APP_DIR)
                        .join("server")
                        .join("films")
                })
                .unwrap_or_else(|| temp_root.join("films"));
            (films, temp_root.join("work"))
        };

        Config {
            kind: GameKind::Myth2,
            tfl_wire: TflWireMode::Mandrake,
            tfl_plugin: None,
            tfl_data_words: DEFAULT_TFL_DATA_WORDS,
            tfl_data_words_explicit: false,
            data_dir,
            plugins_dir: None,
            port: DEFAULT_PORT,
            name: DEFAULT_SERVER_NAME.to_owned(),
            films_dir,
            work_dir,
            download_url: None,
            download_url_explicit: false,
            experimental_m3_maps: false,
            myth3_data: None,
            m3_maps_dir: base_dir.join(mandrake_m3_in_m2::M3_MAPS_SUBDIR),
            m3_assets_dir: base_dir.join(mandrake_m3_in_m2::M3_ASSETS_SUBDIR),
            bot_params: None,
            bot_policy: None,
            lobby_message: None,
            game: GameConfig {
                description_file: None,
                map: Some(DEFAULT_MYTH2_MAP),
                plugins: Vec::new(),
                game_type: Some(DEFAULT_MYTH2_GAME_TYPE),
                time_limit_minutes: Some(DEFAULT_MYTH2_TIME_LIMIT_MINUTES),
                planning_time_seconds: None,
                difficulty: None,
                max_players: Some(DEFAULT_MYTH2_MAX_PLAYERS),
                cooperative: None,
                unit_trading: None,
                veterans: None,
                password: String::new(),
                rotation: Vec::new(),
            },
            metaserver: None,
            control: None,
            rooms: RoomsConfig::default(),
            plugins: ServerPluginsConfig::default(),
        }
    }

    pub fn resolve_default() -> anyhow::Result<ResolvedConfig> {
        let cwd = std::env::current_dir().ok();
        let exe_dir = mandrake_common::data_dirs::portable_exe_dir();
        let os_config_base = mandrake_common::user_dirs::os_config_base();
        let home_dir = mandrake_common::user_dirs::home_dir();
        let env_myth2 = std::env::var_os("MYTH2_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let inputs = DiscoveryInputs {
            cwd: cwd.as_deref(),
            exe_dir: exe_dir.as_deref(),
            os_config_base: os_config_base.as_deref(),
            home_dir: home_dir.as_deref(),
            env_myth2_data_dir: env_myth2.as_deref(),
        };
        Self::resolve_default_with(&inputs, Self::is_complete_myth2_data_dir)
    }

    pub(crate) fn resolve_default_with(
        inputs: &DiscoveryInputs<'_>,
        is_valid_myth2_dir: impl Fn(&Path) -> bool,
    ) -> anyhow::Result<ResolvedConfig> {
        for dir in [inputs.cwd, inputs.exe_dir].into_iter().flatten() {
            let server_toml = dir.join(SERVER_TOML_NAME);
            if server_toml.is_file() {
                let config = Self::load(&server_toml)?;
                return Ok(ResolvedConfig::LoadedFile {
                    config,
                    path: server_toml,
                });
            }
        }

        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(env_dir) = inputs
            .env_myth2_data_dir
            .filter(|p| !p.as_os_str().is_empty())
        {
            candidates.push(env_dir.to_path_buf());
        }

        let conf_name = mandrake_common::user_dirs::DEFAULT_CONF_NAME;
        let mut conf_paths: Vec<PathBuf> = Vec::new();
        if let Some(cwd) = inputs.cwd {
            conf_paths.push(cwd.join(conf_name));
        }
        if let Some(exe_dir) = inputs.exe_dir {
            conf_paths.push(exe_dir.join(conf_name));
        }
        if let Some(os_base) = inputs.os_config_base {
            conf_paths.push(
                os_base
                    .join(mandrake_common::user_dirs::APP_DIR)
                    .join(conf_name),
            );
        }
        for conf_path in conf_paths {
            if let Ok(text) = std::fs::read_to_string(&conf_path) {
                let configured = mandrake_conf::toml_patch::read_game_paths(
                    &text,
                    conf_path.parent(),
                    inputs.home_dir,
                );
                if let Some(myth2_dir) = configured.myth2_data {
                    candidates.push(myth2_dir);
                }
            }
        }

        if let Some(exe_dir) = inputs.exe_dir {
            candidates.push(exe_dir.to_path_buf());
        }
        if let Some(cwd) = inputs.cwd {
            candidates.push(cwd.to_path_buf());
        }
        if let Some(exe_dir) = inputs.exe_dir {
            candidates.push(exe_dir.join("data"));
        }
        if let Some(cwd) = inputs.cwd {
            candidates.push(cwd.join("data"));
        }

        if let Some(data_dir) = candidates.into_iter().find(|dir| is_valid_myth2_dir(dir)) {
            let base_dir = inputs
                .exe_dir
                .or(inputs.cwd)
                .unwrap_or_else(|| Path::new("."));
            let config =
                Self::default_myth2_with_os_config(data_dir, base_dir, inputs.os_config_base);
            return Ok(ResolvedConfig::AutoDiscovered(config));
        }

        bail!("{MISSING_MYTH2_DATA_HELP}");
    }

    pub fn parse(text: &str, base: &Path) -> anyhow::Result<Config> {
        let doc = toml_edit::Document::parse(text.to_string()).map_err(|e| anyhow!("{e}"))?;
        let mut root = TableKeys::new(doc.as_table());
        let data_dir = string(root.get("data_dir"), "data_dir")?
            .map(|s| base.join(s))
            .ok_or_else(|| anyhow!("no data_dir"))?;
        let game_kind_raw = string(root.get("game_kind"), "game_kind")?;
        let game_item = root.get("game");
        let (kind, game, has_game_plugins) = match (game_kind_raw.as_deref(), game_item) {
            (Some(_), Some(item)) if item.is_str() => {
                bail!("game and game_kind cannot both be set as strings")
            }
            (None, Some(item)) if item.is_str() => {
                let raw = item.as_str().expect("checked is_str");
                (parse_game_kind(raw)?, GameConfig::default(), false)
            }
            (raw, item) => {
                let kind = match raw {
                    None => GameKind::Myth2,
                    Some(s) => parse_game_kind(s)?,
                };
                let (game, has_plugins) = match item {
                    None => (GameConfig::default(), false),
                    Some(item) => {
                        let t = item
                            .as_table_like()
                            .ok_or_else(|| anyhow!("[game] is not a table"))?;
                        GameConfig::parse(t, base)?
                    }
                };
                (kind, game, has_plugins)
            }
        };
        ensure!(
            kind == GameKind::Myth2
                || (!has_game_plugins && !game.rotation.iter().any(|r| r.plugins.is_some())),
            "[game] plugins is only supported for Myth II (game_kind = \"myth2\")"
        );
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
        let bot_params = string(root.get("bot_params"), "bot_params")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| base.join(s));
        let bot_policy = string(root.get("bot_policy"), "bot_policy")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| base.join(s));
        let lobby_message = string(root.get("lobby_message"), "lobby_message")?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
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
        let control = match root.get("control") {
            None => None,
            Some(item) => {
                let t = item
                    .as_table_like()
                    .ok_or_else(|| anyhow!("[control] is not a table"))?;
                let mut keys = TableKeys::new(t);
                let bind = string(keys.get("bind"), "[control] bind")?
                    .ok_or_else(|| anyhow!("[control] bind is required"))?;
                keys.finish("[control]")?;
                let addr: SocketAddr = bind
                    .parse()
                    .map_err(|e| anyhow!("[control] bind {bind:?}: {e}"))?;
                ensure!(
                    addr.ip().is_loopback(),
                    "[control] bind {bind:?}: must be loopback"
                );
                Some(addr)
            }
        };
        ensure!(
            control.is_none() || (kind == GameKind::Myth2 && !rooms.enabled),
            "[control] is only supported for a single Myth II server (not with [rooms])"
        );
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
            bot_params,
            bot_policy,
            lobby_message,
            plugins_dir,
            port,
            name,
            films_dir,
            work_dir,
            game,
            metaserver,
            rooms,
            plugins,
            control,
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

    pub fn effective_plugins_dir(&self) -> PathBuf {
        self.plugins_dir
            .clone()
            .unwrap_or_else(|| self.data_dir.join("plugins"))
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
        let first_rotation = g.rotation.first();
        let use_first_rotation =
            first_rotation.is_some_and(|first| g.map.is_none() || g.map == Some(first.map));
        let effective_map = g.map.or_else(|| first_rotation.map(|r| r.map));
        let effective_game_type = if use_first_rotation {
            first_rotation.and_then(|r| r.game_type).or(g.game_type)
        } else {
            g.game_type
        };
        let effective_time_limit = if use_first_rotation {
            first_rotation
                .and_then(|r| r.time_limit_minutes)
                .or(g.time_limit_minutes)
        } else {
            g.time_limit_minutes
        };
        let effective_plugins: Option<&[String]> = if use_first_rotation {
            first_rotation
                .and_then(|r| r.plugins.as_deref())
                .or_else(|| (!g.plugins.is_empty()).then_some(g.plugins.as_slice()))
        } else if !g.plugins.is_empty() {
            Some(g.plugins.as_slice())
        } else {
            None
        };
        if let Some(mesh) = effective_map {
            d.parameters.mesh = mesh;
            if g.description_file.is_none()
                && effective_plugins.is_none()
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
        if let Some(plugin_names) = effective_plugins {
            d.plugins = resolve_myth2_plugin_list(&self.effective_plugins_dir(), plugin_names)?;
            d.parameters.plugin_count = d.plugins.0.len() as u16;
        }
        if let Some(t) = effective_game_type {
            d.parameters.game_type = t;
        }
        if let Some(m) = effective_time_limit {
            d.parameters.time_limit = m
                .checked_mul(TICKS_A_MINUTE)
                .ok_or_else(|| anyhow!("[game] time_limit_minutes {m} overflows ticks"))?;
        }
        if let Some(s) = g.planning_time_seconds {
            d.parameters.planning_time = s * TICKS_A_SECOND;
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
        match g.unit_trading {
            Some(true) => d.parameters.options |= UNIT_TRADING,
            Some(false) => d.parameters.options &= !UNIT_TRADING,
            None => {}
        }
        match g.veterans {
            Some(true) => d.parameters.options |= VETERANS,
            Some(false) => d.parameters.options &= !(VETERANS | CARRY_VETERANS),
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
    fn parse(t: &dyn toml_edit::TableLike, base: &Path) -> anyhow::Result<(GameConfig, bool)> {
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
        let (plugins, has_plugins) = match keys.get("plugins") {
            None => (Vec::new(), false),
            Some(item) => (parse_game_plugins(item, "[game] plugins")?, true),
        };
        let cooperative = match keys.get("cooperative") {
            None => None,
            Some(i) => Some(
                i.as_bool()
                    .ok_or_else(|| anyhow!("[game] cooperative: not true or false"))?,
            ),
        };
        let unit_trading = match keys.get("unit_trading") {
            None => None,
            Some(i) => Some(
                i.as_bool()
                    .ok_or_else(|| anyhow!("[game] unit_trading: not true or false"))?,
            ),
        };
        let veterans = match keys.get("veterans") {
            None => None,
            Some(i) => Some(
                i.as_bool()
                    .ok_or_else(|| anyhow!("[game] veterans: not true or false"))?,
            ),
        };
        let description_file =
            string(keys.get("description_file"), "description_file")?.map(|s| base.join(s));
        let game_type = short(&mut keys, "game_type")?;
        let time_limit_minutes = integer(keys.get("time_limit_minutes"), "time_limit_minutes")?
            .map(|v| i32::try_from(v).map_err(|_| anyhow!("time_limit_minutes {v}")))
            .transpose()?;
        let planning_time_seconds =
            match integer(keys.get("planning_time_seconds"), "planning_time_seconds")? {
                None => None,
                Some(v) => {
                    ensure!(
                        (0..=MAX_PLANNING_TIME_SECONDS).contains(&v),
                        "[game] planning_time_seconds {v}: must be 0..={MAX_PLANNING_TIME_SECONDS}"
                    );
                    Some(v as i32)
                }
            };
        let difficulty = short(&mut keys, "difficulty")?;
        let max_players = short(&mut keys, "max_players")?;
        let password = string(keys.get("password"), "password")?.unwrap_or_default();
        let rotation = match keys.get("rotation") {
            None => Vec::new(),
            Some(item) => {
                if let Some(tables) = item.as_array_of_tables() {
                    let mut entries = Vec::with_capacity(tables.len());
                    for table in tables.iter() {
                        entries.push(RotationEntry::parse(table)?);
                    }
                    entries
                } else if let Some(arr) = item.as_array() {
                    let mut entries = Vec::with_capacity(arr.len());
                    for v in arr.iter() {
                        let t = v
                            .as_inline_table()
                            .ok_or_else(|| anyhow!("[[game.rotation]]: entry is not a table"))?;
                        entries.push(RotationEntry::parse(t)?);
                    }
                    entries
                } else {
                    bail!("[[game.rotation]]: must be an array of tables");
                }
            }
        };
        keys.finish("[game]")?;
        Ok((
            GameConfig {
                description_file,
                map,
                plugins,
                game_type,
                time_limit_minutes,
                planning_time_seconds,
                difficulty,
                max_players,
                cooperative,
                unit_trading,
                veterans,
                password,
                rotation,
            },
            has_plugins,
        ))
    }
}

impl RotationEntry {
    fn parse(t: &dyn toml_edit::TableLike) -> anyhow::Result<RotationEntry> {
        let mut keys = TableKeys::new(t);
        let map_str = string(keys.get("map"), "[game.rotation] map")?
            .ok_or_else(|| anyhow!("[game.rotation] map is required"))?;
        let b = map_str.as_bytes();
        ensure!(
            b.len() == 4
                && map_str.is_ascii()
                && !b
                    .iter()
                    .any(|c| c.is_ascii_control() || c.is_ascii_whitespace()),
            "[game.rotation] map {map_str:?}: a mesh tag is four ASCII characters"
        );
        let map = [b[0], b[1], b[2], b[3]];
        let game_type = match integer(keys.get("game_type"), "[game.rotation] game_type")? {
            None => None,
            Some(v) => {
                ensure!(
                    (0..=15).contains(&v),
                    "[game.rotation] game_type {v}: must be 0..=15"
                );
                Some(v as i16)
            }
        };
        let time_limit_minutes = match integer(
            keys.get("time_limit_minutes"),
            "[game.rotation] time_limit_minutes",
        )? {
            None => None,
            Some(v) => {
                ensure!(
                    (1..=240).contains(&v),
                    "[game.rotation] time_limit_minutes {v}: must be 1..=240"
                );
                Some(v as i32)
            }
        };
        let plugins = match keys.get("plugins") {
            None => None,
            Some(item) => Some(parse_game_plugins(item, "[game.rotation] plugins")?),
        };
        keys.finish("[game.rotation]")?;
        Ok(RotationEntry {
            map,
            game_type,
            time_limit_minutes,
            plugins,
        })
    }
}

fn parse_game_plugins(item: &toml_edit::Item, key: &str) -> anyhow::Result<Vec<String>> {
    let arr = item
        .as_array()
        .ok_or_else(|| anyhow!("{key}: must be an array of plugin names"))?;
    ensure!(
        arr.len() < MAX_PLUGINS,
        "{key}: at most {} plugins",
        MAX_PLUGINS - 1
    );
    let mut names = Vec::with_capacity(arr.len());
    for v in arr.iter() {
        let raw = v
            .as_str()
            .ok_or_else(|| anyhow!("{key}: plugin name is not a string"))?;
        ensure!(!raw.trim().is_empty(), "{key}: plugin name cannot be empty");
        ensure!(
            !raw.bytes().any(|b| b < 0x20 || b == 0x7f),
            "{key} {raw:?}: contains control characters"
        );
        names.push(raw.to_owned());
    }
    Ok(names)
}

struct InstalledMyth2Plugin {
    plugin_name: String,
    file_name: String,
    file_stem: String,
    header_name: String,
    checksum: u32,
    url: Vec<u8>,
}

fn scan_installed_myth2_plugins(plugins_dir: &Path) -> anyhow::Result<Vec<InstalledMyth2Plugin>> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(plugins_dir)
        .with_context(|| format!("plugins directory {}", plugins_dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        let Some(plugin_name) = mandrake_tag::tag_files::plugin_name(&path) else {
            continue;
        };
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let Ok(archive) = mandrake_tag::TagArchive::from_reader(Box::new(file)) else {
            continue;
        };
        let header = archive.header();
        if header.r#type != mandrake_tag::tag_files::TYPE_PLUGIN {
            continue;
        }
        if header.signature != mandrake_tag::SBMonoHeader::SIG_DNG2
            && header.signature != mandrake_tag::SBMonoHeader::SIG_MTH2
        {
            continue;
        }
        let checksum = u32::from_be_bytes(header.checksum);
        if checksum == u32::MAX {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let file_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        let header_name = header.name_as_str().trim().to_owned();
        let url = mandrake_net::player_data::until_nul(&header.description).to_vec();
        out.push(InstalledMyth2Plugin {
            plugin_name,
            file_name,
            file_stem,
            header_name,
            checksum,
            url,
        });
    }
    Ok(out)
}

pub fn resolve_myth2_plugin_list(
    plugins_dir: &Path,
    names: &[String],
) -> anyhow::Result<PluginList> {
    if names.is_empty() {
        return Ok(mandrake_session::net::plugins_for_map(&[]));
    }
    ensure!(
        names.len() < MAX_PLUGINS,
        "[game] plugins: at most {} plugins",
        MAX_PLUGINS - 1
    );
    let installed = scan_installed_myth2_plugins(plugins_dir)?;
    let mut resolved = Vec::with_capacity(names.len());
    for spec in names {
        let found = installed
            .iter()
            .find(|p| {
                p.plugin_name.eq_ignore_ascii_case(spec) || p.file_name.eq_ignore_ascii_case(spec)
            })
            .or_else(|| {
                installed
                    .iter()
                    .find(|p| !p.header_name.is_empty() && p.header_name.eq_ignore_ascii_case(spec))
            })
            .or_else(|| {
                installed
                    .iter()
                    .find(|p| !p.file_stem.is_empty() && p.file_stem.eq_ignore_ascii_case(spec))
            })
            .ok_or_else(|| anyhow!("plugin {spec:?}: not found in {}", plugins_dir.display()))?;
        resolved.push(Plugin {
            checksum: found.checksum,
            name: mandrake_rec::mac_roman::encode(&found.plugin_name),
            url: found.url.clone(),
        });
    }
    let list = mandrake_session::net::plugins_for_map(&resolved);
    ensure!(
        PluginList::read(&list.to_bytes()).ok().as_ref() == Some(&list),
        "[game] plugins: plugin list does not fit in a game description"
    );
    Ok(list)
}

pub(crate) fn find_tfl_plugin(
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
    fn control_is_for_this_machine_and_a_single_myth2_server() {
        let parse =
            |rest: &str| Config::parse(&format!("data_dir = \"d\"\n{rest}"), Path::new("/"));
        let c = parse("[control]\nbind = \"127.0.0.1:4000\"\n").unwrap();
        assert_eq!(c.control, Some("127.0.0.1:4000".parse().unwrap()));
        assert_eq!(parse("").unwrap().control, None);
        assert!(parse("[control]\n").is_err());
        assert!(parse("[control]\nbind = \"0.0.0.0:4000\"\n").is_err());
        assert!(parse("[control]\nbind = \"127.0.0.1:4000\"\n[rooms]\nenabled = true\n").is_err());
    }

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

    fn create_synthetic_myth2_install(dir: &Path) {
        use mandrake_tag::SBMonoHeader;
        use mandrake_tag::tag_files::{REQUIRED_PATCHES, TYPE_PATCH};

        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::write(dir.join("tags").join("small install"), b"synthetic").unwrap();
        let versions = [2u16, 3, 4, 5, 8];
        for (name, version) in REQUIRED_PATCHES.iter().zip(versions) {
            let mut header = vec![0u8; SBMonoHeader::SIZE];
            header[0..2].copy_from_slice(&TYPE_PATCH.to_be_bytes());
            header[2..4].copy_from_slice(&version.to_be_bytes());
            header[124..128].copy_from_slice(b"mth2");
            std::fs::write(dir.join("plugins").join(name), header).unwrap();
        }
    }

    fn fresh_config_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mandrake_server_cfg_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shipped_server_example_toml_parses_cleanly() {
        let cfg = Config::parse(include_str!("../server.example.toml"), Path::new(".")).unwrap();
        assert_eq!(cfg.kind, GameKind::Myth2);
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(cfg.name, DEFAULT_SERVER_NAME);
        assert_eq!(cfg.game.map, Some(DEFAULT_MYTH2_MAP));
        assert_eq!(cfg.game.game_type, Some(DEFAULT_MYTH2_GAME_TYPE));
        assert_eq!(
            cfg.game.time_limit_minutes,
            Some(DEFAULT_MYTH2_TIME_LIMIT_MINUTES)
        );
        assert_eq!(cfg.game.max_players, Some(DEFAULT_MYTH2_MAX_PLAYERS));
        assert_eq!(cfg.game.cooperative, Some(false));
        assert!(cfg.game.password.is_empty());
        assert!(!cfg.plugins.allow_downloads);
        assert!(!cfg.plugins.allow_peer_uploads);
        assert_eq!(cfg.effective_download_url(), None);
        let desc = cfg.description().unwrap();
        assert_eq!(&desc.parameters.mesh, b"85gi");
        assert_ne!(desc.parameters.options & HOST_OBSERVER, 0);
    }

    #[test]
    fn is_complete_myth2_data_dir_requires_foundation_and_patches() {
        let tmp = fresh_config_test_dir("complete_m2");
        assert!(!Config::is_complete_myth2_data_dir(&tmp));

        create_synthetic_myth2_install(&tmp);
        assert!(Config::is_complete_myth2_data_dir(&tmp));

        std::fs::remove_file(tmp.join("plugins").join("Patch 1.4")).unwrap();
        assert!(!Config::is_complete_myth2_data_dir(&tmp));

        create_synthetic_myth2_install(&tmp);
        std::fs::remove_file(tmp.join("tags").join("small install")).unwrap();
        assert!(!Config::is_complete_myth2_data_dir(&tmp));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn default_myth2_config_has_expected_fields_and_readonly_fallback() {
        let tmp = fresh_config_test_dir("default_m2");
        let data_dir = tmp.join("myth2_data");
        let writable_base = tmp.join("portable");
        std::fs::create_dir_all(&writable_base).unwrap();

        let cfg = Config::default_myth2(data_dir.clone(), &writable_base);
        assert_eq!(cfg.kind, GameKind::Myth2);
        assert_eq!(cfg.data_dir, data_dir);
        assert_eq!(cfg.plugins_dir, None);
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(cfg.name, DEFAULT_SERVER_NAME);
        assert_eq!(cfg.download_url, None);
        assert!(cfg.effective_download_url().is_none());
        assert_eq!(cfg.game.map, Some(*b"85gi"));
        assert_eq!(cfg.game.game_type, Some(0));
        assert_eq!(cfg.game.time_limit_minutes, Some(10));
        assert_eq!(cfg.game.max_players, Some(16));
        assert_eq!(cfg.films_dir, writable_base.join("films"));
        assert_eq!(cfg.work_dir, writable_base.join("work"));
        let desc = cfg.description().unwrap();
        assert_eq!(&desc.parameters.mesh, b"85gi");
        assert_eq!(desc.parameters.game_type, 0);
        assert_eq!(desc.parameters.time_limit, 18000);
        assert_eq!(desc.parameters.max_players, 16);

        let missing_readonly_base = tmp.join("nonexistent_readonly_base");
        let os_cfg_base = tmp.join("os_config");
        std::fs::create_dir_all(&os_cfg_base).unwrap();
        let fallback_cfg = Config::default_myth2_with_os_config(
            data_dir,
            &missing_readonly_base,
            Some(&os_cfg_base),
        );
        assert_eq!(
            fallback_cfg.films_dir,
            os_cfg_base.join("mandrake").join("server").join("films")
        );
        assert_eq!(
            fallback_cfg.work_dir,
            std::env::temp_dir().join("mandrake-server").join("work")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn implicit_server_toml_prefers_cwd_over_portable_exe_dir() {
        let tmp = fresh_config_test_dir("implicit_toml");
        let cwd = tmp.join("cwd");
        let exe_dir = tmp.join("exe");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();

        std::fs::write(
            exe_dir.join("server.toml"),
            "data_dir = \"exe_data\"\nname = \"Exe Server\"\n[game]\nmap = \"85gi\"\n",
        )
        .unwrap();

        let inputs = DiscoveryInputs {
            cwd: Some(&cwd),
            exe_dir: Some(&exe_dir),
            os_config_base: None,
            home_dir: None,
            env_myth2_data_dir: None,
        };

        match Config::resolve_default_with(&inputs, Config::is_complete_myth2_data_dir).unwrap() {
            ResolvedConfig::LoadedFile { config, path } => {
                assert_eq!(path, exe_dir.join("server.toml"));
                assert_eq!(config.name, "Exe Server");
                assert_eq!(config.data_dir, exe_dir.join("exe_data"));
            }
            other => panic!("expected LoadedFile from exe_dir, got {other:?}"),
        }

        std::fs::write(
            cwd.join("server.toml"),
            "data_dir = \"cwd_data\"\nname = \"Cwd Server\"\n[game]\nmap = \"85gi\"\n",
        )
        .unwrap();

        match Config::resolve_default_with(&inputs, Config::is_complete_myth2_data_dir).unwrap() {
            ResolvedConfig::LoadedFile { config, path } => {
                assert_eq!(path, cwd.join("server.toml"));
                assert_eq!(config.name, "Cwd Server");
                assert_eq!(config.data_dir, cwd.join("cwd_data"));
            }
            other => panic!("expected LoadedFile from cwd, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn myth2_data_discovery_follows_priority_order_and_reports_actionable_error() {
        let tmp = fresh_config_test_dir("discovery_order");
        let env_m2 = tmp.join("01_env");
        let conf_cwd_m2 = tmp.join("02_conf_cwd");
        let conf_exe_m2 = tmp.join("03_conf_exe");
        let conf_os_m2 = tmp.join("04_conf_os");
        let exe_dir = tmp.join("05_exe");
        let cwd = tmp.join("06_cwd");
        let os_cfg = tmp.join("os_cfg");
        let home = tmp.join("user_home");

        for d in [
            &env_m2,
            &conf_cwd_m2,
            &conf_exe_m2,
            &conf_os_m2,
            &exe_dir,
            &cwd,
            &exe_dir.join("data"),
            &cwd.join("data"),
        ] {
            create_synthetic_myth2_install(d);
        }
        std::fs::create_dir_all(os_cfg.join("mandrake")).unwrap();
        std::fs::create_dir_all(&home).unwrap();

        std::fs::write(
            cwd.join("mandrake.toml"),
            format!("[game]\nmyth2_data = {:?}\n", conf_cwd_m2.to_str().unwrap()),
        )
        .unwrap();
        std::fs::write(
            exe_dir.join("mandrake.toml"),
            format!("[game]\nmyth2_data = {:?}\n", conf_exe_m2.to_str().unwrap()),
        )
        .unwrap();
        std::fs::write(
            os_cfg.join("mandrake").join("mandrake.toml"),
            format!("[game]\nmyth2_data = {:?}\n", conf_os_m2.to_str().unwrap()),
        )
        .unwrap();

        let resolve = |env_override: Option<&Path>| -> PathBuf {
            let inputs = DiscoveryInputs {
                cwd: Some(&cwd),
                exe_dir: Some(&exe_dir),
                os_config_base: Some(&os_cfg),
                home_dir: Some(&home),
                env_myth2_data_dir: env_override,
            };
            match Config::resolve_default_with(&inputs, Config::is_complete_myth2_data_dir).unwrap()
            {
                ResolvedConfig::AutoDiscovered(cfg) => cfg.data_dir,
                other => panic!("expected AutoDiscovered, got {other:?}"),
            }
        };

        assert_eq!(resolve(Some(&env_m2)), env_m2);

        assert_eq!(resolve(None), conf_cwd_m2);
        std::fs::remove_dir_all(&conf_cwd_m2).unwrap();

        assert_eq!(resolve(None), conf_exe_m2);
        std::fs::remove_dir_all(&conf_exe_m2).unwrap();

        assert_eq!(resolve(None), conf_os_m2);
        std::fs::remove_dir_all(&conf_os_m2).unwrap();

        assert_eq!(resolve(None), exe_dir);
        std::fs::remove_dir_all(exe_dir.join("tags")).unwrap();

        assert_eq!(resolve(None), cwd);
        std::fs::remove_dir_all(cwd.join("tags")).unwrap();

        assert_eq!(resolve(None), exe_dir.join("data"));
        std::fs::remove_dir_all(exe_dir.join("data")).unwrap();

        assert_eq!(resolve(None), cwd.join("data"));
        std::fs::remove_dir_all(cwd.join("data")).unwrap();

        let empty_inputs = DiscoveryInputs {
            cwd: Some(&cwd),
            exe_dir: Some(&exe_dir),
            os_config_base: Some(&os_cfg),
            home_dir: Some(&home),
            env_myth2_data_dir: None,
        };
        let err = Config::resolve_default_with(&empty_inputs, Config::is_complete_myth2_data_dir)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Myth II folder"), "{err}");
        assert!(err.contains("mandrake-launcher"), "{err}");
        assert!(err.contains("server.example.toml"), "{err}");
        assert!(err.contains("server.toml"), "{err}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bot_params_and_bot_policy_parse_relative_to_config_dir() {
        let base = Path::new("/srv/myth2-cfg");
        let cfg = Config::parse(
            "data_dir = \"/data/myth2\"\nbot_params = \"bots/custom.bot.toml\"\nbot_policy = \"bots/custom.policy.toml\"\n",
            base,
        )
        .unwrap();
        assert_eq!(
            cfg.bot_params,
            Some(PathBuf::from("/srv/myth2-cfg/bots/custom.bot.toml"))
        );
        assert_eq!(
            cfg.bot_policy,
            Some(PathBuf::from("/srv/myth2-cfg/bots/custom.policy.toml"))
        );

        let blank = Config::parse(
            "data_dir = \"/data/myth2\"\nbot_params = \"  \"\nbot_policy = \"\"\n",
            base,
        )
        .unwrap();
        assert_eq!(blank.bot_params, None);
        assert_eq!(blank.bot_policy, None);
    }

    #[test]
    fn game_veterans_option_controls_veterans_bits() {
        let base = Path::new(".");

        for (kind_line, map_line) in [
            ("game_kind = \"myth2\"", "map = \"85gi\""),
            ("game_kind = \"tfl\"", ""),
            ("game_kind = \"myth3\"", ""),
        ] {
            let omitted = Config::parse(
                &format!("{kind_line}\ndata_dir = \"d\"\n[game]\n{map_line}\n"),
                base,
            )
            .unwrap();
            assert_eq!(omitted.game.veterans, None);
            let omitted_desc = omitted.description().unwrap();
            let expected_default = match omitted.kind {
                GameKind::Myth2 => {
                    mandrake_session::net::host_description(
                        &mandrake_session::Text(omitted.name.as_bytes().to_vec()),
                        &mandrake_session::Text::default(),
                        0,
                    )
                    .parameters
                    .options
                }
                GameKind::Tfl => {
                    mandrake_session::net::tfl_host_description(
                        &mandrake_session::Text(omitted.name.as_bytes().to_vec()),
                        &mandrake_session::Text::default(),
                        omitted.tfl_data_words,
                    )
                    .parameters
                    .options
                }
                GameKind::Myth3 => {
                    mandrake_session::net::m3_host_description(
                        &mandrake_session::Text(omitted.name.as_bytes().to_vec()),
                        &mandrake_session::Text::default(),
                        0,
                        None,
                        PluginList::default(),
                    )
                    .parameters
                    .options
                }
            };
            assert_eq!(
                omitted_desc.parameters.options & (VETERANS | CARRY_VETERANS),
                expected_default & (VETERANS | CARRY_VETERANS),
                "omitted veterans must preserve default for {:?}",
                omitted.kind
            );

            let disabled = Config::parse(
                &format!("{kind_line}\ndata_dir = \"d\"\n[game]\n{map_line}\nveterans = false\n"),
                base,
            )
            .unwrap();
            assert_eq!(disabled.game.veterans, Some(false));
            let disabled_desc = disabled.description().unwrap();
            assert_eq!(
                disabled_desc.parameters.options & (VETERANS | CARRY_VETERANS),
                0,
                "veterans = false must clear VETERANS and CARRY_VETERANS for {:?}",
                disabled.kind
            );

            let enabled = Config::parse(
                &format!("{kind_line}\ndata_dir = \"d\"\n[game]\n{map_line}\nveterans = true\n"),
                base,
            )
            .unwrap();
            assert_eq!(enabled.game.veterans, Some(true));
            let enabled_desc = enabled.description().unwrap();
            assert_ne!(
                enabled_desc.parameters.options & VETERANS,
                0,
                "veterans = true must set VETERANS for {:?}",
                enabled.kind
            );
        }

        assert!(
            Config::parse(
                "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nveterans = \"yes\"\n",
                base,
            )
            .is_err()
        );
    }

    #[test]
    fn unit_trading_planning_time_and_lobby_message_parse_and_apply() {
        let base = Path::new(".");

        let default_cfg =
            Config::parse("data_dir = \"d\"\n[game]\nmap = \"85gi\"\n", base).unwrap();
        assert_eq!(default_cfg.lobby_message, None);
        assert_eq!(default_cfg.game.unit_trading, None);
        assert_eq!(default_cfg.game.planning_time_seconds, None);

        let blank_msg = Config::parse(
            "data_dir = \"d\"\nlobby_message = \"   \"\n[game]\nmap = \"85gi\"\n",
            base,
        )
        .unwrap();
        assert_eq!(blank_msg.lobby_message, None);

        let enabled = Config::parse(
            "data_dir = \"d\"\nlobby_message = \"  Mandrake client: https://example.com  \"\n\
             [game]\nmap = \"85gi\"\nunit_trading = true\nplanning_time_seconds = 45\n",
            base,
        )
        .unwrap();
        assert_eq!(
            enabled.lobby_message.as_deref(),
            Some("Mandrake client: https://example.com")
        );
        assert_eq!(enabled.game.unit_trading, Some(true));
        assert_eq!(enabled.game.planning_time_seconds, Some(45));
        let d_enabled = enabled.description().unwrap();
        assert_ne!(d_enabled.parameters.options & UNIT_TRADING, 0);
        assert_eq!(d_enabled.parameters.planning_time, 45 * 30);

        let disabled = Config::parse(
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nunit_trading = false\nplanning_time_seconds = 0\n",
            base,
        )
        .unwrap();
        let d_disabled = disabled.description().unwrap();
        assert_eq!(d_disabled.parameters.options & UNIT_TRADING, 0);
        assert_eq!(d_disabled.parameters.planning_time, 0);

        assert!(
            Config::parse(
                "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nunit_trading = \"yes\"\n",
                base,
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplanning_time_seconds = -1\n",
                base,
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplanning_time_seconds = 601\n",
                base,
            )
            .is_err()
        );
        assert!(
            Config::parse(
                "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplanning_time_seconds = \"30\"\n",
                base,
            )
            .is_err()
        );
        assert!(Config::parse("data_dir = \"d\"\nlobby_message = 42\n", base).is_err());
    }

    #[test]
    fn game_rotation_parses_valid_entries_and_rejects_invalid_ones() {
        let base = Path::new(".");

        let cfg = Config::parse(
            "data_dir = \"d\"\n\
             [game]\n\
             game_type = 0\n\
             time_limit_minutes = 10\n\
             [[game.rotation]]\n\
             map = \"85gi\"\n\
             game_type = 2\n\
             time_limit_minutes = 15\n\
             [[game.rotation]]\n\
             map = \"10ph\"\n",
            base,
        )
        .unwrap();
        assert_eq!(
            cfg.game.rotation,
            vec![
                RotationEntry {
                    map: *b"85gi",
                    game_type: Some(2),
                    time_limit_minutes: Some(15),
                    plugins: None,
                },
                RotationEntry {
                    map: *b"10ph",
                    game_type: None,
                    time_limit_minutes: None,
                    plugins: None,
                },
            ]
        );
        let desc = cfg.description().unwrap();
        assert_eq!(&desc.parameters.mesh, b"85gi");
        assert_eq!(desc.parameters.game_type, 2);
        assert_eq!(desc.parameters.time_limit, 15 * 1800);

        let fallback = Config::parse(
            "data_dir = \"d\"\n\
             [game]\n\
             game_type = 9\n\
             time_limit_minutes = 12\n\
             [[game.rotation]]\n\
             map = \"50gu\"\n",
            base,
        )
        .unwrap();
        let fallback_desc = fallback.description().unwrap();
        assert_eq!(&fallback_desc.parameters.mesh, b"50gu");
        assert_eq!(fallback_desc.parameters.game_type, 9);
        assert_eq!(fallback_desc.parameters.time_limit, 12 * 1800);

        let explicit_map = Config::parse(
            "data_dir = \"d\"\n\
             [game]\n\
             map = \"87lb\"\n\
             game_type = 0\n\
             time_limit_minutes = 8\n\
             [[game.rotation]]\n\
             map = \"85gi\"\n\
             game_type = 2\n\
             time_limit_minutes = 15\n",
            base,
        )
        .unwrap();
        let explicit_desc = explicit_map.description().unwrap();
        assert_eq!(&explicit_desc.parameters.mesh, b"87lb");
        assert_eq!(explicit_desc.parameters.game_type, 0);
        assert_eq!(explicit_desc.parameters.time_limit, 8 * 1800);

        for bad in [
            "data_dir = \"d\"\n[game]\nrotation = 123\n",
            "data_dir = \"d\"\n[[game.rotation]]\ngame_type = 0\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"abc\"\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"abcde\"\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85 g\"\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85g\u{00e9}\"\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\ngame_type = -1\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\ngame_type = 16\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\ntime_limit_minutes = 0\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\ntime_limit_minutes = 241\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\nunknown = 1\n",
        ] {
            assert!(Config::parse(bad, base).is_err(), "{bad}");
        }
    }

    fn write_synthetic_myth2_plugin(
        path: &Path,
        header_name: &str,
        url: &str,
        checksum: u32,
        file_type: i16,
    ) {
        use mandrake_tag::header::{SBMonoHeader, encode_c_string};
        let header = SBMonoHeader {
            r#type: file_type,
            version: 1,
            name: encode_c_string(header_name),
            description: encode_c_string(url),
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: checksum.to_be_bytes(),
            flags: 1,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let mut out = Vec::new();
        header.write(&mut out).unwrap();
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn game_plugins_and_rotation_plugins_parse_and_validate() {
        let base = Path::new(".");

        let cfg = Config::parse(
            "data_dir = \"d\"\n\
             [game]\n\
             plugins = [\"WWII Heroes 1.5\", \"WWII: Recon Deluxe\"]\n\
             [[game.rotation]]\n\
             map = \"85gi\"\n\
             [[game.rotation]]\n\
             map = \"10ph\"\n\
             plugins = [\"Other Mod\"]\n\
             [[game.rotation]]\n\
             map = \"50gu\"\n\
             plugins = []\n",
            base,
        )
        .unwrap();
        assert_eq!(
            cfg.game.plugins,
            vec![
                "WWII Heroes 1.5".to_owned(),
                "WWII: Recon Deluxe".to_owned()
            ]
        );
        assert_eq!(cfg.game.rotation[0].plugins, None);
        assert_eq!(
            cfg.game.rotation[1].plugins,
            Some(vec!["Other Mod".to_owned()])
        );
        assert_eq!(cfg.game.rotation[2].plugins, Some(Vec::new()));

        let too_many: Vec<String> = (0..MAX_PLUGINS).map(|i| format!("\"P{i}\"")).collect();
        let too_many_toml = format!(
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = [{}]\n",
            too_many.join(", ")
        );
        for bad in [
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = \"ModA\"\n",
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = [123]\n",
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = [\"\"]\n",
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = [\"   \"]\n",
            "data_dir = \"d\"\n[game]\nmap = \"85gi\"\nplugins = [\"Bad\\nName\"]\n",
            too_many_toml.as_str(),
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\nplugins = \"ModA\"\n",
            "data_dir = \"d\"\n[[game.rotation]]\nmap = \"85gi\"\nplugins = [\"\"]\n",
            "game_kind = \"tfl\"\ndata_dir = \"d\"\n[game]\nplugins = [\"ModA\"]\n",
            "game_kind = \"myth3\"\ndata_dir = \"d\"\n[game]\nplugins = []\n",
            "game_kind = \"tfl\"\ndata_dir = \"d\"\n[[game.rotation]]\nmap = \"58cm\"\nplugins = []\n",
        ] {
            assert!(Config::parse(bad, base).is_err(), "{bad}");
        }
    }

    #[test]
    fn game_plugins_resolve_checksums_and_fail_cleanly_when_missing() {
        use mandrake_tag::tag_files::{TYPE_PATCH, TYPE_PLUGIN};

        let tmp = fresh_config_test_dir("game_plugins");
        let plugins_dir = tmp.join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();

        write_synthetic_myth2_plugin(
            &plugins_dir.join("WWII Heroes 1.5"),
            "WWII Heroes Internal",
            "http://example.com/ww2",
            0x1234_5678,
            TYPE_PLUGIN,
        );
        write_synthetic_myth2_plugin(
            &plugins_dir.join("recon_deluxe.tag"),
            "WWII: Recon Deluxe",
            "http://example.com/recon",
            0x9abc_def0,
            TYPE_PLUGIN,
        );
        write_synthetic_myth2_plugin(
            &plugins_dir.join("Patch 1.5"),
            "Patch 1.5",
            "",
            0xdead_beef,
            TYPE_PATCH,
        );

        let cfg = Config::parse(
            &format!(
                "data_dir = {:?}\n\
                 [game]\n\
                 map = \"85gi\"\n\
                 plugins = [\"wwii heroes 1.5\", \"WWII: Recon Deluxe\"]\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        let desc = cfg.description().unwrap();
        assert_eq!(desc.parameters.plugin_count as usize, desc.plugins.0.len());
        let mut active = desc.plugins.clone();
        active.remove_gameplay_versions();
        assert_eq!(active.0.len(), 2);
        assert_eq!(active.0[0].name, b"WWII Heroes 1.5");
        assert_eq!(active.0[0].checksum, 0x1234_5678);
        assert_eq!(active.0[0].url, b"http://example.com/ww2");
        assert_eq!(active.0[1].name, b"recon_deluxe.tag");
        assert_eq!(active.0[1].checksum, 0x9abc_def0);
        assert_eq!(active.0[1].url, b"http://example.com/recon");

        let by_stem = Config::parse(
            &format!(
                "data_dir = {:?}\n\
                 [game]\n\
                 map = \"85gi\"\n\
                 plugins = [\"recon_deluxe\"]\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        let mut stem_active = by_stem.description().unwrap().plugins;
        stem_active.remove_gameplay_versions();
        assert_eq!(stem_active.0.len(), 1);
        assert_eq!(stem_active.0[0].name, b"recon_deluxe.tag");
        assert_eq!(stem_active.0[0].checksum, 0x9abc_def0);

        let first_rot_vanilla = Config::parse(
            &format!(
                "data_dir = {:?}\n\
                 [game]\n\
                 plugins = [\"WWII Heroes 1.5\"]\n\
                 [[game.rotation]]\n\
                 map = \"85gi\"\n\
                 plugins = []\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        let mut vanilla_active = first_rot_vanilla.description().unwrap().plugins;
        vanilla_active.remove_gameplay_versions();
        assert!(vanilla_active.0.is_empty());

        let missing = Config::parse(
            &format!(
                "data_dir = {:?}\n\
                 [game]\n\
                 map = \"85gi\"\n\
                 plugins = [\"Does Not Exist\"]\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        let err = missing.description().unwrap_err().to_string();
        assert!(err.contains("Does Not Exist"), "{err}");

        let patch_only = Config::parse(
            &format!(
                "data_dir = {:?}\n\
                 [game]\n\
                 map = \"85gi\"\n\
                 plugins = [\"Patch 1.5\"]\n",
                tmp.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        assert!(patch_only.description().is_err());

        let mut base_desc = mandrake_session::net::host_description(
            &mandrake_session::Text(b"Base".to_vec()),
            &mandrake_session::Text::default(),
            0,
        );
        base_desc.parameters.mesh = *b"85gi";
        base_desc.plugins = mandrake_session::net::plugins_for_map(&[Plugin {
            checksum: 0x1122_3344,
            name: b"Kept Plugin".to_vec(),
            url: Vec::new(),
        }]);
        base_desc.parameters.plugin_count = base_desc.plugins.0.len() as u16;
        let desc_path = tmp.join("base.desc");
        let wire = mandrake_net::wire::Message::new(0, 0, base_desc.to_body());
        std::fs::write(&desc_path, wire.encode().unwrap()).unwrap();

        let kept_cfg = Config::parse(
            &format!(
                "data_dir = {:?}\n[game]\ndescription_file = {:?}\n",
                tmp.to_str().unwrap(),
                desc_path.to_str().unwrap()
            ),
            Path::new("."),
        )
        .unwrap();
        let mut kept_active = kept_cfg.description().unwrap().plugins;
        kept_active.remove_gameplay_versions();
        assert_eq!(kept_active.0.len(), 1);
        assert_eq!(kept_active.0[0].name, b"Kept Plugin");
        assert_eq!(kept_active.0[0].checksum, 0x1122_3344);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
