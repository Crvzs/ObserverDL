//! BYO HTTP/SOCKS5 proxy pool with DPAPI loading, credential redaction, and cooldown rotation.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use observerdl_core::dpapi::unprotect_string;
use url::{Position, Url};

const ALLOWED_SCHEMES: &[&str] = &["http", "https", "socks5", "socks5h"];

/// A validated proxy endpoint whose credentials are redacted from logs and errors.
#[derive(Clone)]
pub struct ProxyEntry {
    /// Zero-based index of this proxy within its [`ProxyPool`] (or `0` for standalone entries).
    pub id: usize,
    url: Url,
    redacted: String,
}

impl ProxyEntry {
    /// Parses and validates an HTTP, HTTPS, SOCKS5, or SOCKS5h proxy URL.
    ///
    /// Any embedded password is never included in returned errors, [`Debug`], [`Display`],
    /// or [`ProxyEntry::redacted_url`].
    pub fn parse(raw_url: &str) -> anyhow::Result<Self> {
        Self::parse_with_id(0, raw_url)
    }

    fn parse_with_id(id: usize, raw_url: &str) -> anyhow::Result<Self> {
        let trimmed = raw_url.trim();
        let safe_display = redact_raw_url(trimmed);
        let parsed = Url::parse(trimmed)
            .with_context(|| format!("invalid proxy URL '{safe_display}'"))?;

        if !ALLOWED_SCHEMES.contains(&parsed.scheme()) {
            bail!(
                "unsupported proxy scheme '{}' in '{safe_display}' (expected http, https, socks5, or socks5h)",
                parsed.scheme()
            );
        }

        let has_non_empty_host = parsed.host_str().is_some_and(|host| !host.is_empty());
        if !parsed.has_host() || !has_non_empty_host {
            bail!("proxy URL '{safe_display}' is missing a host");
        }

        let redacted = format_redacted_url(&parsed);
        Ok(Self {
            id,
            url: parsed,
            redacted,
        })
    }

    /// Returns this proxy's identifier within its pool.
    pub fn id(&self) -> usize {
        self.id
    }

    /// Returns the proxy URL with any password replaced by `<redacted>`.
    pub fn redacted_url(&self) -> String {
        self.redacted.clone()
    }

    /// Builds a [`reqwest::Proxy`] routing all traffic through this proxy endpoint.
    pub fn to_reqwest_proxy(&self) -> anyhow::Result<reqwest::Proxy> {
        reqwest::Proxy::all(self.url.as_str())
            .with_context(|| format!("failed to build reqwest proxy for '{}'", self.redacted))
    }
}

impl fmt::Debug for ProxyEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyEntry")
            .field("id", &self.id)
            .field("url", &self.redacted)
            .finish()
    }
}

impl fmt::Display for ProxyEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted)
    }
}

/// A leased proxy from [`ProxyPool`] ready to attach to an HTTP client.
#[derive(Clone)]
pub struct ProxyLease {
    entry: ProxyEntry,
}

impl ProxyLease {
    /// Returns the pool identifier of the leased proxy.
    pub fn id(&self) -> usize {
        self.entry.id
    }

    /// Returns the redacted proxy URL with any password replaced by `<redacted>`.
    pub fn redacted_url(&self) -> &str {
        &self.entry.redacted
    }

    /// Builds a [`reqwest::Proxy`] for this leased proxy.
    pub fn to_reqwest_proxy(&self) -> anyhow::Result<reqwest::Proxy> {
        self.entry.to_reqwest_proxy()
    }
}

impl fmt::Debug for ProxyLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyLease")
            .field("id", &self.entry.id)
            .field("url", &self.entry.redacted)
            .finish()
    }
}

impl fmt::Display for ProxyLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.entry.redacted)
    }
}

#[derive(Debug)]
struct ProxySlot {
    entry: ProxyEntry,
    cooldown_until: Option<Instant>,
}

impl ProxySlot {
    fn is_healthy(&self, now: Instant) -> bool {
        self.cooldown_until.is_none_or(|until| now >= until)
    }
}

#[derive(Debug)]
struct PoolState {
    cursor: usize,
    slots: Vec<ProxySlot>,
}

/// Thread-safe round-robin pool of BYO proxies with per-proxy cooldown benching.
#[derive(Debug)]
pub struct ProxyPool {
    default_cooldown: Duration,
    state: Mutex<PoolState>,
}

impl ProxyPool {
    /// Creates an empty [`ProxyPool`].
    pub fn empty() -> Arc<Self> {
        Arc::new(Self {
            default_cooldown: Duration::ZERO,
            state: Mutex::new(PoolState {
                cursor: 0,
                slots: Vec::new(),
            }),
        })
    }

    /// Builds a [`ProxyPool`] from plaintext proxy URLs.
    pub fn from_raw_urls(
        urls: &[String],
        default_cooldown: Duration,
    ) -> anyhow::Result<Arc<Self>> {
        let mut slots = Vec::with_capacity(urls.len());
        for (idx, raw) in urls.iter().enumerate() {
            let entry = ProxyEntry::parse_with_id(idx, raw)
                .with_context(|| format!("invalid proxy entry at index {idx}"))?;
            slots.push(ProxySlot {
                entry,
                cooldown_until: None,
            });
        }

        Ok(Arc::new(Self {
            default_cooldown,
            state: Mutex::new(PoolState { cursor: 0, slots }),
        }))
    }

    /// Builds a [`ProxyPool`] by decrypting Base64 Windows DPAPI proxy URL blobs.
    pub fn from_dpapi_encrypted(
        blobs: &[String],
        default_cooldown: Duration,
    ) -> anyhow::Result<Arc<Self>> {
        let mut slots = Vec::with_capacity(blobs.len());
        for (idx, blob) in blobs.iter().enumerate() {
            let plaintext = unprotect_string(blob)
                .with_context(|| format!("failed to DPAPI-decrypt proxy entry at index {idx}"))?;
            let entry = ProxyEntry::parse_with_id(idx, &plaintext)
                .with_context(|| format!("invalid decrypted proxy entry at index {idx}"))?;
            slots.push(ProxySlot {
                entry,
                cooldown_until: None,
            });
        }

        Ok(Arc::new(Self {
            default_cooldown,
            state: Mutex::new(PoolState { cursor: 0, slots }),
        }))
    }

    /// Returns `true` if the pool contains no proxy entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the total number of proxies configured in the pool.
    pub fn len(&self) -> usize {
        self.state.lock().expect("proxy pool mutex poisoned").slots.len()
    }

    /// Returns the number of proxies not currently in cooldown.
    pub fn healthy_count(&self) -> usize {
        let now = Instant::now();
        let mut state = self.state.lock().expect("proxy pool mutex poisoned");
        let mut count = 0;
        for slot in &mut state.slots {
            if slot.is_healthy(now) {
                slot.cooldown_until = None;
                count += 1;
            }
        }
        count
    }

    /// Acquires the next healthy proxy in round-robin order, or `None` if all are benched.
    pub fn acquire(&self) -> Option<ProxyLease> {
        let now = Instant::now();
        let mut state = self.state.lock().expect("proxy pool mutex poisoned");
        let len = state.slots.len();
        if len == 0 {
            return None;
        }

        let start = state.cursor % len;
        for offset in 0..len {
            let idx = (start + offset) % len;
            if state.slots[idx].is_healthy(now) {
                state.slots[idx].cooldown_until = None;
                state.cursor = (idx + 1) % len;
                return Some(ProxyLease {
                    entry: state.slots[idx].entry.clone(),
                });
            }
        }

        None
    }

    /// Places `proxy_id` into cooldown until `Instant::now() + cooldown` (or `default_cooldown`).
    pub fn report_quota_or_stall(&self, proxy_id: usize, cooldown: Option<Duration>) {
        let duration = cooldown.unwrap_or(self.default_cooldown);
        let until = Instant::now() + duration;
        let mut state = self.state.lock().expect("proxy pool mutex poisoned");
        if let Some(slot) = state.slots.iter_mut().find(|slot| slot.entry.id == proxy_id) {
            slot.cooldown_until = Some(until);
        }
    }

    /// Clears any active cooldown for `proxy_id`.
    pub fn report_success(&self, proxy_id: usize) {
        let mut state = self.state.lock().expect("proxy pool mutex poisoned");
        if let Some(slot) = state.slots.iter_mut().find(|slot| slot.entry.id == proxy_id) {
            slot.cooldown_until = None;
        }
    }
}

fn format_redacted_url(url: &Url) -> String {
    if url.password().is_none() {
        return url.as_str().to_string();
    }

    let host = url.host_str().unwrap_or("");
    let port_suffix = url.port().map_or_else(String::new, |p| format!(":{p}"));
    let tail = &url[Position::BeforePath..];
    format!(
        "{}://{}:<redacted>@{}{}{}",
        url.scheme(),
        url.username(),
        host,
        port_suffix,
        tail
    )
}

fn redact_raw_url(raw: &str) -> String {
    if raw.contains("://") {
        if let Ok(parsed) = Url::parse(raw) {
            if !parsed.cannot_be_a_base() {
                return format_redacted_url(&parsed);
            }
        }
    }

    // Best-effort authority redaction for malformed or schemeless URLs so error messages never leak passwords.
    let start = raw.find("://").map_or(0, |scheme_end| scheme_end + 3);
    let Some(at_rel) = raw[start..].rfind('@') else {
        return raw.to_string();
    };
    let userinfo = &raw[start..start + at_rel];
    let Some(colon_rel) = userinfo.find(':') else {
        return raw.to_string();
    };

    let prefix_end = start + colon_rel + 1;
    let suffix_start = start + at_rel;
    format!("{}<redacted>{}", &raw[..prefix_end], &raw[suffix_start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn types_are_send_and_sync() {
        assert_send_sync::<ProxyEntry>();
        assert_send_sync::<ProxyLease>();
        assert_send_sync::<ProxyPool>();
    }

    #[test]
    fn malformed_url_error_redacts_password() {
        for (raw, secret) in [
            ("http://alice:super-secret@", "super-secret"),
            ("alice:secret@127.0.0.1:1080", "secret"),
            ("my_user:secret@127.0.0.1:1080", "secret"),
            ("http://alice:p/ss@127.0.0.1:8080", "p/ss"),
        ] {
            let err = ProxyEntry::parse(raw).unwrap_err();
            let msg = format!("{err:#}");
            assert!(!msg.contains(secret), "leaked password in error for {raw}: {msg}");
            assert!(msg.contains("<redacted>"), "missing <redacted> in error for {raw}: {msg}");
        }
    }

    #[test]
    fn empty_pool_and_raw_urls_and_report_success() {
        let empty = ProxyPool::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.healthy_count(), 0);
        assert!(empty.acquire().is_none());

        let pool = ProxyPool::from_raw_urls(
            &[
                "http://127.0.0.1:8080".to_string(),
                "https://u:p@127.0.0.1:8443".to_string(),
            ],
            Duration::from_secs(60),
        )
        .unwrap();
        assert!(!pool.is_empty());
        assert_eq!(pool.len(), 2);

        let lease = pool.acquire().unwrap();
        assert_eq!(lease.redacted_url(), "http://127.0.0.1:8080/");
        pool.report_quota_or_stall(lease.id(), Some(Duration::from_secs(30)));
        assert_eq!(pool.healthy_count(), 1);
        pool.report_success(lease.id());
        assert_eq!(pool.healthy_count(), 2);
    }

    #[test]
    fn rejects_missing_host_or_bad_scheme() {
        assert!(ProxyEntry::parse("socks5://:1080").is_err());
        assert!(ProxyEntry::parse("socks4://127.0.0.1:1080").is_err());
    }
}
