use std::net::TcpListener;
use std::path::PathBuf;

use anyhow::{anyhow, bail};
use mandrake_server::proxy::{
    self, ProxyConfig, parse_trusted_proxies_csv, validate_loopback_control_url,
    validate_public_authority,
};
use tracing::info;

const USAGE: &str = "usage: mandrake-ws-proxy CONFIG.toml [--listen ADDR] [--rooms-control-url URL] [--public-host HOST] [--trusted-proxies LIST]";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let mut config: Option<PathBuf> = None;
    let mut listen: Option<String> = None;
    let mut rooms_control_url: Option<String> = None;
    let mut public_host: Option<String> = None;
    let mut trusted_proxies: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen" => listen = Some(args.next().ok_or_else(|| anyhow!("--listen ADDR"))?),
            "--rooms-control-url" => {
                rooms_control_url = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--rooms-control-url URL"))?,
                )
            }
            "--public-host" => {
                public_host = Some(args.next().ok_or_else(|| anyhow!("--public-host HOST"))?)
            }
            "--trusted-proxies" => {
                trusted_proxies = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--trusted-proxies LIST"))?,
                )
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if config.is_none() && !a.starts_with('-') => config = Some(PathBuf::from(a)),
            _ => bail!("{a}?\n{USAGE}"),
        }
    }
    let mut config = ProxyConfig::load(&config.ok_or_else(|| anyhow!("{USAGE}"))?)?;
    if let Some(l) = listen {
        config.listen = l;
    }
    if let Some(url) = rooms_control_url
        .or_else(|| std::env::var("M2_ROOMS_CONTROL_URL").ok())
        .filter(|s| !s.trim().is_empty())
    {
        config.rooms_control_url = Some(validate_loopback_control_url(&url)?);
    }
    if let Some(host) = public_host
        .or_else(|| std::env::var("M2_PUBLIC_HOST").ok())
        .filter(|s| !s.trim().is_empty())
    {
        config.public_host = Some(validate_public_authority(&host)?);
    }
    if let Some(raw_proxies) = trusted_proxies
        .or_else(|| std::env::var("M2_TRUSTED_PROXIES").ok())
        .filter(|s| !s.trim().is_empty())
    {
        config.trusted_proxies = parse_trusted_proxies_csv(&raw_proxies)?;
    }
    let listener =
        TcpListener::bind(&config.listen).map_err(|e| anyhow!("listen {}: {e}", config.listen))?;
    info!(
        "proxy: listening on {}, {} to {}, {} named targets",
        listener.local_addr()?,
        config.path,
        config.target,
        config.targets.len()
    );
    if let Some(control_url) = &config.rooms_control_url {
        info!(
            "proxy: multi-room routing enabled via {control_url} (public_host={})",
            config.public_host.as_deref().unwrap_or("<Host header>")
        );
    }
    if let Some(ms) = &config.metaserver {
        info!(
            "proxy: metaserver bridge at {} (login: {}, {} rooms, {} games)",
            ms.path,
            ms.login.as_deref().unwrap_or("disabled"),
            ms.rooms.len(),
            ms.games.len()
        );
    }
    proxy::run(config, listener)
}
