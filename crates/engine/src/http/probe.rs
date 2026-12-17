//! Remote HTTP resource probing, filename extraction, and per-host concurrency caps.

use std::collections::HashMap;
use std::sync::Mutex;

use observerdl_core::model::EphemeralRequestHeaders;
use observerdl_core::sanitize::sanitize_filename;
use percent_encoding::percent_decode_str;
use reqwest::header::{
    ACCEPT, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
    COOKIE, ETAG, LAST_MODIFIED, RANGE, REFERER, USER_AGENT,
};
use reqwest::{RequestBuilder, Response, StatusCode};
use url::Url;

use crate::backend::TransferError;

/// Browser-compatible `User-Agent` used for general HTTP/HTTPS transfers when no
/// per-request `User-Agent` is supplied, avoiding naive WAF/CDN `403` rejections.
const HTTP_DOWNLOAD_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Metadata discovered from probing an HTTP/HTTPS resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    /// Sanitized destination filename derived from `Content-Disposition` or URL path.
    pub filename: String,
    /// Total resource length in bytes, if reported by the server.
    pub total_bytes: Option<u64>,
    /// Whether the server advertises or honors byte-range requests.
    pub supports_ranges: bool,
    /// Strong or weak `ETag` validator, if provided.
    pub etag: Option<String>,
    /// `Last-Modified` validator, if provided.
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
struct HostCapEntry {
    observed_desired: usize,
    learned_cap: Option<usize>,
}

/// Thread-safe per-host learned concurrency cap table.
///
/// Halves a host's effective concurrency cap down to a floor of `1` whenever
/// the host responds with `429 Too Many Requests` or `503 Service Unavailable`.
#[derive(Debug, Default)]
pub struct HostConnectionCaps {
    entries: Mutex<HashMap<String, HostCapEntry>>,
}

impl HostConnectionCaps {
    /// Creates an empty per-host cap table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the effective connection cap for `host` given a `desired` concurrency.
    pub fn effective_cap(&self, host: &str, desired: usize) -> usize {
        let desired = desired.max(1);
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(host.to_ascii_lowercase()).or_default();
        if desired > entry.observed_desired {
            entry.observed_desired = desired;
        }
        match entry.learned_cap {
            Some(cap) => desired.min(cap).max(1),
            None => desired,
        }
    }

    /// Records a `429`/`503` throttle event for `host`, halving its learned cap (floor `1`).
    pub fn record_throttle(&self, host: &str) -> usize {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(host.to_ascii_lowercase()).or_default();
        let baseline = match entry.learned_cap {
            Some(cap) => cap,
            None => {
                if entry.observed_desired == 0 {
                    4
                } else {
                    entry.observed_desired
                }
            }
        };
        let next = (baseline / 2).max(1);
        entry.learned_cap = Some(next);
        next
    }

    /// Burst-aware concurrency step-down for simultaneous segment workers.
    ///
    /// If `learned_cap` is already strictly below `current_live` (because a sibling worker
    /// already halved the cap moments ago during the same burst), returns that existing cap
    /// without over-collapsing it down to `1`; otherwise halves `current_live` (floor `1`).
    pub fn record_throttle_for_live(&self, host: &str, current_live: usize) -> usize {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(host.to_ascii_lowercase()).or_default();
        let live = current_live.max(1);
        if let Some(cap) = entry.learned_cap {
            if live > cap {
                return cap;
            }
        }
        let baseline = entry
            .learned_cap
            .map(|cap| cap.min(live))
            .unwrap_or(live);
        let next = (baseline / 2).max(1);
        entry.learned_cap = Some(next);
        next
    }
}

/// Applies default `User-Agent`, `Accept`, and optional ephemeral headers without persisting or logging them.
pub(crate) fn apply_ephemeral_headers(
    mut req: RequestBuilder,
    ephemeral_headers: Option<&EphemeralRequestHeaders>,
) -> RequestBuilder {
    let ua = ephemeral_headers
        .and_then(|h| h.user_agent.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(HTTP_DOWNLOAD_USER_AGENT);
    req = req.header(USER_AGENT, ua).header(ACCEPT, "*/*");

    if let Some(headers) = ephemeral_headers {
        if let Some(referer) = headers.referer.as_deref().filter(|s| !s.is_empty()) {
            req = req.header(REFERER, referer);
        }
        if let Some(cookie) = headers.cookie.as_deref().filter(|s| !s.is_empty()) {
            req = req.header(COOKIE, cookie);
        }
    }

    req
}

/// Outcome classification for [`probe_url_classified`] so proxy callers only bench
/// proxies on transport failures or quota/gateway errors rather than origin 404s.
pub(crate) enum ProbeFailure {
    RetryableProxy(TransferError),
    Fatal(TransferError),
}

/// Probes `url` using `HEAD`, falling back to `GET` with `Range: bytes=0-0` when needed.
pub async fn probe_url(
    client: &reqwest::Client,
    url: &str,
    ephemeral_headers: Option<&EphemeralRequestHeaders>,
) -> Result<ProbeResult, TransferError> {
    probe_url_classified(client, url, ephemeral_headers)
        .await
        .map_err(|failure| match failure {
            ProbeFailure::RetryableProxy(err) | ProbeFailure::Fatal(err) => err,
        })
}

pub(crate) async fn probe_url_classified(
    client: &reqwest::Client,
    url: &str,
    ephemeral_headers: Option<&EphemeralRequestHeaders>,
) -> Result<ProbeResult, ProbeFailure> {
    let head_resp = apply_ephemeral_headers(client.head(url), ephemeral_headers)
        .send()
        .await
        .map_err(|err| {
            ProbeFailure::RetryableProxy(TransferError::Network(format!(
                "HEAD probe failed: {err}"
            )))
        })?;

    let head_status = head_resp.status();
    if head_status == StatusCode::UNAUTHORIZED {
        return Err(ProbeFailure::Fatal(TransferError::AuthRequired {
            status: head_status.as_u16(),
        }));
    }
    if head_status.as_u16() == 509 {
        return Err(ProbeFailure::RetryableProxy(TransferError::QuotaExceeded));
    }

    let head_content_length = head_resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    // Fall back from HEAD to GET Range: bytes=0-0 when HEAD is disallowed/forbidden
    // (common on S3/R2/CDN pre-signed GET URLs), or when HEAD omits/zeros Content-Length
    // (common on dynamic image CDNs) or omits Accept-Ranges.
    let need_range_fallback = matches!(
        head_status,
        StatusCode::BAD_REQUEST
            | StatusCode::FORBIDDEN
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED
    ) || (head_status.is_success()
        && (head_content_length.is_none()
            || head_content_length == Some(0)
            || head_resp.headers().get(ACCEPT_RANGES).is_none()));

    if !need_range_fallback {
        if head_status == StatusCode::NO_CONTENT {
            return Err(ProbeFailure::Fatal(TransferError::Network(
                "HEAD probe returned HTTP 204 No Content".to_string(),
            )));
        }
        if !head_status.is_success() {
            let err = TransferError::Network(format!("HEAD probe returned HTTP {head_status}"));
            return Err(if head_status.is_server_error() {
                ProbeFailure::RetryableProxy(err)
            } else {
                ProbeFailure::Fatal(err)
            });
        }
        if is_html_login_response(head_resp.headers(), head_resp.url().as_str()) {
            return Err(ProbeFailure::Fatal(TransferError::LoginPageDetected));
        }
        return Ok(extract_probe_result(&head_resp, url, false));
    }

    // Drop the HEAD response before opening the fallback GET probe.
    drop(head_resp);

    let get_resp = apply_ephemeral_headers(client.get(url), ephemeral_headers)
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(|err| {
            ProbeFailure::RetryableProxy(TransferError::Network(format!(
                "GET probe failed: {err}"
            )))
        })?;

    let get_status = get_resp.status();
    if matches!(
        get_status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        return Err(ProbeFailure::Fatal(TransferError::AuthRequired {
            status: get_status.as_u16(),
        }));
    }
    if get_status.as_u16() == 509 {
        return Err(ProbeFailure::RetryableProxy(TransferError::QuotaExceeded));
    }
    if get_status == StatusCode::NO_CONTENT {
        return Err(ProbeFailure::Fatal(TransferError::Network(
            "GET probe returned HTTP 204 No Content".to_string(),
        )));
    }

    if get_status != StatusCode::PARTIAL_CONTENT
        && get_status != StatusCode::RANGE_NOT_SATISFIABLE
        && !get_status.is_success()
    {
        let err = TransferError::Network(format!("GET probe returned HTTP {get_status}"));
        return Err(if get_status.is_server_error() {
            ProbeFailure::RetryableProxy(err)
        } else {
            ProbeFailure::Fatal(err)
        });
    }

    if get_status.is_success() && is_html_login_response(get_resp.headers(), get_resp.url().as_str())
    {
        drop(get_resp);
        return Err(ProbeFailure::Fatal(TransferError::LoginPageDetected));
    }

    let result = extract_probe_result(&get_resp, url, true);
    drop(get_resp);
    Ok(result)
}

/// Heuristic for a browser-style HTML login page returned instead of a file.
///
/// Explicit attachments (`Content-Disposition`) and URLs that intentionally point
/// at `.html`/`.htm` files are left downloadable; any other `text/html` probe
/// response is treated as an authentication wall so browser catches can hand
/// the URL back to the browser once.
pub(crate) fn is_html_login_response(
    headers: &reqwest::header::HeaderMap,
    url: &str,
) -> bool {
    if headers.get(CONTENT_DISPOSITION).is_some() {
        return false;
    }
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or("").trim().to_ascii_lowercase());
    let is_html = matches!(
        content_type.as_deref(),
        Some("text/html") | Some("application/xhtml+xml")
    );
    if !is_html {
        return false;
    }
    let path = Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_ascii_lowercase())
        .unwrap_or_default();
    !(path.ends_with(".html") || path.ends_with(".htm"))
}

fn extract_probe_result(resp: &Response, original_url: &str, from_range_get: bool) -> ProbeResult {
    extract_probe_parts(
        resp.status(),
        resp.headers(),
        resp.url().as_str(),
        original_url,
        from_range_get,
    )
}

fn extract_probe_parts(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    final_url: &str,
    original_url: &str,
    from_range_get: bool,
) -> ProbeResult {
    let etag = headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let last_modified = headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let total_bytes = if status == StatusCode::PARTIAL_CONTENT
        || status == StatusCode::RANGE_NOT_SATISFIABLE
    {
        headers
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total)
    } else {
        headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    };

    let accept_ranges_bytes = headers
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("bytes"));

    let supports_ranges = if from_range_get {
        status == StatusCode::PARTIAL_CONTENT
            || (status == StatusCode::RANGE_NOT_SATISFIABLE && accept_ranges_bytes)
    } else {
        accept_ranges_bytes
    };

    let from_disposition = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);
    let raw_filename = from_disposition
        .or_else(|| filename_from_url(final_url))
        .or_else(|| filename_from_url(original_url))
        .unwrap_or_else(|| "download".to_string());
    let filename = append_extension_from_content_type(raw_filename, headers);

    ProbeResult {
        filename,
        total_bytes,
        supports_ranges,
        etag,
        last_modified,
    }
}

/// Appends a file extension inferred from `Content-Type` when `filename` lacks one
/// (e.g. CDN image URLs like `/photo-17012345?auto=format` returning `image/jpeg`).
fn append_extension_from_content_type(
    filename: String,
    headers: &reqwest::header::HeaderMap,
) -> String {
    if has_plausible_extension(&filename) {
        return filename;
    }
    let Some(ext) = content_type_extension(headers) else {
        return filename;
    };
    let stem = filename.trim_end_matches('.');
    let stem = if stem.is_empty() { "download" } else { stem };
    sanitize_filename(&format!("{stem}.{ext}"))
}

fn has_plausible_extension(filename: &str) -> bool {
    let Some((stem, ext)) = filename.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 6 {
        return false;
    }
    ext.bytes().all(|b| b.is_ascii_alphanumeric()) && ext.bytes().any(|b| b.is_ascii_alphabetic())
}

fn content_type_extension(headers: &reqwest::header::HeaderMap) -> Option<&'static str> {
    let mime = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase())?;
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/avif" => Some("avif"),
        "image/svg+xml" => Some("svg"),
        "image/bmp" => Some("bmp"),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some("ico"),
        "image/tiff" => Some("tiff"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "video/x-matroska" => Some("mkv"),
        "video/quicktime" => Some("mov"),
        "audio/mpeg" => Some("mp3"),
        "audio/flac" => Some("flac"),
        "audio/ogg" => Some("ogg"),
        "audio/wav" | "audio/x-wav" => Some("wav"),
        "audio/mp4" => Some("m4a"),
        "application/zip" | "application/x-zip-compressed" => Some("zip"),
        "application/x-7z-compressed" => Some("7z"),
        "application/vnd.rar" | "application/x-rar-compressed" => Some("rar"),
        "application/gzip" => Some("gz"),
        "application/pdf" => Some("pdf"),
        "application/x-msdownload" => Some("exe"),
        "application/x-msi" => Some("msi"),
        "text/plain" => Some("txt"),
        "application/json" => Some("json"),
        _ => None,
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_part) = header.trim().split_once('/')?;
    let total_str = total_part.trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

/// Extracts and sanitizes a filename from `Content-Disposition` (preferring RFC 5987 `filename*`).
pub(crate) fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut filename_star: Option<String> = None;
    let mut filename_plain: Option<String> = None;

    for part in split_semicolon_respecting_quotes(header) {
        let trimmed = part.trim();
        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();

        if key == "filename*" {
            let unquoted = strip_quotes(val);
            let encoded = match unquoted.splitn(3, '\'').nth(2) {
                Some(rest) => rest,
                None => unquoted.as_str(),
            };
            let decoded = percent_decode_str(encoded).decode_utf8_lossy().into_owned();
            if let Some(clean) = sanitize_leaf_candidate(&decoded) {
                filename_star = Some(clean);
            }
        } else if key == "filename" {
            let unquoted = strip_quotes(val);
            if let Some(clean) = sanitize_leaf_candidate(&unquoted) {
                filename_plain = Some(clean);
            }
        }
    }

    filename_star.or(filename_plain)
}

fn filename_from_url(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let seg = parsed.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = percent_decode_str(seg).decode_utf8_lossy().into_owned();
    sanitize_leaf_candidate(&decoded)
}

/// Strips directory prefixes so traversal payloads (e.g. `../../CON.pdf`) resolve to a single
/// leaf name before Windows reserved-name and forbidden-character sanitization.
pub(crate) fn sanitize_leaf_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let leaf = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    if leaf.is_empty() {
        return None;
    }
    let sanitized = sanitize_filename(leaf);
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

fn strip_quotes(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner.replace("\\\"", "\"")
    } else {
        trimmed.to_string()
    }
}

fn split_semicolon_respecting_quotes(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_host_connection_caps_halves_down_to_one() {
        let caps = HostConnectionCaps::new();
        assert_eq!(caps.effective_cap("Example.COM", 8), 8);
        assert_eq!(caps.effective_cap("example.com", 16), 16);

        assert_eq!(caps.record_throttle("example.com"), 8);
        assert_eq!(caps.effective_cap("example.com", 16), 8);

        assert_eq!(caps.record_throttle("EXAMPLE.COM"), 4);
        assert_eq!(caps.record_throttle("example.com"), 2);
        assert_eq!(caps.record_throttle("example.com"), 1);
        assert_eq!(caps.record_throttle("example.com"), 1);
        assert_eq!(caps.effective_cap("example.com", 8), 1);
    }

    #[test]
    fn test_host_connection_caps_halves_small_observed_desired_on_first_throttle() {
        let caps = HostConnectionCaps::new();
        assert_eq!(caps.effective_cap("small.example", 2), 2);
        assert_eq!(caps.record_throttle("small.example"), 1);
        assert_eq!(caps.effective_cap("small.example", 8), 1);
    }

    #[test]
    fn test_host_connection_caps_burst_throttle_does_not_over_collapse() {
        let caps = HostConnectionCaps::new();
        assert_eq!(caps.effective_cap("pixeldrain.com", 8), 8);
        // Three sibling workers hit 403 simultaneously while live shrinks 8 -> 7 -> 6:
        assert_eq!(caps.record_throttle_for_live("pixeldrain.com", 8), 4);
        assert_eq!(caps.record_throttle_for_live("pixeldrain.com", 7), 4);
        assert_eq!(caps.record_throttle_for_live("pixeldrain.com", 6), 4);
        assert_eq!(caps.effective_cap("pixeldrain.com", 8), 4);
        // If 4 is still too many, live == 4 halves again to 2:
        assert_eq!(caps.record_throttle_for_live("pixeldrain.com", 4), 2);
        assert_eq!(caps.effective_cap("pixeldrain.com", 8), 2);
    }

    #[test]
    fn test_range_get_probe_with_200_ok_ignores_accept_ranges_header() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(ACCEPT_RANGES, "bytes".parse().unwrap());
        headers.insert(CONTENT_LENGTH, "1024".parse().unwrap());

        let ok_probe = extract_probe_parts(
            StatusCode::OK,
            &headers,
            "https://example.com/file.bin",
            "https://example.com/file.bin",
            true,
        );
        assert!(!ok_probe.supports_ranges);
        assert_eq!(ok_probe.total_bytes, Some(1024));

        let head_probe = extract_probe_parts(
            StatusCode::OK,
            &headers,
            "https://example.com/file.bin",
            "https://example.com/file.bin",
            false,
        );
        assert!(head_probe.supports_ranges);

        let rns_probe = extract_probe_parts(
            StatusCode::RANGE_NOT_SATISFIABLE,
            &headers,
            "https://example.com/empty.bin",
            "https://example.com/empty.bin",
            true,
        );
        assert!(rns_probe.supports_ranges);
    }

    #[test]
    fn test_html_login_page_is_detected_but_html_attachments_are_allowed() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(CONTENT_TYPE, "text/html; charset=utf-8".parse().unwrap());
        assert!(is_html_login_response(
            &headers,
            "https://example.test/download"
        ));
        assert!(!is_html_login_response(
            &headers,
            "https://example.test/report.html"
        ));

        let mut attachment = headers.clone();
        attachment.insert(
            CONTENT_DISPOSITION,
            "attachment; filename=\"login.html\"".parse().unwrap(),
        );
        assert!(!is_html_login_response(
            &attachment,
            "https://example.test/download"
        ));
    }

    #[test]
    fn test_content_disposition_prefers_rfc5987_and_neutralizes_traversal() {
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.bin\"; filename*=UTF-8''my%20file%20%281%29.zip"
            )
            .as_deref(),
            Some("my file (1).zip")
        );

        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"../../CON.pdf\"")
                .as_deref(),
            Some("_CON.pdf")
        );

        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"semi;colon.txt\"")
                .as_deref(),
            Some("semi;colon.txt")
        );
    }

    #[test]
    fn test_content_type_appends_missing_extension_without_overwriting_existing() {
        let mut img_headers = reqwest::header::HeaderMap::new();
        img_headers.insert(CONTENT_TYPE, "image/jpeg".parse().unwrap());
        let probed = extract_probe_parts(
            StatusCode::OK,
            &img_headers,
            "https://images.example.test/photo-170001?auto=format",
            "https://images.example.test/photo-170001?auto=format",
            false,
        );
        assert_eq!(probed.filename, "photo-170001.jpg");

        let with_ext = extract_probe_parts(
            StatusCode::OK,
            &img_headers,
            "https://images.example.test/wallpaper.png",
            "https://images.example.test/wallpaper.png",
            false,
        );
        assert_eq!(with_ext.filename, "wallpaper.png");

        let mut zip_headers = reqwest::header::HeaderMap::new();
        zip_headers.insert(CONTENT_TYPE, "application/zip".parse().unwrap());
        let probed_zip = extract_probe_parts(
            StatusCode::OK,
            &zip_headers,
            "https://cdn.example.test/download/98765",
            "https://cdn.example.test/download/98765",
            false,
        );
        assert_eq!(probed_zip.filename, "98765.zip");
    }
}
