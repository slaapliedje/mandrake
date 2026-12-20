use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mandrake_common::plugin_registry::{
    is_disallowed_ssrf_ip, is_loopback_host, parse_http_url, validate_resolved_addrs,
};
use serde_json::{Value, json};

use crate::bagrada_api::key_store::{DeviceKey, normalize_title_slug};
use crate::bagrada_api::types::{
    ApiSession, ApprovedTitle, DEFAULT_BAGRADA_RANK_SERVER_BASE, LinkPollOutcome, LinkStart,
    StatusInstance,
};
use crate::updater::{CURRENT_VERSION, read_bounded_response};

pub const MAX_ACCOUNT_API_BYTES: u64 = 512 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RECV_RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const RECV_BODY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountApiError {
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    RateLimited(String),
    HttpStatus { status: u16, message: String },
    InvalidUrl(String),
    Transport(String),
    Decode(String),
}

impl AccountApiError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized(_))
    }

    fn from_status(status: u16, body: &[u8]) -> Self {
        let extracted = extract_api_error_message(body);
        match status {
            401 => Self::Unauthorized(
                extracted.unwrap_or_else(|| "Device key was rejected or revoked.".to_owned()),
            ),
            403 => Self::Forbidden(
                extracted.unwrap_or_else(|| "Access refused by Bagrada server.".to_owned()),
            ),
            404 => Self::NotFound(
                extracted
                    .unwrap_or_else(|| "Requested Bagrada API resource was not found.".to_owned()),
            ),
            429 => Self::RateLimited(extracted.unwrap_or_else(|| {
                "Too many requests; please wait a moment and try again.".to_owned()
            })),
            _ => Self::HttpStatus {
                status,
                message: extracted
                    .unwrap_or_else(|| format!("Bagrada server returned HTTP {status}.")),
            },
        }
    }
}

impl fmt::Display for AccountApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized(msg)
            | Self::Forbidden(msg)
            | Self::NotFound(msg)
            | Self::RateLimited(msg)
            | Self::InvalidUrl(msg)
            | Self::Transport(msg)
            | Self::Decode(msg) => f.write_str(msg),
            Self::HttpStatus { status, message } => {
                write!(f, "Bagrada API error (HTTP {status}): {message}")
            }
        }
    }
}

impl std::error::Error for AccountApiError {}

pub fn extract_api_error_message(body: &[u8]) -> Option<String> {
    let val: Value = serde_json::from_slice(body).ok()?;
    let obj = val.as_object()?;
    for key in ["message", "error"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub fn normalize_rank_server_base_url(raw: &str) -> Result<(String, bool), AccountApiError> {
    let candidate = {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            DEFAULT_BAGRADA_RANK_SERVER_BASE
        } else {
            trimmed
        }
    };
    if candidate.contains('?') || candidate.contains('#') {
        return Err(AccountApiError::InvalidUrl(
            "Bagrada rank-server base URL must not include a query string or fragment.".to_owned(),
        ));
    }
    let parsed = parse_http_url(candidate).map_err(|e| {
        AccountApiError::InvalidUrl(format!("Invalid Bagrada rank-server URL: {e}"))
    })?;
    let loopback = is_loopback_host(&parsed.host);
    match parsed.scheme.as_str() {
        "https" => {
            if !loopback
                && let Ok(ip) = parsed.host.parse::<IpAddr>()
                && is_disallowed_ssrf_ip(ip)
            {
                return Err(AccountApiError::InvalidUrl(format!(
                    "Refused Bagrada rank-server URL pointing to private or reserved IP `{ip}`."
                )));
            }
        }
        "http" if loopback => {}
        _ => {
            return Err(AccountApiError::InvalidUrl(
                "Bagrada rank-server URL must use https:// (http:// is only permitted for loopback testing)."
                    .to_owned(),
            ));
        }
    }

    let mut clean = candidate.trim_end_matches('/').to_owned();
    if let Some(stripped) = clean.strip_suffix("/api/public") {
        clean = stripped.trim_end_matches('/').to_owned();
    }
    Ok((clean, loopback))
}

#[derive(Debug)]
pub(crate) struct SsrfSafeResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_loopback: bool,
}

impl SsrfSafeResolver {
    pub(crate) fn new(allow_loopback: bool) -> Self {
        Self {
            inner: ureq::unversioned::resolver::DefaultResolver::default(),
            allow_loopback,
        }
    }
}

impl ureq::unversioned::resolver::Resolver for SsrfSafeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let slice: Vec<SocketAddr> = addrs.iter().copied().collect();
        if let Err(reason) = validate_resolved_addrs(&slice, self.allow_loopback) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }
        Ok(addrs)
    }
}

fn build_account_agent(allow_loopback_http: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(!allow_loopback_http)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(RECV_RESPONSE_TIMEOUT))
        .timeout_recv_body(Some(RECV_BODY_TIMEOUT))
        .user_agent(format!("mandrake-launcher/{CURRENT_VERSION}"))
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        SsrfSafeResolver::new(allow_loopback_http),
    )
}

pub struct AccountClient {
    base_url: String,
    allow_loopback: bool,
    agent: ureq::Agent,
}

impl AccountClient {
    pub fn new(raw_base_url: &str) -> Result<Self, AccountApiError> {
        let (base_url, allow_loopback) = normalize_rank_server_base_url(raw_base_url)?;
        let agent = build_account_agent(allow_loopback);
        Ok(Self {
            base_url,
            allow_loopback,
            agent,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn allows_loopback(&self) -> bool {
        self.allow_loopback
    }

    fn endpoint(&self, suffix: &str) -> String {
        format!("{}{suffix}", self.base_url)
    }

    pub fn list_titles(&self) -> Result<Vec<ApprovedTitle>, AccountApiError> {
        let url = self.endpoint("/api/public/api/v1/titles");
        let mut resp = self.agent.get(&url).call().map_err(|e| {
            AccountApiError::Transport(format!("Failed to fetch Bagrada titles: {e}"))
        })?;
        let status = resp.status().as_u16();
        let body = read_bounded_response(&mut resp, MAX_ACCOUNT_API_BYTES)
            .map_err(AccountApiError::Transport)?;
        if status != 200 {
            return Err(AccountApiError::from_status(status, &body));
        }
        ApprovedTitle::parse_list_json(&body).map_err(AccountApiError::Decode)
    }

    pub fn instances(&self) -> Result<Vec<StatusInstance>, AccountApiError> {
        let url = self.endpoint("/api/public/metaserver-status/v2");
        let mut resp = self.agent.get(&url).call().map_err(|e| {
            AccountApiError::Transport(format!("Failed to fetch Bagrada room status: {e}"))
        })?;
        let status = resp.status().as_u16();
        let body = read_bounded_response(&mut resp, MAX_ACCOUNT_API_BYTES)
            .map_err(AccountApiError::Transport)?;
        if status != 200 {
            return Err(AccountApiError::from_status(status, &body));
        }
        StatusInstance::parse_list_json(&body).map_err(AccountApiError::Decode)
    }

    pub fn start_link(
        &self,
        raw_title: &str,
        device_name: &str,
    ) -> Result<LinkStart, AccountApiError> {
        let title = normalize_title_slug(raw_title).map_err(AccountApiError::InvalidUrl)?;
        let clean_name: String = device_name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let effective_name = if clean_name.trim().is_empty() {
            "Mandrake Launcher"
        } else {
            clean_name.trim()
        };
        let payload = serde_json::to_vec(&json!({
            "title": title,
            "name": effective_name,
        }))
        .map_err(|e| AccountApiError::Decode(e.to_string()))?;

        let url = self.endpoint("/api/public/api/v1/link/start");
        let mut resp = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(payload.as_slice())
            .map_err(|e| {
                AccountApiError::Transport(format!("Failed to start Bagrada account link: {e}"))
            })?;
        let status = resp.status().as_u16();
        let body = read_bounded_response(&mut resp, MAX_ACCOUNT_API_BYTES)
            .map_err(AccountApiError::Transport)?;
        if status != 200 {
            return Err(AccountApiError::from_status(status, &body));
        }
        let parsed = LinkStart::parse_json(&body).map_err(AccountApiError::Decode)?;
        if parsed.device_code.trim().is_empty() || parsed.user_code.trim().is_empty() {
            return Err(AccountApiError::Decode(
                "Bagrada link/start response was missing device_code or user_code.".to_owned(),
            ));
        }
        Ok(parsed)
    }

    pub fn poll_link(&self, device_code: &str) -> Result<LinkPollOutcome, AccountApiError> {
        let code = device_code.trim();
        if code.is_empty() {
            return Err(AccountApiError::InvalidUrl(
                "Device code cannot be empty.".to_owned(),
            ));
        }
        let payload = serde_json::to_vec(&json!({ "device_code": code }))
            .map_err(|e| AccountApiError::Decode(e.to_string()))?;
        let url = self.endpoint("/api/public/api/v1/link/poll");
        let mut resp = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(payload.as_slice())
            .map_err(|e| {
                AccountApiError::Transport(format!("Failed to poll Bagrada link status: {e}"))
            })?;
        let status = resp.status().as_u16();
        let body = read_bounded_response(&mut resp, MAX_ACCOUNT_API_BYTES)
            .map_err(AccountApiError::Transport)?;

        match status {
            200 => {
                let val: Value = serde_json::from_slice(&body)
                    .map_err(|e| AccountApiError::Decode(format!("Invalid link/poll JSON: {e}")))?;
                let obj = val.as_object().ok_or_else(|| {
                    AccountApiError::Decode("Invalid link/poll JSON: expected object.".to_owned())
                })?;
                let status_str = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                match status_str {
                    "pending" => Ok(LinkPollOutcome::Pending),
                    "linked" => {
                        let key = obj
                            .get("device_key")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        if key.is_empty() {
                            return Err(AccountApiError::Decode(
                                "Bagrada link/poll returned linked status without a device_key."
                                    .to_owned(),
                            ));
                        }
                        let user_id = obj.get("user_id").and_then(Value::as_u64).unwrap_or(0);
                        let device_id = obj.get("device_id").and_then(Value::as_u64).unwrap_or(0);
                        let title = obj
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        Ok(LinkPollOutcome::Linked {
                            device_key: key,
                            user_id,
                            device_id,
                            title,
                        })
                    }
                    "expired" => Ok(LinkPollOutcome::Expired),
                    "refused" => {
                        let msg = extract_api_error_message(&body)
                            .unwrap_or_else(|| "Account link was refused.".to_owned());
                        Ok(LinkPollOutcome::Refused(msg))
                    }
                    other => Err(AccountApiError::Decode(format!(
                        "Unexpected link/poll status `{other}`."
                    ))),
                }
            }
            410 => Ok(LinkPollOutcome::Expired),
            403 => Ok(LinkPollOutcome::Refused(
                extract_api_error_message(&body)
                    .unwrap_or_else(|| "Account link was refused.".to_owned()),
            )),
            _ => Err(AccountApiError::from_status(status, &body)),
        }
    }

    pub fn new_session(&self, device_key: &DeviceKey) -> Result<ApiSession, AccountApiError> {
        let url = self.endpoint("/api/public/api/v1/session");
        let auth = format!("Bearer {}", device_key.as_str());
        let mut resp = self
            .agent
            .post(&url)
            .header("Authorization", &auth)
            .send(&[] as &[u8])
            .map_err(|e| {
                AccountApiError::Transport(format!("Failed to request Bagrada session token: {e}"))
            })?;
        let status = resp.status().as_u16();
        let body = read_bounded_response(&mut resp, MAX_ACCOUNT_API_BYTES)
            .map_err(AccountApiError::Transport)?;
        if status != 200 {
            return Err(AccountApiError::from_status(status, &body));
        }
        let session = ApiSession::parse_json(&body).map_err(AccountApiError::Decode)?;
        if session.token.trim().is_empty() {
            return Err(AccountApiError::Decode(
                "Bagrada session response was missing token.".to_owned(),
            ));
        }
        Ok(session)
    }
}

pub fn default_device_install_name() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let clean: String = val.chars().filter(|c| !c.is_control()).take(40).collect();
            let trimmed = clean.trim();
            if !trimmed.is_empty() {
                return format!("Mandrake ({trimmed})");
            }
        }
    }
    "Mandrake Launcher".to_owned()
}
