use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail, ensure};
use mandrake_net::metaserver::wire::{DEFAULT_LOGIN_PORT, MAX_PACKET_SIZE};

use crate::config::TableKeys;

pub const DEFAULT_MAX_CONNECTIONS: usize = 256;
pub const DEFAULT_MAX_SEND_QUEUE_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_RECORDING_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_KEEPALIVE_IDLE_SECS: u64 = 15;
pub const DEFAULT_KEEPALIVE_MISSED_LIMIT: u32 = 3;
pub const DEFAULT_DEAF_TIMEOUT_SECS: u64 = 420;
pub const DEFAULT_LOGIN_IDLE_TIMEOUT_SECS: u64 = 60;
pub const FIRST_GUEST_USER_ID: u32 = 0x8000_0000;

pub(super) const RECORDING_STREAM_ROOM_MASK: u16 = 0x0003;
pub(super) const TICKS_PER_SECOND: i32 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomConfig {
    pub room_id: i16,
    pub port: u16,
    pub room_type: i16,
    pub flags: u16,
    pub max_players: u16,
    pub motd: String,
}

impl Default for RoomConfig {
    fn default() -> Self {
        Self {
            room_id: 0,
            port: 6335,
            room_type: 0,
            flags: 0,
            max_players: 64,
            motd: "Welcome to Mandrake Metaserver".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountConfig {
    pub username: String,
    pub password: String,
    pub user_id: u32,
    pub order_id: u16,
    pub order_name: String,
    pub caste: i16,
    pub flags: u16,
    pub city: String,
    pub state: String,
    pub country: String,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverConfig {
    pub bind_addr: IpAddr,
    pub login_port: u16,
    pub advertised_host: u32,
    pub allow_guests: bool,
    pub rooms: Vec<RoomConfig>,
    pub accounts: Vec<AccountConfig>,
    pub recordings_dir: Option<PathBuf>,
    pub max_connections: usize,
    pub max_send_queue_bytes: usize,
    pub max_recording_bytes: usize,
    pub keepalive_idle_secs: u64,
    pub keepalive_missed_limit: u32,
    pub deaf_timeout_secs: u64,
    pub login_idle_timeout_secs: u64,
    pub server_name: String,
}

impl Default for MetaserverConfig {
    fn default() -> Self {
        Self {
            bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
            login_port: DEFAULT_LOGIN_PORT,
            advertised_host: 0,
            allow_guests: true,
            rooms: vec![
                RoomConfig {
                    room_id: 0,
                    port: 6335,
                    room_type: 0,
                    flags: 0,
                    max_players: 64,
                    motd: "Welcome to Lobby".to_string(),
                },
                RoomConfig {
                    room_id: 1,
                    port: 6336,
                    room_type: 1,
                    flags: RECORDING_STREAM_ROOM_MASK,
                    max_players: 64,
                    motd: "Welcome to Ranked Room".to_string(),
                },
            ],
            accounts: Vec::new(),
            recordings_dir: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            max_send_queue_bytes: DEFAULT_MAX_SEND_QUEUE_BYTES,
            max_recording_bytes: DEFAULT_MAX_RECORDING_BYTES,
            keepalive_idle_secs: DEFAULT_KEEPALIVE_IDLE_SECS,
            keepalive_missed_limit: DEFAULT_KEEPALIVE_MISSED_LIMIT,
            deaf_timeout_secs: DEFAULT_DEAF_TIMEOUT_SECS,
            login_idle_timeout_secs: DEFAULT_LOGIN_IDLE_TIMEOUT_SECS,
            server_name: "Mandrake Metaserver".to_string(),
        }
    }
}

impl MetaserverConfig {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read metaserver config {}", path.display()))?;
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        Self::parse(&text, base_dir)
            .with_context(|| format!("parse metaserver config {}", path.display()))
    }

    pub fn parse(text: &str, base_dir: &Path) -> anyhow::Result<Self> {
        let doc = text
            .parse::<toml_edit::DocumentMut>()
            .context("invalid TOML")?;
        let mut cfg = Self::default();
        let mut keys = TableKeys::new(doc.as_table());

        if let Some(item) = keys.get("bind_addr") {
            let s = item
                .as_str()
                .ok_or_else(|| anyhow!("bind_addr must be a string"))?;
            cfg.bind_addr = s
                .parse()
                .with_context(|| format!("invalid bind_addr {s:?}"))?;
        }
        if let Some(item) = keys.get("login_port") {
            cfg.login_port = parse_u16(item, "login_port")?;
        }
        if let Some(item) = keys.get("advertised_host") {
            cfg.advertised_host = parse_ipv4_u32(item, "advertised_host")?;
        }
        if let Some(item) = keys.get("allow_guests") {
            cfg.allow_guests = item
                .as_bool()
                .ok_or_else(|| anyhow!("allow_guests must be a bool"))?;
        }
        if let Some(item) = keys.get("recordings_dir") {
            let s = item
                .as_str()
                .ok_or_else(|| anyhow!("recordings_dir must be a string"))?;
            if s.is_empty() {
                cfg.recordings_dir = None;
            } else {
                let p = PathBuf::from(s);
                cfg.recordings_dir = Some(if p.is_absolute() { p } else { base_dir.join(p) });
            }
        }
        if let Some(item) = keys.get("max_connections") {
            cfg.max_connections = parse_usize(item, "max_connections")?;
            ensure!(cfg.max_connections > 0, "max_connections must be > 0");
        }
        if let Some(item) = keys.get("max_send_queue_bytes") {
            cfg.max_send_queue_bytes = parse_usize(item, "max_send_queue_bytes")?;
            ensure!(
                cfg.max_send_queue_bytes >= MAX_PACKET_SIZE,
                "max_send_queue_bytes must be >= {MAX_PACKET_SIZE}"
            );
        }
        if let Some(item) = keys.get("max_recording_bytes") {
            cfg.max_recording_bytes = parse_usize(item, "max_recording_bytes")?;
            ensure!(
                cfg.max_recording_bytes > 0,
                "max_recording_bytes must be > 0"
            );
        }
        if let Some(item) = keys.get("keepalive_idle_secs") {
            cfg.keepalive_idle_secs = parse_u64(item, "keepalive_idle_secs")?;
            ensure!(
                cfg.keepalive_idle_secs > 0,
                "keepalive_idle_secs must be > 0"
            );
        }
        if let Some(item) = keys.get("keepalive_missed_limit") {
            cfg.keepalive_missed_limit = parse_u32(item, "keepalive_missed_limit")?;
            ensure!(
                cfg.keepalive_missed_limit > 0,
                "keepalive_missed_limit must be > 0"
            );
        }
        if let Some(item) = keys.get("deaf_timeout_secs") {
            cfg.deaf_timeout_secs = parse_u64(item, "deaf_timeout_secs")?;
            ensure!(cfg.deaf_timeout_secs > 0, "deaf_timeout_secs must be > 0");
        }
        if let Some(item) = keys.get("login_idle_timeout_secs") {
            cfg.login_idle_timeout_secs = parse_u64(item, "login_idle_timeout_secs")?;
            ensure!(
                cfg.login_idle_timeout_secs > 0,
                "login_idle_timeout_secs must be > 0"
            );
        }
        if let Some(item) = keys.get("server_name") {
            cfg.server_name = item
                .as_str()
                .ok_or_else(|| anyhow!("server_name must be a string"))?
                .to_string();
        }
        if let Some(item) = keys.get("rooms") {
            let arr = item
                .as_array_of_tables()
                .ok_or_else(|| anyhow!("rooms must be an array of tables"))?;
            let mut rooms = Vec::with_capacity(arr.len());
            for (idx, tbl) in arr.iter().enumerate() {
                rooms.push(parse_room_table(tbl, idx)?);
            }
            ensure!(!rooms.is_empty(), "rooms must contain at least one room");
            cfg.rooms = rooms;
        }
        if let Some(item) = keys.get("accounts") {
            let arr = item
                .as_array_of_tables()
                .ok_or_else(|| anyhow!("accounts must be an array of tables"))?;
            let mut accounts = Vec::with_capacity(arr.len());
            for (idx, tbl) in arr.iter().enumerate() {
                accounts.push(parse_account_table(tbl, idx)?);
            }
            cfg.accounts = accounts;
        }
        keys.finish("")?;
        Ok(cfg)
    }
}

fn parse_room_table(tbl: &toml_edit::Table, idx: usize) -> anyhow::Result<RoomConfig> {
    let mut keys = TableKeys::new(tbl);
    let mut room = RoomConfig {
        room_id: idx as i16,
        port: 6335u16.saturating_add(idx as u16),
        ..RoomConfig::default()
    };
    if let Some(item) = keys.get("room_id") {
        room.room_id = parse_i16(item, "rooms.room_id")?;
    }
    if let Some(item) = keys.get("port") {
        room.port = parse_u16(item, "rooms.port")?;
    }
    if let Some(item) = keys.get("room_type") {
        room.room_type = parse_i16(item, "rooms.room_type")?;
    }
    if let Some(item) = keys.get("flags") {
        room.flags = parse_u16(item, "rooms.flags")?;
    }
    if let Some(item) = keys.get("max_players") {
        room.max_players = parse_u16(item, "rooms.max_players")?;
        ensure!(room.max_players > 0, "rooms.max_players must be > 0");
    }
    if let Some(item) = keys.get("motd") {
        room.motd = item
            .as_str()
            .ok_or_else(|| anyhow!("rooms.motd must be a string"))?
            .to_string();
    }
    keys.finish("rooms")?;
    Ok(room)
}

fn parse_account_table(tbl: &toml_edit::Table, idx: usize) -> anyhow::Result<AccountConfig> {
    let mut keys = TableKeys::new(tbl);
    let username = keys
        .get("username")
        .and_then(toml_edit::Item::as_str)
        .ok_or_else(|| anyhow!("accounts[{idx}].username is required"))?
        .to_string();
    ensure!(
        !username.is_empty(),
        "accounts[{idx}].username cannot be empty"
    );
    let password = keys
        .get("password")
        .and_then(toml_edit::Item::as_str)
        .ok_or_else(|| anyhow!("accounts[{idx}].password is required"))?
        .to_string();
    let mut acc = AccountConfig {
        username,
        password,
        ..AccountConfig::default()
    };
    if let Some(item) = keys.get("user_id") {
        acc.user_id = parse_u32(item, "accounts.user_id")?;
    }
    if let Some(item) = keys.get("order_id") {
        acc.order_id = parse_u16(item, "accounts.order_id")?;
    }
    if let Some(item) = keys.get("order_name") {
        acc.order_name = item
            .as_str()
            .ok_or_else(|| anyhow!("accounts.order_name must be a string"))?
            .to_string();
    }
    if let Some(item) = keys.get("caste") {
        acc.caste = parse_i16(item, "accounts.caste")?;
    }
    if let Some(item) = keys.get("flags") {
        acc.flags = parse_u16(item, "accounts.flags")?;
    }
    if let Some(item) = keys.get("city") {
        acc.city = item
            .as_str()
            .ok_or_else(|| anyhow!("accounts.city must be a string"))?
            .to_string();
    }
    if let Some(item) = keys.get("state") {
        acc.state = item
            .as_str()
            .ok_or_else(|| anyhow!("accounts.state must be a string"))?
            .to_string();
    }
    if let Some(item) = keys.get("country") {
        acc.country = item
            .as_str()
            .ok_or_else(|| anyhow!("accounts.country must be a string"))?
            .to_string();
    }
    if let Some(item) = keys.get("quote") {
        acc.quote = item
            .as_str()
            .ok_or_else(|| anyhow!("accounts.quote must be a string"))?
            .to_string();
    }
    keys.finish("accounts")?;
    Ok(acc)
}

fn parse_i16(item: &toml_edit::Item, name: &str) -> anyhow::Result<i16> {
    let v = item
        .as_integer()
        .ok_or_else(|| anyhow!("{name} must be an integer"))?;
    i16::try_from(v).map_err(|_| anyhow!("{name} out of i16 range: {v}"))
}

fn parse_u16(item: &toml_edit::Item, name: &str) -> anyhow::Result<u16> {
    let v = item
        .as_integer()
        .ok_or_else(|| anyhow!("{name} must be an integer"))?;
    u16::try_from(v).map_err(|_| anyhow!("{name} out of u16 range: {v}"))
}

fn parse_u32(item: &toml_edit::Item, name: &str) -> anyhow::Result<u32> {
    let v = item
        .as_integer()
        .ok_or_else(|| anyhow!("{name} must be an integer"))?;
    u32::try_from(v).map_err(|_| anyhow!("{name} out of u32 range: {v}"))
}

fn parse_u64(item: &toml_edit::Item, name: &str) -> anyhow::Result<u64> {
    let v = item
        .as_integer()
        .ok_or_else(|| anyhow!("{name} must be an integer"))?;
    u64::try_from(v).map_err(|_| anyhow!("{name} out of u64 range: {v}"))
}

fn parse_usize(item: &toml_edit::Item, name: &str) -> anyhow::Result<usize> {
    let v = item
        .as_integer()
        .ok_or_else(|| anyhow!("{name} must be an integer"))?;
    usize::try_from(v).map_err(|_| anyhow!("{name} out of usize range: {v}"))
}

fn parse_ipv4_u32(item: &toml_edit::Item, name: &str) -> anyhow::Result<u32> {
    if let Some(v) = item.as_integer() {
        return u32::try_from(v).map_err(|_| anyhow!("{name} out of u32 range: {v}"));
    }
    if let Some(s) = item.as_str() {
        if s.is_empty() || s == "0" {
            return Ok(0);
        }
        let ip: Ipv4Addr = s
            .parse()
            .with_context(|| format!("{name} must be an IPv4 address or 0, got {s:?}"))?;
        return Ok(u32::from(ip));
    }
    bail!("{name} must be an IPv4 string or u32")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_toml_config_roundtrip() {
        let toml = r#"
bind_addr = "127.0.0.1"
login_port = 0
advertised_host = "127.0.0.1"
allow_guests = false
recordings_dir = "recs"
max_connections = 64
max_send_queue_bytes = 262144
keepalive_idle_secs = 5
deaf_timeout_secs = 120
login_idle_timeout_secs = 15
server_name = "Local Meta"

[[rooms]]
room_id = 0
port = 0
room_type = 0
flags = 0
max_players = 32
motd = "Lobby"

[[rooms]]
room_id = 1
port = 0
room_type = 1
flags = 3
max_players = 16
motd = "Ranked"

[[accounts]]
username = "alric"
password = "secret"
user_id = 101
order_id = 7
order_name = "The Nine"
caste = 12
flags = 1
city = "Madrigal"
state = "West"
country = "Province"
quote = "Hold the line."
"#;
        let cfg = MetaserverConfig::parse(toml, Path::new("/tmp/meta")).unwrap();
        assert_eq!(cfg.bind_addr, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(cfg.login_port, 0);
        assert_eq!(cfg.advertised_host, u32::from(Ipv4Addr::LOCALHOST));
        assert!(!cfg.allow_guests);
        assert_eq!(cfg.recordings_dir, Some(PathBuf::from("/tmp/meta/recs")));
        assert_eq!(cfg.max_connections, 64);
        assert_eq!(cfg.login_idle_timeout_secs, 15);
        assert_eq!(cfg.rooms.len(), 2);
        assert_eq!(cfg.rooms[1].flags, 3);
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].user_id, 101);
        assert_eq!(cfg.accounts[0].order_name, "The Nine");
    }
}
