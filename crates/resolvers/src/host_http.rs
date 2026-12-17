//! Sandboxed host-side HTTP transport used by Lua `ctx.http_get` / `ctx.http_post`.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use url::Url;

use crate::sandbox::SandboxConfig;

const RESOLVER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Error returned by the sandbox HTTP host helper.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostHttpError {
    /// Request was rejected by sandbox policy (scheme, redirects, body size, request budget).
    #[error("{0}")]
    Rejected(String),
    /// Network, DNS, TLS, or protocol failure.
    #[error("{0}")]
    Transport(String),
}

/// Response returned to Lua scripts as a table.
#[derive(Debug, Clone)]
pub struct HostHttpResponse {
    pub status: u16,
    pub body: String,
    pub final_url: String,
    pub headers: BTreeMap<String, String>,
}

pub(crate) struct HostHttp {
    config: SandboxConfig,
    requests_made: Arc<AtomicUsize>,
}

impl HostHttp {
    pub(crate) fn new(config: SandboxConfig, requests_made: Arc<AtomicUsize>) -> Self {
        Self {
            config,
            requests_made,
        }
    }

    pub(crate) fn request(
        &self,
        method: &str,
        url: &str,
        body: Option<&str>,
        headers: &[(String, String)],
    ) -> Result<HostHttpResponse, HostHttpError> {
        let count = self.requests_made.fetch_add(1, Ordering::SeqCst) + 1;
        if count > self.config.max_http_requests {
            return Err(HostHttpError::Rejected(format!(
                "per-call HTTP request limit ({}) exceeded",
                self.config.max_http_requests
            )));
        }

        for (name, value) in headers {
            validate_header(name, value)?;
        }

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(self.config.connect_timeout)
            .timeout(self.config.request_timeout)
            .redirects(0)
            .user_agent(RESOLVER_USER_AGENT)
            .build();

        let mut current_url = self.rewrite_url(url);
        let initial_origin = url_origin(&current_url);
        let mut cross_origin = false;
        let mut current_method = method.to_ascii_uppercase();
        let mut current_body = body.map(ToString::to_string);

        for hop in 0..=self.config.max_http_redirects {
            validate_url_scheme(
                &current_url,
                self.config.allow_loopback_http,
            )
            .map_err(HostHttpError::Rejected)?;

            let mut req = agent.request(&current_method, &current_url);
            for (name, value) in headers {
                if cross_origin && is_sensitive_redirect_header(name) {
                    continue;
                }
                req = req.set(name, value);
            }

            let send_result = match current_body.as_deref() {
                Some(payload) => req.send_bytes(payload.as_bytes()),
                None => req.call(),
            };

            let resp = match send_result {
                Ok(resp) => resp,
                Err(ureq::Error::Status(_, resp)) => resp,
                Err(ureq::Error::Transport(err)) => {
                    return Err(HostHttpError::Transport(err.to_string()));
                }
            };

            let status = resp.status();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(location) = resp.header("location").map(ToString::to_string) {
                    if hop >= self.config.max_http_redirects {
                        return Err(HostHttpError::Rejected(format!(
                            "redirect limit ({}) exceeded for {url}",
                            self.config.max_http_redirects
                        )));
                    }
                    let base = Url::parse(&current_url)
                        .map_err(|e| HostHttpError::Rejected(format!("invalid current URL: {e}")))?;
                    let joined = base
                        .join(&location)
                        .map_err(|e| HostHttpError::Rejected(format!("invalid redirect URL: {e}")))?;
                    let next_url = self.rewrite_url(joined.as_str());
                    if url_origin(&next_url) != initial_origin {
                        cross_origin = true;
                    }
                    current_url = next_url;
                    if status == 303
                        || (matches!(status, 301 | 302)
                            && current_method.eq_ignore_ascii_case("POST"))
                    {
                        current_method = "GET".to_string();
                        current_body = None;
                    }
                    continue;
                }
            }

            let mut response_headers = BTreeMap::new();
            for name in resp.headers_names() {
                if let Some(value) = resp.header(&name) {
                    response_headers.insert(name.to_ascii_lowercase(), value.to_string());
                }
            }

            if let Some(len) = response_headers
                .get("content-length")
                .and_then(|v| v.trim().parse::<u64>().ok())
            {
                if len > self.config.max_response_bytes as u64 {
                    return Err(HostHttpError::Rejected(format!(
                        "response body exceeds {} byte cap (content-length {len})",
                        self.config.max_response_bytes
                    )));
                }
            }

            let mut buf = Vec::new();
            let mut reader = resp
                .into_reader()
                .take(self.config.max_response_bytes as u64 + 1);
            reader
                .read_to_end(&mut buf)
                .map_err(|e| HostHttpError::Transport(format!("failed to read response body: {e}")))?;
            if buf.len() > self.config.max_response_bytes {
                return Err(HostHttpError::Rejected(format!(
                    "response body exceeds {} byte cap",
                    self.config.max_response_bytes
                )));
            }

            return Ok(HostHttpResponse {
                status,
                body: String::from_utf8_lossy(&buf).into_owned(),
                final_url: current_url,
                headers: response_headers,
            });
        }

        Err(HostHttpError::Rejected(format!(
            "redirect limit ({}) exceeded for {url}",
            self.config.max_http_redirects
        )))
    }

    fn rewrite_url(&self, url: &str) -> String {
        rewrite_url_with_map(url, &self.config.host_rewrites)
    }
}

/// Rewrites the leading origin of `url` using a test-only origin rewrite map.
pub(crate) fn rewrite_url_with_map(url: &str, rewrites: &BTreeMap<String, String>) -> String {
    for (from, to) in rewrites {
        let prefix = from.trim_end_matches('/');
        if url == prefix {
            return to.trim_end_matches('/').to_string();
        }
        if let Some(rest) = url.strip_prefix(prefix) {
            if rest.starts_with('/') || rest.starts_with('?') {
                return format!("{}{}", to.trim_end_matches('/'), rest);
            }
        }
    }
    url.to_string()
}

fn validate_header(name: &str, value: &str) -> Result<(), HostHttpError> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(HostHttpError::Rejected(format!(
            "invalid HTTP header name: {name:?}"
        )));
    }
    if value.contains(['\r', '\n', '\0']) {
        return Err(HostHttpError::Rejected(format!(
            "invalid HTTP header value for {name}"
        )));
    }
    Ok(())
}

pub(crate) fn is_loopback_url(parsed: &Url) -> bool {
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost")
                || domain.eq_ignore_ascii_case("localhost.localdomain")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub(crate) fn validate_url_scheme(url: &str, allow_loopback_http: bool) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|e| format!("invalid URL {url:?}: {e}"))?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if allow_loopback_http && is_loopback_url(&parsed) => Ok(()),
        "http" => Err(format!(
            "HTTPS is required; plain http:// URLs are rejected ({url})"
        )),
        other => Err(format!("unsupported URL scheme '{other}' ({url})")),
    }
}

fn url_origin(url: &str) -> Option<url::Origin> {
    Url::parse(url).ok().map(|parsed| parsed.origin())
}

fn is_sensitive_redirect_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization" | "cookie" | "proxy-authorization"
    )
}
