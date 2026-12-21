//! Strict native-messaging framing and request/response schema.
//!
//! Chrome and Firefox native-messaging hosts exchange 4-byte little-endian
//! length-prefixed UTF-8 JSON over `stdio`. The same framing is reused for the
//! local Windows named pipe between `observerdl-native-host.exe` and the
//! desktop app. Frames larger than 1 MiB are rejected before allocation.
//!
//! Ephemeral browser headers (`Referer`, `User-Agent`, `Cookie`) are held in
//! memory only, redacted in `Debug` output, and volatile-wiped on drop.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use observerdl_core::branding;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use url::Url;

/// Maximum accepted native-messaging / pipe frame payload (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Lifetime of a one-time browser bypass token issued after `401`/`403`/login.
pub const BYPASS_TTL_SECS: u64 = 60;

/// Errors produced by native-messaging framing or strict validation.
#[derive(Debug)]
pub enum FrameError {
    /// Underlying I/O failure.
    Io(io::Error),
    /// Frame length prefix exceeded [`MAX_FRAME_BYTES`].
    TooLarge { length: usize, limit: usize },
    /// A frame ended before its declared payload was fully read.
    Truncated,
    /// A zero-length frame was received.
    EmptyFrame,
    /// JSON serialization or deserialization failed.
    Json(String),
    /// Request validation failed.
    Validation(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::TooLarge { length, limit } => {
                write!(f, "frame is {length} bytes, exceeding the {limit}-byte limit")
            }
            Self::Truncated => f.write_str("truncated native-messaging frame"),
            Self::EmptyFrame => f.write_str("empty native-messaging frame"),
            Self::Json(err) => write!(f, "invalid JSON: {err}"),
            Self::Validation(err) => f.write_str(err),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Volatile best-effort wipe of a string buffer used for ephemeral secrets.
pub fn wipe_string(secret: &mut str) {
    // SAFETY: `secret` is a valid mutable UTF-8 buffer; zeroing bytes yields a
    // valid UTF-8 string and matches the wipe strategy used for passwords.
    unsafe {
        for byte in secret.as_bytes_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Volatile best-effort wipe of a byte buffer (e.g. serialized cookie frames).
pub fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid mutable reference from the slice.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Request sent from the browser extension through `native-host` to the app.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeRequest {
    /// Health check used by the extension popup.
    Ping,
    /// Raises and focuses the running desktop window (single-instance handoff).
    FocusWindow,
    /// Direct `downloads.onCreated` catch that auto-starts immediately.
    CatchDownload {
        /// Validated `http://` or `https://` download URL.
        url: String,
        /// Optional suggested filename from the browser download item.
        #[serde(default)]
        filename: Option<String>,
        /// Optional ephemeral HTTP `Referer` header.
        #[serde(default)]
        referer: Option<String>,
        /// Optional ephemeral HTTP `User-Agent` header.
        #[serde(default)]
        user_agent: Option<String>,
        /// Optional ephemeral single-URL session `Cookie` header (never logged).
        #[serde(default)]
        cookie: Option<String>,
    },
    /// Right-click *Send to ObserverDL* links staged in Grabber.
    GrabLinks {
        /// One or more `http://` or `https://` links to stage.
        urls: Vec<String>,
        /// Optional originating page URL.
        #[serde(default)]
        page_url: Option<String>,
    },
}

impl fmt::Debug for BridgeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ping => f.write_str("Ping"),
            Self::FocusWindow => f.write_str("FocusWindow"),
            Self::CatchDownload {
                url,
                filename,
                referer,
                user_agent,
                cookie,
            } => f
                .debug_struct("CatchDownload")
                .field("url", url)
                .field("filename", filename)
                .field("referer", referer)
                .field("user_agent", user_agent)
                .field("cookie", &cookie.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::GrabLinks { urls, page_url } => f
                .debug_struct("GrabLinks")
                .field("urls", urls)
                .field("page_url", page_url)
                .finish(),
        }
    }
}

impl Drop for BridgeRequest {
    fn drop(&mut self) {
        if let Self::CatchDownload {
            referer,
            user_agent,
            cookie,
            ..
        } = self
        {
            for slot in [referer, user_agent, cookie] {
                if let Some(value) = slot.as_mut() {
                    wipe_string(value);
                }
            }
        }
    }
}

/// Response or event sent from the app through `native-host` to the extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeResponse {
    /// Reply to [`BridgeRequest::Ping`].
    Pong {
        /// Native-host/app version string.
        version: String,
        /// Branding display name (`ObserverDL`).
        app_name: String,
    },
    /// Request was accepted and is being auto-started or staged.
    Accepted {
        /// `"catch"` for direct auto-start downloads, `"grab"` for Grabber staging.
        mode: String,
        /// Assigned SQLite download id for direct catches.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        download_id: Option<i64>,
        /// Count of links routed to the Grabber.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staged_count: Option<usize>,
    },
    /// The browser must handle this URL once (login/`401`/`403`/HTML login page).
    BypassRequired {
        /// Download URL that needs the browser's authenticated session.
        url: String,
        /// Short-lived one-time token.
        token: String,
        /// Plain-English reason (never includes cookies).
        reason: String,
        /// Token lifetime in seconds.
        ttl_secs: u64,
    },
    /// Request was rejected cleanly; the browser download should continue untouched.
    Rejected {
        /// Plain-English rejection reason (never includes cookies).
        reason: String,
    },
}

impl BridgeResponse {
    /// Builds a `Pong` response with the current version and branding.
    pub fn pong() -> Self {
        Self::Pong {
            version: env!("CARGO_PKG_VERSION").to_string(),
            app_name: branding::APP_NAME.to_string(),
        }
    }

    /// Builds an `Accepted` response for an auto-started browser catch.
    pub fn accepted_catch(download_id: i64) -> Self {
        Self::Accepted {
            mode: "catch".to_string(),
            download_id: Some(download_id),
            staged_count: None,
        }
    }

    /// Builds an `Accepted` response for `GrabLinks` staging.
    pub fn accepted_grab(staged_count: usize) -> Self {
        Self::Accepted {
            mode: "grab".to_string(),
            download_id: None,
            staged_count: Some(staged_count),
        }
    }

    /// Builds a `BypassRequired` event with a fresh one-time token.
    pub fn bypass_required(url: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::BypassRequired {
            url: url.into(),
            token: generate_bypass_token(),
            reason: reason.into(),
            ttl_secs: BYPASS_TTL_SECS,
        }
    }

    /// Builds a `Rejected` response.
    pub fn rejected(reason: impl Into<String>) -> Self {
        Self::Rejected {
            reason: reason.into(),
        }
    }
}

/// Encodes a JSON payload with its 4-byte little-endian length prefix.
pub fn encode_frame_bytes(payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge {
            length: payload.len(),
            limit: MAX_FRAME_BYTES,
        });
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Serializes `value` to JSON and prepends the 4-byte little-endian length prefix.
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, FrameError> {
    let payload = serde_json::to_vec(value).map_err(|err| FrameError::Json(err.to_string()))?;
    encode_frame_bytes(&payload)
}

/// Writes a length-prefixed JSON frame to a synchronous writer and flushes it.
pub fn write_frame_sync<W: Write, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<(), FrameError> {
    let frame = encode_frame(value)?;
    writer.write_all(&frame).map_err(FrameError::Io)?;
    writer.flush().map_err(FrameError::Io)?;
    Ok(())
}

/// Writes a length-prefixed JSON frame to an async writer and flushes it.
pub async fn write_frame_async<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<(), FrameError> {
    let frame = encode_frame(value)?;
    writer.write_all(&frame).await.map_err(FrameError::Io)?;
    writer.flush().await.map_err(FrameError::Io)?;
    Ok(())
}

/// Writes a raw payload as a length-prefixed frame to an async writer.
pub async fn write_payload_async<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), FrameError> {
    let frame = encode_frame_bytes(payload)?;
    writer.write_all(&frame).await.map_err(FrameError::Io)?;
    writer.flush().await.map_err(FrameError::Io)?;
    Ok(())
}

fn parse_length_prefix(length: u32) -> Result<usize, FrameError> {
    let length = length as usize;
    if length == 0 {
        return Err(FrameError::EmptyFrame);
    }
    if length > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge {
            length,
            limit: MAX_FRAME_BYTES,
        });
    }
    Ok(length)
}

fn map_read_exact(err: io::Error) -> FrameError {
    if err.kind() == io::ErrorKind::UnexpectedEof {
        FrameError::Truncated
    } else {
        FrameError::Io(err)
    }
}

/// Reads one length-prefixed frame synchronously.
///
/// Returns `Ok(None)` on a clean EOF at a frame boundary, `Err(FrameError::Truncated)`
/// if EOF occurs mid-frame, and rejects frames larger than [`MAX_FRAME_BYTES`]
/// before allocating the payload buffer.
pub fn read_frame_sync<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>, FrameError> {
    let mut len_buf = [0u8; 4];
    let mut filled = 0usize;
    while filled < len_buf.len() {
        match reader.read(&mut len_buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(FrameError::Truncated);
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(FrameError::Io(err)),
        }
    }
    let length = parse_length_prefix(u32::from_le_bytes(len_buf))?;
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).map_err(map_read_exact)?;
    Ok(Some(payload))
}

/// Async counterpart to [`read_frame_sync`].
pub async fn read_frame_async<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, FrameError> {
    let mut len_buf = [0u8; 4];
    let mut filled = 0usize;
    while filled < len_buf.len() {
        match reader.read(&mut len_buf[filled..]).await {
            Ok(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(FrameError::Truncated);
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(FrameError::Io(err)),
        }
    }
    let length = parse_length_prefix(u32::from_le_bytes(len_buf))?;
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(map_read_exact)?;
    Ok(Some(payload))
}

/// Parses and strictly validates a request JSON payload.
pub fn parse_request_json(bytes: &[u8]) -> Result<BridgeRequest, String> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(format!(
            "message exceeds the {MAX_FRAME_BYTES}-byte limit"
        ));
    }
    let request: BridgeRequest = serde_json::from_slice(bytes)
        .map_err(|err| format!("invalid request JSON: {err}"))?;
    validate_request(&request)?;
    Ok(request)
}

/// Validates that `raw` is an absolute `http://` or `https://` URL with a host.
pub fn validate_http_url(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    if raw.len() > 16 * 1024 {
        return Err("URL is too long".to_string());
    }
    if raw
        .bytes()
        .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
    {
        return Err("URL contains forbidden control characters".to_string());
    }
    let parsed = Url::parse(raw).map_err(|_| "URL is not a valid absolute URL".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "unsupported URL scheme `{other}`; only http and https are allowed"
            ));
        }
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("URL must include a host".to_string());
    }
    Ok(())
}

fn validate_header_value(name: &str, value: &str) -> Result<(), String> {
    if value.len() > 64 * 1024 {
        return Err(format!("{name} header is too large"));
    }
    if value
        .bytes()
        .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
    {
        return Err(format!(
            "{name} header contains forbidden CR, LF, or NUL characters"
        ));
    }
    Ok(())
}

/// Validates every field of a bridge request.
pub fn validate_request(request: &BridgeRequest) -> Result<(), String> {
    match request {
        BridgeRequest::Ping | BridgeRequest::FocusWindow => Ok(()),
        BridgeRequest::CatchDownload {
            url,
            filename,
            referer,
            user_agent,
            cookie,
        } => {
            validate_http_url(url)?;
            if let Some(name) = filename {
                if name.len() > 1024 {
                    return Err("filename is too long".to_string());
                }
                if name
                    .bytes()
                    .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
                {
                    return Err("filename contains forbidden control characters".to_string());
                }
            }
            for (label, value) in [
                ("Referer", referer.as_deref()),
                ("User-Agent", user_agent.as_deref()),
                ("Cookie", cookie.as_deref()),
            ] {
                if let Some(value) = value {
                    validate_header_value(label, value)?;
                }
            }
            Ok(())
        }
        BridgeRequest::GrabLinks { urls, page_url } => {
            if urls.is_empty() {
                return Err("GrabLinks requires at least one URL".to_string());
            }
            if urls.len() > 512 {
                return Err("GrabLinks contains too many URLs".to_string());
            }
            for url in urls {
                validate_http_url(url)?;
            }
            if let Some(page_url) = page_url {
                validate_http_url(page_url)?;
            }
            Ok(())
        }
    }
}

/// Derives the 32-character `a`–`p` Chromium extension ID from a base64 SPKI `"key"`.
pub fn chromium_extension_id_from_key(key_base64: &str) -> Result<String, String> {
    use base64::Engine as _;

    let trimmed = key_base64.trim();
    if trimmed.is_empty() {
        return Err("manifest key is empty".to_string());
    }
    let der = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|err| format!("manifest key is not valid base64: {err}"))?;
    if der.is_empty() {
        return Err("manifest key decoded to zero bytes".to_string());
    }
    let digest = Sha256::digest(&der);
    let mut id = String::with_capacity(32);
    for byte in &digest[..16] {
        id.push((b'a' + (byte >> 4)) as char);
        id.push((b'a' + (byte & 0x0f)) as char);
    }
    Ok(id)
}

/// Generates a fresh cryptographically random short-lived one-time bypass token.
pub fn generate_bypass_token() -> String {
    let mut bytes = [0u8; 16];
    let filled = os_random_bytes(&mut bytes);
    if !filled {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let pid = u64::from(std::process::id());
        let stack_probe = 0u8;
        let address = (&stack_probe as *const u8) as usize as u64;

        let mut hasher = Sha256::new();
        hasher.update(nanos.to_le_bytes());
        hasher.update(pid.to_le_bytes());
        hasher.update(counter.to_le_bytes());
        hasher.update(address.to_le_bytes());
        let digest = hasher.finalize();
        bytes.copy_from_slice(&digest[..16]);
    }

    let mut token = String::with_capacity(32);
    for byte in &bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut token, "{byte:02x}");
    }
    token
}

fn os_random_bytes(dest: &mut [u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        // SAFETY: `dest` is a valid mutable byte slice of length `dest.len()`.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                dest.as_mut_ptr(),
                dest.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        status == 0
    }
    #[cfg(not(windows))]
    {
        let _ = dest;
        false
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn frame_with_length(length: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = length.to_le_bytes().to_vec();
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn framing_round_trip_and_clean_eof() {
        let request = BridgeRequest::GrabLinks {
            urls: vec!["https://example.test/file.zip".into()],
            page_url: Some("https://example.test/".into()),
        };
        let mut buffer = Vec::new();
        write_frame_sync(&mut buffer, &request).unwrap();
        let length = u32::from_le_bytes(buffer[..4].try_into().unwrap()) as usize;
        assert_eq!(length, buffer.len() - 4);

        let mut cursor = Cursor::new(buffer);
        let payload = read_frame_sync(&mut cursor).unwrap().unwrap();
        let decoded: BridgeRequest = serde_json::from_slice(&payload).unwrap();
        assert!(matches!(decoded, BridgeRequest::GrabLinks { .. }));
        assert!(read_frame_sync(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn framing_rejects_truncated_prefix_payload_and_empty_frames() {
        let mut prefix = Cursor::new(vec![1u8, 0]);
        assert!(matches!(
            read_frame_sync(&mut prefix),
            Err(FrameError::Truncated)
        ));

        let mut payload = Cursor::new(frame_with_length(10, b"tiny"));
        assert!(matches!(
            read_frame_sync(&mut payload),
            Err(FrameError::Truncated)
        ));

        let mut empty = Cursor::new(frame_with_length(0, b""));
        assert!(matches!(
            read_frame_sync(&mut empty),
            Err(FrameError::EmptyFrame)
        ));
    }

    #[test]
    fn framing_rejects_oversized_frames_before_allocating() {
        let mut oversized = Cursor::new((MAX_FRAME_BYTES as u32 + 1).to_le_bytes().to_vec());
        match read_frame_sync(&mut oversized) {
            Err(FrameError::TooLarge { length, limit }) => {
                assert_eq!(length, MAX_FRAME_BYTES + 1);
                assert_eq!(limit, MAX_FRAME_BYTES);
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }

        let mut huge = vec![b'x'; MAX_FRAME_BYTES + 1];
        assert!(matches!(
            encode_frame_bytes(&huge),
            Err(FrameError::TooLarge { .. })
        ));
        wipe_bytes(&mut huge);
        assert!(huge.iter().all(|byte| *byte == 0));
    }

    #[tokio::test]
    async fn async_framing_matches_sync_round_trip() {
        let response = BridgeResponse::pong();
        let mut buffer = Vec::new();
        write_frame_async(&mut buffer, &response).await.unwrap();
        let mut cursor = Cursor::new(buffer);
        let payload = read_frame_async(&mut cursor).await.unwrap().unwrap();
        let decoded: BridgeResponse = serde_json::from_slice(&payload).unwrap();
        assert_eq!(decoded, response);
        assert!(read_frame_async(&mut cursor).await.unwrap().is_none());
    }

    #[test]
    fn validation_rejects_bad_urls_headers_and_unknown_types() {
        for bad in [
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "ftp://example.test/file",
            "https://",
            "not a url",
        ] {
            assert!(
                validate_http_url(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
        assert!(validate_http_url("http://example.test/a.bin").is_ok());
        assert!(validate_http_url("https://example.test/a.bin?x=1").is_ok());

        let bad_header = serde_json::json!({
            "type": "catch_download",
            "url": "https://example.test/a.bin",
            "cookie": "sid=1\r\nX-Injected: yes"
        });
        let err = parse_request_json(bad_header.to_string().as_bytes()).unwrap_err();
        assert!(err.contains("CR, LF, or NUL"), "unexpected error: {err}");

        let nul_header = serde_json::json!({
            "type": "catch_download",
            "url": "https://example.test/a.bin",
            "referer": "https://example.test/\0"
        });
        assert!(parse_request_json(nul_header.to_string().as_bytes()).is_err());

        let unknown = br#"{"type":"eval_script","code":"1"}"#;
        assert!(parse_request_json(unknown).is_err());

        let empty_grab = br#"{"type":"grab_links","urls":[]}"#;
        assert!(parse_request_json(empty_grab).is_err());

        let oversized = vec![b'a'; MAX_FRAME_BYTES + 1];
        assert!(parse_request_json(&oversized).is_err());
    }

    #[test]
    fn debug_output_redacts_cookie_values() {
        let request: BridgeRequest = serde_json::from_str(
            r#"{
                "type": "catch_download",
                "url": "https://example.test/secret.zip",
                "referer": "https://example.test/",
                "user_agent": "TestAgent/1.0",
                "cookie": "session=super-secret-token"
            }"#,
        )
        .unwrap();
        let debug = format!("{request:?}");
        assert!(!debug.contains("super-secret-token"));
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains("https://example.test/secret.zip"));
    }

    #[test]
    fn wipe_string_zeroes_owned_cookie_buffer() {
        let mut owned = String::from("session=wipe-me");
        let owned_ptr = owned.as_ptr();
        let len = owned.len();
        wipe_string(&mut owned);
        // SAFETY: `owned` still owns the buffer until it is dropped at test end.
        unsafe {
            let slice = std::slice::from_raw_parts(owned_ptr, len);
            assert!(slice.iter().all(|byte| *byte == 0));
        }
    }

    #[test]
    fn bypass_tokens_are_non_empty_and_distinct() {
        let a = generate_bypass_token();
        let b = generate_bypass_token();
        assert_eq!(a.len(), 32);
        assert_eq!(b.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|ch| ch.is_ascii_hexdigit()));
    }
}
