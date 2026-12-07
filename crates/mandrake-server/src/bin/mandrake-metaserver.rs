use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use mandrake_server::metaserver::{MetaserverConfig, MetaserverHandle};
use tracing::info;

const USAGE: &str = "usage: mandrake-metaserver [CONFIG.toml] [--bind ADDR] [--login-port PORT] \
[--advertised-host IP] [--recordings-dir DIR] [--no-guests]";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let mut config_path: Option<PathBuf> = None;
    let mut bind_override: Option<IpAddr> = None;
    let mut login_port_override: Option<u16> = None;
    let mut advertised_override: Option<u32> = None;
    let mut recordings_override: Option<PathBuf> = None;
    let mut no_guests = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" => {
                let raw = args.next().ok_or_else(|| anyhow!("--bind ADDR\n{USAGE}"))?;
                bind_override = Some(
                    raw.parse()
                        .with_context(|| format!("invalid --bind {raw:?}"))?,
                );
            }
            "--login-port" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("--login-port PORT\n{USAGE}"))?;
                login_port_override = Some(
                    raw.parse()
                        .with_context(|| format!("invalid --login-port {raw:?}"))?,
                );
            }
            "--advertised-host" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("--advertised-host IP\n{USAGE}"))?;
                advertised_override = Some(if raw == "0" {
                    0
                } else {
                    let ip: Ipv4Addr = raw
                        .parse()
                        .with_context(|| format!("invalid --advertised-host {raw:?}"))?;
                    u32::from(ip)
                });
            }
            "--recordings-dir" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("--recordings-dir DIR\n{USAGE}"))?;
                recordings_override = Some(PathBuf::from(raw));
            }
            "--no-guests" => {
                no_guests = true;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if config_path.is_none() && !arg.starts_with('-') => {
                config_path = Some(PathBuf::from(arg));
            }
            _ => bail!("unexpected argument {arg:?}\n{USAGE}"),
        }
    }

    let mut config = match config_path {
        Some(path) => MetaserverConfig::load(&path)?,
        None => MetaserverConfig::default(),
    };
    if let Some(addr) = bind_override {
        config.bind_addr = addr;
    }
    if let Some(port) = login_port_override {
        config.login_port = port;
    }
    if let Some(host) = advertised_override {
        config.advertised_host = host;
    }
    if let Some(dir) = recordings_override {
        config.recordings_dir = Some(dir);
    }
    if no_guests {
        config.allow_guests = false;
    }

    let handle = MetaserverHandle::start(config)?;
    info!("login listener: {}", handle.login_addr());
    for (room_id, addr) in handle.room_addrs() {
        info!("room {room_id} listener: {addr}");
    }

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
