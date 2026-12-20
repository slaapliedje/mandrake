use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use mandrake_common::plugin_fetch_io::{
    FetchUrlPolicy, HttpResponseHead, fetch_manifest_with_sidecar_and_cache,
    http_get_with_validated_redirects, read_bounded_stream,
};
use mandrake_common::plugin_registry::{
    MAX_REGISTRY_MANIFEST_BYTES, PluginRegistryManifest, validate_resolved_addrs,
};

pub(crate) const EMPTY_REGISTRY_URL_ERR: &str = "No curated plugin registry URL is configured. Set [plugins] registry_url in mandrake.toml or pass --plugin-registry <URL>.";

#[derive(Debug)]
pub(crate) struct SsrfSafeResolver {
    pub(crate) inner: ureq::unversioned::resolver::DefaultResolver,
    pub(crate) allow_loopback: bool,
}

impl ureq::unversioned::resolver::Resolver for SsrfSafeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let slice: Vec<std::net::SocketAddr> = addrs.iter().copied().collect();
        if let Err(reason) = validate_resolved_addrs(&slice, self.allow_loopback) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }
        Ok(addrs)
    }
}

pub(crate) fn build_fetch_agent(policy: &FetchUrlPolicy, body_timeout_secs: u64) -> ureq::Agent {
    let allow_insecure = policy.allow_insecure_loopback_http;
    let config = ureq::Agent::config_builder()
        .https_only(!allow_insecure)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(body_timeout_secs)))
        .user_agent("mandrake-plugin-fetch")
        .build();
    let resolver = SsrfSafeResolver {
        inner: ureq::unversioned::resolver::DefaultResolver::default(),
        allow_loopback: allow_insecure,
    };
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

pub(crate) fn http_get_with_redirects(
    agent: &ureq::Agent,
    initial_url: &str,
    policy: &FetchUrlPolicy,
) -> Result<(String, ureq::http::Response<ureq::Body>), String> {
    let (final_url, _head, resp) = http_get_with_validated_redirects(initial_url, policy, |url| {
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| format!("HTTP request failed for {url}: {e}"))?;
        let head = HttpResponseHead {
            status: resp.status().as_u16(),
            location: resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            content_length: resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok()),
        };
        Ok((head, resp))
    })?;
    Ok((final_url, resp))
}

pub(crate) fn read_bounded_bytes(
    mut resp: ureq::http::Response<ureq::Body>,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let content_length = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let mut reader = resp.body_mut().as_reader();
    read_bounded_stream(&mut reader, content_length, max_bytes, cancel)
}

pub(crate) fn fetch_manifest_with_policy(
    registry_url: &str,
    cache_path: Option<&Path>,
    sidecar_path: Option<&Path>,
    policy: &FetchUrlPolicy,
    force_refresh: bool,
) -> Result<PluginRegistryManifest, String> {
    fetch_manifest_with_sidecar_and_cache(
        registry_url,
        cache_path,
        sidecar_path,
        policy,
        force_refresh,
        EMPTY_REGISTRY_URL_ERR,
        mandrake_conf::parse_plugin_registry_manifest,
        |url| {
            let agent = build_fetch_agent(policy, 20);
            let (_final_url, resp) = http_get_with_redirects(&agent, url, policy)?;
            read_bounded_bytes(resp, MAX_REGISTRY_MANIFEST_BYTES as u64, None)
        },
    )
}

pub(crate) fn refresh_registry_manifest_blocking(
    registry_url: &str,
    conf_path: Option<&Path>,
    policy: &FetchUrlPolicy,
) -> Result<String, String> {
    let url = registry_url.trim();
    if url.is_empty() {
        return Err(
            "no plugin registry URL configured ([plugins] registry_url is empty)".to_owned(),
        );
    }
    let cache_path = crate::settings::plugin_registry_cache_path(conf_path, url);
    let sidecar_path = crate::settings::plugin_registry_sidecar_path(conf_path);
    if let Some(p) = &cache_path {
        let _ = fs::remove_file(p);
    }
    let manifest = fetch_manifest_with_policy(
        url,
        cache_path.as_deref(),
        sidecar_path.as_deref(),
        policy,
        true,
    )?;
    Ok(format!(
        "refreshed plugin registry ({} entries) from {url}",
        manifest.entries.len()
    ))
}
