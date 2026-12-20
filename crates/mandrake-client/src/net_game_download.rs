#[cfg(not(target_arch = "wasm32"))]
use std::fs::OpenOptions;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{Read, Write};
use std::net::SocketAddr;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use mandrake_session::net::{DownloadProgress, Plugin};
#[cfg(not(target_arch = "wasm32"))]
use mandrake_tag::header::SBMonoHeader;
#[cfg(not(target_arch = "wasm32"))]
use tracing::{info, warn};

#[cfg(not(target_arch = "wasm32"))]
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[cfg(not(target_arch = "wasm32"))]
const MAX_DOWNLOAD_REDIRECTS: usize = 5;

enum Message {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Progress(DownloadProgress),
    Done(Result<(), String>),
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct M3DownloadContext {
    pub(crate) m3_maps_dir: PathBuf,
    pub(crate) base: Option<mandrake_m3_in_m2::M3BaseSource>,
    pub(crate) stock_mp_content_crc: Option<u32>,
    pub(crate) catalog: Option<mandrake_m3_in_m2::M3MapsetCatalog>,
}

pub(crate) struct Download {
    cancel: Arc<AtomicBool>,
    messages: mpsc::Receiver<Message>,
    done: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Polled {
    pub(crate) progress: Option<DownloadProgress>,
    pub(crate) done: Option<Result<(), String>>,
}

impl Download {
    #[allow(dead_code)]
    pub(crate) fn start(
        base: &str,
        host: &str,
        plugins: Vec<Plugin>,
        dir: PathBuf,
        max_bytes: u64,
    ) -> Download {
        Self::start_with_m3_and_peer(base, host, None, plugins, dir, max_bytes, None)
    }

    #[allow(dead_code)]
    pub(crate) fn start_with_m3(
        base: &str,
        host: &str,
        plugins: Vec<Plugin>,
        dir: PathBuf,
        max_bytes: u64,
        m3_ctx: Option<M3DownloadContext>,
    ) -> Download {
        Self::start_with_m3_and_peer(base, host, None, plugins, dir, max_bytes, m3_ctx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with_m3_and_peer(
        base: &str,
        host: &str,
        peer_addr: Option<SocketAddr>,
        plugins: Vec<Plugin>,
        dir: PathBuf,
        max_bytes: u64,
        m3_ctx: Option<M3DownloadContext>,
    ) -> Download {
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, messages) = mpsc::channel();
        let flag = cancel.clone();
        #[cfg(target_arch = "wasm32")]
        {
            let raw_base = base.to_owned();
            let _ = (host, peer_addr, &m3_ctx);
            wasm_bindgen_futures::spawn_local(async move {
                let result =
                    download_all_browser(&raw_base, &plugins, &dir, max_bytes, &flag, &|p| {
                        let _ = send.send(Message::Progress(p));
                    })
                    .await;
                let _ = send.send(Message::Done(result));
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (allow_local_lan, allow_link_local) = download_ip_policy(peer_addr, host);
            let base = base.replace("{host}", host);
            std::thread::spawn(move || {
                let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
                let progress = |p| {
                    let _ = send.send(Message::Progress(p));
                };
                let result = download_all(
                    &base,
                    &plugins,
                    &dir,
                    max_bytes,
                    allow_local_lan,
                    allow_link_local,
                    m3_ctx.as_ref(),
                    &flag,
                    &progress,
                );
                let _ = send.send(Message::Done(result));
            });
        }
        Download {
            cancel,
            messages,
            done: false,
        }
    }

    pub(crate) fn poll(&mut self) -> Polled {
        let mut out = Polled::default();
        loop {
            match self.messages.try_recv() {
                Ok(Message::Progress(p)) => out.progress = Some(p),
                Ok(Message::Done(r)) => {
                    self.done = true;
                    out.done = Some(r);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !self.done {
                        self.done = true;
                        out.done = Some(Err("the download's thread ended".into()));
                    }
                    break;
                }
            }
        }
        out
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) fn host_of(address: &str) -> &str {
    let address = address.trim();
    if address.starts_with('[') {
        return address.find(']').map_or(address, |end| &address[..=end]);
    }
    match address.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => address,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_ip_policy(peer_addr: Option<SocketAddr>, joined_host: &str) -> (bool, bool) {
    if let Some(addr) = peer_addr {
        let ip = addr.ip();
        return (
            mandrake_common::plugin_registry::is_loopback_or_lan_ip(ip),
            mandrake_common::plugin_registry::is_link_local_ip(ip),
        );
    }
    let norm = mandrake_common::plugin_registry::normalize_host(host_of(joined_host));
    if norm == "localhost" {
        return (true, false);
    }
    if let Ok(ip) = norm.parse::<std::net::IpAddr>() {
        return (
            mandrake_common::plugin_registry::is_loopback_or_lan_ip(ip),
            mandrake_common::plugin_registry::is_link_local_ip(ip),
        );
    }
    (false, false)
}

pub(crate) fn plain_file_name(name: &[u8]) -> Option<String> {
    if let Some(nul_idx) = name.iter().position(|&b| b == 0)
        && name[nul_idx..].iter().any(|&b| b != 0)
    {
        return None;
    }
    let raw = mandrake_net::player_data::until_nul(name);
    if raw.is_empty() || raw.len() > 31 || raw.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let decoded = mandrake_rec::mac_roman::decode(raw);
    let plain = !decoded.contains("..")
        && mandrake_common::plugin_registry::is_safe_plugin_filename(&decoded);
    plain.then_some(decoded)
}

fn sanitize_download_plugin_name(name: &[u8]) -> Result<String, String> {
    let decoded_display =
        mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(name));
    let Some(plain) = plain_file_name(name) else {
        return Err(format!("{decoded_display:?} is not a plain file name"));
    };
    let clean = mandrake_common::plugin_registry::sanitize_peer_plugin_filename(&plain)
        .map_err(|e| e.to_string())?;
    if mandrake_common::plugin_registry::is_protected_stock_archive_name(&clean)
        || mandrake_tag::tag_files::REQUIRED_PATCHES
            .iter()
            .any(|rp| rp.eq_ignore_ascii_case(&clean))
    {
        return Err(format!(
            "refused protected stock or patch archive `{clean}`"
        ));
    }
    Ok(clean)
}

pub(crate) fn plugin_url(base: &str, checksum: u32) -> String {
    format!("{base}{checksum:08x}")
}

#[cfg(test)]
pub(crate) fn verify_myth2_plugin_bytes(
    bytes: &[u8],
    target_name: &str,
    checksum: u32,
    max_bytes: u64,
) -> Result<mandrake_tag::plugin_catalog::VerifiedMyth2Plugin, String> {
    crate::plugin_fetch::wasm::verify_myth2_plugin_bytes_type1(
        bytes,
        target_name,
        checksum,
        max_bytes,
    )
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn resolve_browser_plugin_base(
    raw_base: &str,
    site_host: Option<&str>,
    is_https: bool,
) -> Result<String, String> {
    let trimmed = raw_base.trim();
    if trimmed.is_empty() {
        return Ok("/plugins/".to_owned());
    }
    let ensure_slash = |s: &str| -> String {
        if s.ends_with('/') {
            s.to_owned()
        } else {
            format!("{s}/")
        }
    };
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return Ok(ensure_slash(trimmed));
    }
    let had_placeholder = trimmed.contains("{host}");
    let expanded = trimmed.replace("{host}", site_host.unwrap_or("localhost"));
    let parsed = mandrake_common::plugin_registry::parse_http_url(&expanded)
        .map_err(|e| format!("invalid plugin download URL `{trimmed}`: {e}"))?;
    let path_only = parsed
        .path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("/");
    let same_host = site_host
        .map(host_of)
        .map(mandrake_common::plugin_registry::normalize_host)
        .is_some_and(|h| h == parsed.host);
    if had_placeholder || same_host {
        let rel = if path_only.starts_with("/api/plugins") {
            "/api/plugins/"
        } else if path_only.starts_with("/plugins") {
            "/plugins/"
        } else {
            path_only
        };
        return Ok(ensure_slash(rel));
    }
    if is_https && parsed.scheme != "https" {
        return Err(format!(
            "refused non-HTTPS cross-origin plugin download `{expanded}`"
        ));
    }
    Ok(ensure_slash(&expanded))
}

#[cfg(target_arch = "wasm32")]
async fn download_all_browser(
    raw_base: &str,
    plugins: &[Plugin],
    dir: &std::path::Path,
    max_bytes: u64,
    cancel: &AtomicBool,
    progress: &dyn Fn(DownloadProgress),
) -> Result<(), String> {
    let origin = crate::web::site_origin();
    let base = resolve_browser_plugin_base(
        raw_base,
        origin.as_ref().map(|o| o.host.as_str()),
        origin.as_ref().is_some_and(|o| o.is_https),
    )?;
    let dir_str = dir.to_string_lossy().replace('\\', "/");
    let dir_clean = dir_str.trim_end_matches('/');

    let mut target_names = Vec::with_capacity(plugins.len());
    for p in plugins {
        if p.checksum == 0 || p.checksum == u32::MAX {
            return Err(format!(
                "refused invalid plugin checksum 0x{:08x}",
                p.checksum
            ));
        }
        let virtual_url =
            mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&p.url));
        if mandrake_m3_in_m2::is_m3_virtual_url(&virtual_url) {
            return Err(
                "Myth III map pack downloads are only supported on desktop platforms.".to_owned(),
            );
        }
        let clean_name = sanitize_download_plugin_name(&p.name)?;
        target_names.push(clean_name);
    }

    let mut sizes = Vec::with_capacity(plugins.len());
    let mut already_present = Vec::with_capacity(plugins.len());
    for (p, name) in plugins.iter().zip(&target_names) {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".to_owned());
        }
        let (_, existing) = crate::plugin_fetch::wasm::check_existing_vfs_plugin(
            dir_clean, name, p.checksum, max_bytes,
        )?;
        if let Some(verified) = existing {
            sizes.push(verified.file_size);
            already_present.push(true);
            continue;
        }
        already_present.push(false);
        let url = plugin_url(&base, p.checksum);
        let meta = crate::web::web_fetch::head_plugin(&url).await?;
        if matches!(meta.status, 403 | 404 | 410) {
            return Err(format!("{name}: server returned HTTP {}", meta.status));
        }
        let size = (meta.status == 200)
            .then_some(meta.content_length)
            .flatten()
            .unwrap_or(0);
        if size > max_bytes {
            return Err(format!("{name}: {size} bytes exceeds cap of {max_bytes}"));
        }
        sizes.push(size);
    }

    let total: u64 = sizes.iter().fold(0u64, |acc, &s| acc.saturating_add(s));
    let mut before = 0u64;
    for (index, (p, name)) in plugins.iter().zip(&target_names).enumerate() {
        if already_present[index] {
            before = before.saturating_add(sizes[index]);
            continue;
        }
        let url = plugin_url(&base, p.checksum);
        let (_, len) = crate::plugin_fetch::wasm::fetch_and_install_browser_raw_plugin(
            &url,
            dir_clean,
            name,
            p.checksum,
            None,
            None,
            max_bytes,
            cancel,
            &mut |received, item_total| {
                progress(DownloadProgress {
                    index,
                    received: before.saturating_add(received),
                    total: total.max(before.saturating_add(item_total)),
                });
            },
        )
        .await?;
        before = before.saturating_add(sizes[index].max(len));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn check_plugin_file(
    path: &Path,
    target_name: &str,
    checksum: u32,
    max_bytes: u64,
) -> Result<(), String> {
    if mandrake_common::plugin_registry::is_protected_stock_archive_name(target_name) {
        return Err(format!(
            "refused protected stock or patch archive `{target_name}`"
        ));
    }
    let len = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > max_bytes {
        return Err(format!("{len} bytes, more than the cap of {max_bytes}"));
    }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let h = SBMonoHeader::read(&mut f).map_err(|e| format!("no tag-file header: {e}"))?;
    if h.r#type != mandrake_tag::tag_files::TYPE_PLUGIN {
        return Err(format!("a file of type {}, not a plugin", h.r#type));
    }
    if h.signature != SBMonoHeader::SIG_DNG2 && h.signature != SBMonoHeader::SIG_MTH2 {
        return Err("no tag-file signature".into());
    }
    let theirs = u32::from_be_bytes(h.checksum);
    if theirs != checksum {
        return Err(format!(
            "checksum {theirs:08x}, the game's is {checksum:08x}"
        ));
    }
    if u64::from(h.size) != len {
        return Err(format!("{len} bytes, its header says {}", h.size));
    }
    let check_file = File::open(path).map_err(|e| e.to_string())?;
    let verified = mandrake_tag::plugin_catalog::verify_myth2_plugin_reader(
        Box::new(check_file),
        target_name,
        Some(checksum),
        max_bytes,
    )?;
    if verified.header_type != mandrake_tag::tag_files::TYPE_PLUGIN {
        return Err(format!(
            "a file of type {}, not a plugin",
            verified.header_type
        ));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct DownloadsSsrfResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_local_lan: bool,
    allow_link_local: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl ureq::unversioned::resolver::Resolver for DownloadsSsrfResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let slice: Vec<SocketAddr> = addrs.iter().copied().collect();
        if let Err(reason) = mandrake_common::plugin_registry::validate_resolved_download_addrs(
            &slice,
            self.allow_local_lan,
            self.allow_link_local,
        ) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }
        Ok(addrs)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_download_agent(allow_local_lan: bool, allow_link_local: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(30)))
        .user_agent("mandrake")
        .build();
    let resolver = DownloadsSsrfResolver {
        inner: ureq::unversioned::resolver::DefaultResolver::default(),
        allow_local_lan,
        allow_link_local,
    };
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn content_length(r: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    r.headers()
        .get("content-length")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn strong_etag(r: &ureq::http::Response<ureq::Body>) -> Option<String> {
    let raw = r.headers().get("etag")?.to_str().ok()?.trim();
    if raw.is_empty() || raw.starts_with("W/") || raw.starts_with("w/") {
        return None;
    }
    Some(raw.to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn sha256_header(r: &ureq::http::Response<ureq::Body>) -> Result<Option<String>, String> {
    let Some(raw) = r.headers().get("x-plugin-sha256") else {
        return Ok(None);
    };
    let s = raw
        .to_str()
        .map_err(|_| "invalid non-ASCII X-Plugin-Sha256 header".to_owned())?
        .trim();
    if s.is_empty() {
        return Ok(None);
    }
    if !mandrake_common::plugin_registry::is_valid_sha256_hex(s) {
        return Err(format!("invalid X-Plugin-Sha256 header `{s}`"));
    }
    Ok(Some(s.to_ascii_lowercase()))
}

#[cfg(not(target_arch = "wasm32"))]
fn part_etag_path(part: &Path) -> PathBuf {
    let mut os = part.as_os_str().to_os_string();
    os.push(".etag");
    PathBuf::from(os)
}

#[cfg(not(target_arch = "wasm32"))]
fn check_expected_length(received: u64, len: u64, max_bytes: u64) -> Result<(), String> {
    let expected = received.saturating_add(len);
    if expected > max_bytes {
        return Err(format!(
            "{expected} bytes, more than the cap of {max_bytes}"
        ));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
enum DownloadTarget {
    Myth2 {
        dir: PathBuf,
        file_name: String,
    },
    M3Pack {
        dir: PathBuf,
        file_name: String,
        virtual_url: String,
    },
}

#[cfg(not(target_arch = "wasm32"))]
impl DownloadTarget {
    fn dir(&self) -> &Path {
        match self {
            Self::Myth2 { dir, .. } | Self::M3Pack { dir, .. } => dir,
        }
    }

    fn file_name(&self) -> &str {
        match self {
            Self::Myth2 { file_name, .. } | Self::M3Pack { file_name, .. } => file_name,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_downloaded_target(
    target: &DownloadTarget,
    path: &Path,
    checksum: u32,
    max_bytes: u64,
    m3_ctx: Option<&M3DownloadContext>,
) -> Result<(), String> {
    match target {
        DownloadTarget::Myth2 { file_name, .. } => {
            check_plugin_file(path, file_name, checksum, max_bytes)
        }
        DownloadTarget::M3Pack { virtual_url, .. } => {
            let ctx = m3_ctx.ok_or_else(|| {
                "Myth III maps in Myth II is disabled; cannot verify Myth III pack".to_owned()
            })?;
            mandrake_m3_in_m2::verify_m3_download_for_catalog(
                path,
                virtual_url,
                checksum,
                max_bytes,
                ctx.catalog.as_ref(),
                ctx.base.as_ref(),
                ctx.stock_mp_content_crc,
            )
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn install_non_overwriting(part: &Path, dest: &Path) -> Result<(), String> {
    match fs::hard_link(part, dest) {
        Ok(()) => {
            let _ = fs::remove_file(part);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "refused to overwrite existing plugin file `{}`",
            dest.display()
        )),
        Err(err) if err.kind() == std::io::ErrorKind::Unsupported => {
            if dest.exists() {
                return Err(format!(
                    "refused to overwrite existing plugin file `{}`",
                    dest.display()
                ));
            }
            fs::rename(part, dest).map_err(|e| format!("{}: {e}", dest.display()))
        }
        Err(err) => Err(format!("{}: {err}", dest.display())),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn call_with_validated_redirects(
    initial_url: &str,
    allow_local_lan: bool,
    allow_link_local: bool,
    mut send: impl FnMut(&str) -> Result<ureq::http::Response<ureq::Body>, String>,
) -> Result<(String, ureq::http::Response<ureq::Body>), String> {
    let mut current_url = initial_url.trim().to_owned();
    for hop in 0..=MAX_DOWNLOAD_REDIRECTS {
        let parsed = mandrake_common::plugin_registry::validate_server_download_url(
            &current_url,
            allow_local_lan,
            allow_link_local,
        )
        .map_err(|e| e.to_string())?;
        let resp = send(&current_url)?;
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_DOWNLOAD_REDIRECTS {
                return Err(format!(
                    "too many redirects (limit {MAX_DOWNLOAD_REDIRECTS}) from {initial_url}"
                ));
            }
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("redirect HTTP {status} missing Location header"))?;
            let next_url =
                mandrake_common::plugin_registry::resolve_redirect_url(&parsed, location)
                    .map_err(|e| e.to_string())?;
            let next_parsed = mandrake_common::plugin_registry::validate_server_download_url(
                &next_url,
                allow_local_lan,
                allow_link_local,
            )
            .map_err(|e| e.to_string())?;
            if parsed.scheme == "https" && next_parsed.scheme != "https" {
                return Err(format!("refused HTTPS downgrade redirect to `{next_url}`"));
            }
            current_url = next_url;
            continue;
        }
        return Ok((current_url, resp));
    }
    Err(format!("too many redirects from {initial_url}"))
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct RemoteHeadInfo {
    size: u64,
    etag: Option<String>,
    sha256: Option<String>,
    already_installed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
fn download_all(
    base: &str,
    plugins: &[Plugin],
    dir: &Path,
    max_bytes: u64,
    allow_local_lan: bool,
    allow_link_local: bool,
    m3_ctx: Option<&M3DownloadContext>,
    cancel: &AtomicBool,
    progress: &dyn Fn(DownloadProgress),
) -> Result<(), String> {
    let mut targets = Vec::with_capacity(plugins.len());
    for p in plugins {
        if p.checksum == 0 || p.checksum == u32::MAX {
            return Err(format!(
                "refused invalid plugin checksum 0x{:08x}",
                p.checksum
            ));
        }
        let virtual_url =
            mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&p.url));
        if mandrake_m3_in_m2::is_m3_virtual_url(&virtual_url) {
            let ctx = m3_ctx.ok_or_else(|| {
                "Myth III maps in Myth II is disabled; cannot download Myth III pack".to_owned()
            })?;
            let decoded_name =
                mandrake_rec::mac_roman::decode(mandrake_net::player_data::until_nul(&p.name));
            let file_name =
                mandrake_m3_in_m2::m3_download_filename_for_url(&p.name, &virtual_url, p.checksum)
                    .ok_or_else(|| format!("{decoded_name:?} is not a valid Myth III pack name"))?;
            if mandrake_common::plugin_registry::is_protected_stock_archive_name(&file_name) {
                return Err(format!(
                    "refused protected stock or patch archive `{file_name}`"
                ));
            }
            targets.push(DownloadTarget::M3Pack {
                dir: ctx.m3_maps_dir.clone(),
                file_name,
                virtual_url,
            });
        } else {
            let clean_name = sanitize_download_plugin_name(&p.name)?;
            targets.push(DownloadTarget::Myth2 {
                dir: dir.to_path_buf(),
                file_name: clean_name,
            });
        }
    }

    let mut heads = Vec::with_capacity(plugins.len());
    let agent = build_download_agent(allow_local_lan, allow_link_local);
    for (p, target) in plugins.iter().zip(&targets) {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let existing = mandrake_common::plugin_fetch_io::resolve_existing_ci_path(
            target.dir(),
            target.file_name(),
        );
        if existing.exists() {
            match verify_downloaded_target(target, &existing, p.checksum, max_bytes, m3_ctx) {
                Ok(()) => {
                    let len = fs::metadata(&existing).map_or(0, |m| m.len());
                    heads.push(RemoteHeadInfo {
                        size: len,
                        etag: None,
                        sha256: None,
                        already_installed: true,
                    });
                    continue;
                }
                Err(_) => {
                    return Err(format!(
                        "refused to overwrite existing plugin file `{}`",
                        existing.display()
                    ));
                }
            }
        }

        let url = plugin_url(base, p.checksum);
        let (_, head_resp) =
            call_with_validated_redirects(&url, allow_local_lan, allow_link_local, |u| {
                agent.head(u).call().map_err(|e| e.to_string())
            })
            .map_err(|e| format!("{}: {e}", target.file_name()))?;
        let status = head_resp.status().as_u16();
        if matches!(status, 403 | 404 | 410) {
            return Err(format!(
                "{}: the server answered {status}",
                target.file_name()
            ));
        }
        let (size, etag, sha256) = if status == 200 {
            (
                content_length(&head_resp).unwrap_or(0),
                strong_etag(&head_resp),
                sha256_header(&head_resp).map_err(|e| format!("{}: {e}", target.file_name()))?,
            )
        } else {
            (0, None, None)
        };
        if size > max_bytes {
            return Err(format!(
                "{}: {size} bytes, more than the cap of {max_bytes}",
                target.file_name()
            ));
        }
        heads.push(RemoteHeadInfo {
            size,
            etag,
            sha256,
            already_installed: false,
        });
    }

    for target in &targets {
        fs::create_dir_all(target.dir()).map_err(|e| format!("{}: {e}", target.dir().display()))?;
    }

    let total: u64 = heads
        .iter()
        .fold(0u64, |acc, hd| acc.saturating_add(hd.size));
    let mut before = 0u64;
    for (index, ((p, target), head_info)) in plugins.iter().zip(&targets).zip(&heads).enumerate() {
        if head_info.already_installed {
            before = before.saturating_add(head_info.size);
            continue;
        }
        let name = target.file_name();
        let target_dir = target.dir();
        let url = plugin_url(base, p.checksum);
        let part = target_dir.join(format!("{:08x}.part", p.checksum));
        let etag_file = part_etag_path(&part);
        info!("download: {name} from {url}");
        let report = |received: u64| {
            progress(DownloadProgress {
                index,
                received: before.saturating_add(received),
                total: total.max(before.saturating_add(received)),
            })
        };
        report(0);
        let got = fetch(
            &agent,
            &url,
            &part,
            &etag_file,
            head_info.etag.as_deref(),
            max_bytes,
            allow_local_lan,
            allow_link_local,
            cancel,
            &report,
        );
        let checked = got.and_then(|get_sha| {
            let expected_sha = get_sha.as_deref().or(head_info.sha256.as_deref());
            if let Some(expected) = expected_sha {
                let (_, actual) =
                    mandrake_tag::plugin_catalog::sha256_file_hex_bounded(&part, max_bytes)?;
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "SHA-256 mismatch (got {actual}, expected {expected})"
                    ));
                }
            }
            verify_downloaded_target(target, &part, p.checksum, max_bytes, m3_ctx)
        });
        match checked {
            Ok(()) => {
                let to =
                    mandrake_common::plugin_fetch_io::resolve_existing_ci_path(target_dir, name);
                install_non_overwriting(&part, &to)?;
                let _ = fs::remove_file(&etag_file);
                info!("download: {name} is in, {}", to.display());
                let final_len = fs::metadata(&to).map_or(0, |m| m.len());
                before = before.saturating_add(head_info.size.max(final_len));
            }
            Err(e) if cancel.load(Ordering::SeqCst) => return Err(e),
            Err(e) => {
                warn!("download: {name}: {e}; deleted");
                let _ = fs::remove_file(&part);
                let _ = fs::remove_file(&etag_file);
                return Err(format!("{name}: {e}"));
            }
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
fn fetch(
    agent: &ureq::Agent,
    url: &str,
    part: &Path,
    etag_file: &Path,
    head_etag: Option<&str>,
    max_bytes: u64,
    allow_local_lan: bool,
    allow_link_local: bool,
    cancel: &AtomicBool,
    report: &dyn Fn(u64),
) -> Result<Option<String>, String> {
    for attempt in 0..2 {
        let have = if attempt == 0 {
            fs::metadata(part).map_or(0, |m| m.len())
        } else {
            0
        };
        let stored_etag = if have > 0 {
            fs::read_to_string(etag_file)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && !s.starts_with("W/") && !s.starts_with("w/"))
        } else {
            None
        };
        let resume_etag = stored_etag.filter(|saved| head_etag.is_none_or(|h| h == saved.as_str()));
        let resume_offset = if resume_etag.is_some() { have } else { 0 };
        if have > 0 && resume_offset == 0 {
            let _ = fs::remove_file(part);
            let _ = fs::remove_file(etag_file);
        }

        let (_, mut response) =
            call_with_validated_redirects(url, allow_local_lan, allow_link_local, |u| {
                let mut req = agent.get(u);
                if let Some(etag) = &resume_etag {
                    req = req
                        .header("Range", format!("bytes={resume_offset}-"))
                        .header("If-Range", etag.as_str());
                }
                req.call().map_err(|e| e.to_string())
            })?;

        let status = response.status().as_u16();
        let resp_etag = strong_etag(&response);
        let resp_sha = sha256_header(&response)?;

        let (mut file, mut received) = match status {
            206 if resume_offset > 0 => {
                if let (Some(expected_etag), Some(actual_etag)) =
                    (resume_etag.as_deref(), resp_etag.as_deref())
                    && expected_etag != actual_etag
                {
                    let _ = fs::remove_file(part);
                    let _ = fs::remove_file(etag_file);
                    if attempt == 0 {
                        continue;
                    }
                    return Err("ETag changed mid-download".to_owned());
                }
                info!("download: resumed at {resume_offset} bytes");
                let f = OpenOptions::new()
                    .append(true)
                    .open(part)
                    .map_err(|e| e.to_string())?;
                (f, resume_offset)
            }
            200 => {
                if let Some(etag) = resp_etag.as_deref().or(head_etag) {
                    let _ = fs::write(etag_file, etag.as_bytes());
                } else {
                    let _ = fs::remove_file(etag_file);
                }
                (File::create(part).map_err(|e| e.to_string())?, 0)
            }
            416 if resume_offset > 0 && attempt == 0 => {
                let _ = fs::remove_file(part);
                let _ = fs::remove_file(etag_file);
                continue;
            }
            s => return Err(format!("the server answered {s}")),
        };

        if let Some(len) = content_length(&response) {
            check_expected_length(received, len, max_bytes)?;
        }
        let mut body = response.body_mut().with_config().limit(u64::MAX).reader();
        let mut buffer = vec![0u8; 64 * 1024];
        report(received);
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            let n = body.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            received = received.saturating_add(n as u64);
            if received > max_bytes {
                return Err(format!("more than the cap of {max_bytes} bytes"));
            }
            file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            report(received);
        }
        file.sync_all().map_err(|e| e.to_string())?;
        return Ok(resp_sha);
    }
    Err("download failed after retry".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::report::{Sha256, hex_encode};
    use std::io::{BufRead, BufReader};
    use std::net::{IpAddr, Ipv4Addr, TcpListener};
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("mandrake-net-dl-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha256_hex(data: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(data);
        hex_encode(&h.finalize())
    }

    #[test]
    fn plain_names_decode_mac_roman_and_reject_unsafe() {
        for good in ["Creep MWC2020 v1.1", "JG's Tower Defense B12"] {
            assert_eq!(plain_file_name(good.as_bytes()).as_deref(), Some(good));
        }
        let mac_mazz = mandrake_rec::mac_roman::encode("Mazzarin’s Demise");
        assert_eq!(mac_mazz, b"Mazzarin\xd5s Demise");
        assert_eq!(
            plain_file_name(&mac_mazz).as_deref(),
            Some("Mazzarin’s Demise")
        );
        assert_eq!(
            sanitize_download_plugin_name(b"Mazzarin\xd5s Demise\0\0").unwrap(),
            "Mazzarin’s Demise"
        );
        assert!(sanitize_download_plugin_name(b"Patch 1.5").is_err());
        assert!(sanitize_download_plugin_name(b"small install").is_err());

        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "C:x",
            "x\0y",
            "x\ny",
            "trailing\r",
            ".hidden",
            "trailing.",
            "a name that is longer than 31 bytes",
        ] {
            assert_eq!(plain_file_name(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn the_host_of_a_join_address() {
        assert_eq!(host_of("myth.example:3453"), "myth.example");
        assert_eq!(host_of("127.0.0.1:3453"), "127.0.0.1");
        assert_eq!(host_of("[::1]:3453"), "[::1]");
        assert_eq!(host_of("myth.example"), "myth.example");
        assert_eq!(
            plugin_url("http://myth.example:8080/plugins/", 0x0bad_f00d),
            "http://myth.example:8080/plugins/0badf00d"
        );
    }

    #[test]
    fn check_expected_length_saturates_on_overflow() {
        assert!(check_expected_length(100, u64::MAX, 1 << 20).is_err());
        assert!(check_expected_length(u64::MAX, 1, 1 << 20).is_err());
        assert!(check_expected_length(512, 512, 1024).is_ok());
        assert!(check_expected_length(512, 513, 1024).is_err());
    }

    fn synthetic_monolith(kind: i16, name: &str, checksum: u32) -> Vec<u8> {
        let header = SBMonoHeader {
            r#type: kind,
            version: 1,
            name: mandrake_tag::encode_c_string(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: checksum.to_be_bytes(),
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let tag = mandrake_tag::MonolithTag {
            header: mandrake_tag::SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: mandrake_tag::encode_c_string("test"),
                tag_type: mandrake_common::FourCC(*b"stli"),
                tag_id: mandrake_common::FourCC(*b"test"),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: -1,
                owner_index: -1,
                signature: mandrake_tag::SBTagHeader::SIGNATURE,
            },
            data: b"payload".to_vec(),
        };
        mandrake_tag::write_monolith(&header, &[], &[tag]).unwrap()
    }

    #[test]
    fn browser_base_rewrites_same_origin_and_blocks_mixed_content() {
        assert_eq!(
            resolve_browser_plugin_base(
                "http://{host}:8080/plugins/",
                Some("play.example.com"),
                true
            )
            .unwrap(),
            "/plugins/"
        );
        assert_eq!(
            resolve_browser_plugin_base(
                "https://play.example.com:8443/api/plugins",
                Some("play.example.com"),
                true
            )
            .unwrap(),
            "/api/plugins/"
        );
        assert_eq!(
            resolve_browser_plugin_base("", Some("localhost:8080"), false).unwrap(),
            "/plugins/"
        );
        assert!(
            resolve_browser_plugin_base(
                "http://cdn.other.example/plugins/",
                Some("play.example.com"),
                true
            )
            .is_err()
        );
    }

    #[test]
    fn verify_myth2_plugin_bytes_and_disk_check_enforce_type_checksum_and_stock_guards() {
        let valid = synthetic_monolith(
            mandrake_tag::tag_files::TYPE_PLUGIN,
            "Custom Pack",
            0x1234_5678,
        );
        let verified =
            verify_myth2_plugin_bytes(&valid, "Custom Pack", 0x1234_5678, 1 << 20).unwrap();
        assert_eq!(verified.checksum, 0x1234_5678);
        assert_eq!(verified.header_type, mandrake_tag::tag_files::TYPE_PLUGIN);

        assert!(verify_myth2_plugin_bytes(&valid, "Patch 1.5", 0x1234_5678, 1 << 20).is_err());
        assert!(verify_myth2_plugin_bytes(&valid, "Custom Pack", 0x9999_9999, 1 << 20).is_err());
        assert!(verify_myth2_plugin_bytes(&valid, "Custom Pack", 0, 1 << 20).is_err());

        let patch = synthetic_monolith(
            mandrake_tag::tag_files::TYPE_PATCH,
            "Custom Patch",
            0x1234_5678,
        );
        assert!(verify_myth2_plugin_bytes(&patch, "Custom Patch", 0x1234_5678, 1 << 20).is_err());
    }

    #[test]
    fn ours_downloads_ssrf_blocks_loopback_from_public_peer_and_fails_fast_on_head() {
        let dir = temp_dir("ssrf-head");
        let public_peer = Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)),
            3453,
        ));
        let (allow_local, allow_ll) = download_ip_policy(public_peer, "203.0.113.10:3453");
        assert!(!allow_local);
        assert!(!allow_ll);

        let plug = Plugin {
            checksum: 0x1122_3344,
            name: mandrake_rec::mac_roman::encode("Mazzarin’s Demise"),
            url: Vec::new(),
        };
        let cancel = AtomicBool::new(false);
        let ssrf_err = download_all(
            "http://127.0.0.1:9/plugins/",
            std::slice::from_ref(&plug),
            &dir,
            1 << 20,
            allow_local,
            allow_ll,
            None,
            &cancel,
            &|_| {},
        )
        .unwrap_err();
        assert!(
            ssrf_err.contains("private or reserved"),
            "expected SSRF rejection, got: {ssrf_err}"
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&accepts);
        let server = std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                accepts_clone.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        let head_err = download_all(
            &format!("http://{addr}/plugins/"),
            &[plug],
            &dir,
            1 << 20,
            true,
            false,
            None,
            &cancel,
            &|_| {},
        )
        .unwrap_err();
        let _ = server.join();
        assert!(!head_err.is_empty());
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "HEAD transport failure must fail fast without a second GET request"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ours_downloads_verifies_sha256_supports_if_range_and_416_restart_and_refuses_overwrite() {
        let dir = temp_dir("if-range-sha");
        let valid = synthetic_monolith(
            mandrake_tag::tag_files::TYPE_PLUGIN,
            "Mazzarin",
            0xAABB_CCDD,
        );
        let valid_sha = sha256_hex(&valid);
        let wrong_sha = "f".repeat(64);
        let plug = Plugin {
            checksum: 0xAABB_CCDD,
            name: mandrake_rec::mac_roman::encode("Mazzarin’s Demise"),
            url: Vec::new(),
        };
        let cancel = AtomicBool::new(false);

        let listener_bad_sha = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_bad = listener_bad_sha.local_addr().unwrap();
        let body_bad = valid.clone();
        let t_bad = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut s, _) = listener_bad_sha.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nX-Plugin-Sha256: {wrong_sha}\r\nConnection: close\r\n\r\n",
                    body_bad.len()
                );
                s.write_all(head.as_bytes()).unwrap();
                if i == 1 {
                    s.write_all(&body_bad).unwrap();
                }
            }
        });
        let sha_err = download_all(
            &format!("http://{addr_bad}/plugins/"),
            std::slice::from_ref(&plug),
            &dir,
            1 << 20,
            true,
            false,
            None,
            &cancel,
            &|_| {},
        )
        .unwrap_err();
        let _ = t_bad.join();
        assert!(sha_err.contains("SHA-256"), "{sha_err}");
        assert!(!dir.join("aabbccdd.part").exists());

        let part_path = dir.join("aabbccdd.part");
        let etag_path = part_etag_path(&part_path);
        fs::write(&part_path, vec![0x99u8; valid.len() + 32]).unwrap();
        fs::write(&etag_path, b"\"v1\"").unwrap();

        let listener_416 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_416 = listener_416.local_addr().unwrap();
        let body_ok = valid.clone();
        let sha_ok = valid_sha.clone();
        let saw_if_range = Arc::new(AtomicBool::new(false));
        let saw_if_range_clone = Arc::clone(&saw_if_range);
        let t_416 = std::thread::spawn(move || {
            for req_idx in 0..3 {
                let (mut s, _) = listener_416.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    headers.push(line);
                }
                if headers
                    .iter()
                    .any(|h| h.to_ascii_lowercase().starts_with("if-range:"))
                {
                    saw_if_range_clone.store(true, Ordering::SeqCst);
                }
                if req_idx == 0 {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nX-Plugin-Sha256: {sha_ok}\r\nConnection: close\r\n\r\n",
                        body_ok.len()
                    );
                    s.write_all(head.as_bytes()).unwrap();
                } else if req_idx == 1 {
                    s.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nX-Plugin-Sha256: {sha_ok}\r\nConnection: close\r\n\r\n",
                        body_ok.len()
                    );
                    s.write_all(head.as_bytes()).unwrap();
                    s.write_all(&body_ok).unwrap();
                }
            }
        });

        download_all(
            &format!("http://{addr_416}/plugins/"),
            std::slice::from_ref(&plug),
            &dir,
            1 << 20,
            true,
            false,
            None,
            &cancel,
            &|_| {},
        )
        .expect("416 should restart from byte 0 and install verified MacRoman plugin");
        let _ = t_416.join();
        assert!(saw_if_range.load(Ordering::SeqCst));
        let installed_path = dir.join("Mazzarin’s Demise");
        assert!(installed_path.is_file());
        assert!(!etag_path.exists());

        let conflicting = Plugin {
            checksum: 0xDEAD_BEEF,
            name: mandrake_rec::mac_roman::encode("mazzarin’s demise"),
            url: Vec::new(),
        };
        let conflict_err = download_all(
            "http://127.0.0.1:9/plugins/",
            &[conflicting],
            &dir,
            1 << 20,
            true,
            false,
            None,
            &cancel,
            &|_| {},
        )
        .unwrap_err();
        assert!(conflict_err.contains("overwrite"), "{conflict_err}");
        assert_eq!(fs::read(&installed_path).unwrap(), valid);

        let _ = fs::remove_dir_all(&dir);
    }
}
