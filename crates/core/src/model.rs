//! Core domain types for packages, downloads, segments, and ephemeral request headers.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Unique SQLite identifier for a download package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageId(pub i64);

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Unique SQLite identifier for a single download item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DownloadId(pub i64);

impl fmt::Display for DownloadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Transfer engine backend responsible for executing a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackendKind {
    /// Dynamic segmented HTTP/HTTPS transfer backend.
    HttpSegmented,
    /// Mega public link/folder transfer backend.
    Mega,
    /// External `yt-dlp` video/audio backend.
    YtDlp,
    /// BitTorrent backend.
    Torrent,
}

impl BackendKind {
    /// Stable lowercase string representation stored in SQLite.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HttpSegmented => "http_segmented",
            Self::Mega => "mega",
            Self::YtDlp => "yt_dlp",
            Self::Torrent => "torrent",
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BackendKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "http_segmented" => Ok(Self::HttpSegmented),
            "mega" => Ok(Self::Mega),
            "yt_dlp" => Ok(Self::YtDlp),
            "torrent" => Ok(Self::Torrent),
            other => anyhow::bail!("unknown backend kind: {other}"),
        }
    }
}

/// Lifecycle state of a persisted download item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DownloadState {
    /// Waiting in the active queue.
    Queued,
    /// Collected in LinkGrabber prior to starting.
    Grabbed,
    /// Actively transferring bytes.
    Downloading,
    /// Paused by user or recovered after an unclean shutdown.
    Paused,
    /// Paused due to host bandwidth/quota limits (e.g., Mega 509).
    PausedQuota,
    /// Post-download archive extraction in progress.
    Extracting,
    /// Waiting for an archive extraction password from the user.
    PasswordNeeded,
    /// Transfer (and optional extraction) completed successfully.
    Completed,
    /// Transfer failed with an error message.
    Failed,
}

impl DownloadState {
    /// Stable lowercase string representation stored in SQLite.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Grabbed => "grabbed",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::PausedQuota => "paused_quota",
            Self::Extracting => "extracting",
            Self::PasswordNeeded => "password_needed",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for DownloadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DownloadState {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "queued" => Ok(Self::Queued),
            "grabbed" => Ok(Self::Grabbed),
            "downloading" => Ok(Self::Downloading),
            "paused" => Ok(Self::Paused),
            "paused_quota" => Ok(Self::PausedQuota),
            "extracting" => Ok(Self::Extracting),
            "password_needed" => Ok(Self::PasswordNeeded),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            other => anyhow::bail!("unknown download state: {other}"),
        }
    }
}

/// Checkpoint state of a single byte-range segment within a download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentState {
    /// Zero-based segment index.
    pub index: u32,
    /// Inclusive starting byte offset.
    pub start_byte: u64,
    /// Inclusive ending byte offset.
    pub end_byte: u64,
    /// Number of bytes durably written for this segment so far.
    pub downloaded_bytes: u64,
    /// Whether this segment has finished writing all bytes in `[start_byte, end_byte]`.
    pub done: bool,
}

/// Parameters required to insert a new package into SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPackage {
    /// Display name of the package.
    pub name: String,
    /// Destination directory where package files are saved.
    pub dest_dir: PathBuf,
    /// Whether archives in this package should be auto-extracted upon completion.
    pub auto_extract: bool,
}

/// Persisted package row loaded from SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRecord {
    /// Assigned SQLite primary key.
    pub id: PackageId,
    /// Display name of the package.
    pub name: String,
    /// Destination directory where package files are saved.
    pub dest_dir: PathBuf,
    /// Whether archives in this package should be auto-extracted upon completion.
    pub auto_extract: bool,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-modified timestamp.
    pub updated_at: String,
}

/// Parameters required to insert a new download item into SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDownload {
    /// Parent package identifier.
    pub package_id: PackageId,
    /// Source URL for the download.
    pub url: String,
    /// Initial sanitized filename.
    pub filename: String,
    /// Transfer backend assigned to this download.
    pub backend: BackendKind,
    /// Initial queue state.
    pub state: DownloadState,
    /// Known content length in bytes, if available prior to probing.
    pub total_bytes: Option<u64>,
}

/// Persisted download row loaded from SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadRecord {
    /// Assigned SQLite primary key.
    pub id: DownloadId,
    /// Parent package identifier.
    pub package_id: PackageId,
    /// Source URL for the download.
    pub url: String,
    /// Current sanitized filename.
    pub filename: String,
    /// Transfer backend assigned to this download.
    pub backend: BackendKind,
    /// Current lifecycle state.
    pub state: DownloadState,
    /// Total expected byte length, if known.
    pub total_bytes: Option<u64>,
    /// Total durably checkpointed bytes downloaded across all segments.
    pub downloaded_bytes: u64,
    /// Server `ETag` validator persisted for `If-Range` resume checks.
    pub etag: Option<String>,
    /// Server `Last-Modified` validator persisted for `If-Range` resume checks.
    pub last_modified: Option<String>,
    /// Last error message when `state == DownloadState::Failed`.
    pub error: Option<String>,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-modified timestamp.
    pub updated_at: String,
}

/// In-memory-only HTTP headers forwarded from a browser catch for a single transfer.
///
/// Intentionally does NOT implement `Serialize` or `Deserialize` so sensitive session
/// cookies are never written to SQLite, settings files, or disk caches, and redacts
/// `cookie` in `Debug` output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EphemeralRequestHeaders {
    /// Optional HTTP `Referer` header value.
    pub referer: Option<String>,
    /// Optional HTTP `User-Agent` header value.
    pub user_agent: Option<String>,
    /// Optional HTTP `Cookie` header value (never persisted or logged).
    pub cookie: Option<String>,
}

impl fmt::Debug for EphemeralRequestHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EphemeralRequestHeaders")
            .field("referer", &self.referer)
            .field("user_agent", &self.user_agent)
            .field("cookie", &self.cookie.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl EphemeralRequestHeaders {
    /// Volatile best-effort wipe of every stored header string.
    ///
    /// Called automatically on drop so cloned transfer headers are cleared as
    /// soon as a transfer completes, fails, or is cancelled.
    pub fn wipe(&mut self) {
        for slot in [&mut self.referer, &mut self.user_agent, &mut self.cookie] {
            if let Some(value) = slot.as_mut() {
                // SAFETY: `value` owns a valid mutable UTF-8 buffer; writing NUL
                // bytes keeps it valid UTF-8 and matches the volatile zeroing used
                // for archive passwords and DPAPI plaintext in `coordinator.rs`.
                unsafe {
                    for byte in value.as_bytes_mut() {
                        std::ptr::write_volatile(byte, 0);
                    }
                }
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for EphemeralRequestHeaders {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backend_kind_round_trip() {
        for kind in [
            BackendKind::HttpSegmented,
            BackendKind::Mega,
            BackendKind::YtDlp,
            BackendKind::Torrent,
        ] {
            let s = kind.as_str();
            assert_eq!(BackendKind::from_str(s).unwrap(), kind);
            assert_eq!(kind.to_string(), s);
        }
        assert!(BackendKind::from_str("invalid").is_err());
    }

    #[test]
    fn test_download_state_round_trip() {
        for state in [
            DownloadState::Queued,
            DownloadState::Grabbed,
            DownloadState::Downloading,
            DownloadState::Paused,
            DownloadState::PausedQuota,
            DownloadState::Extracting,
            DownloadState::PasswordNeeded,
            DownloadState::Completed,
            DownloadState::Failed,
        ] {
            let s = state.as_str();
            assert_eq!(DownloadState::from_str(s).unwrap(), state);
            assert_eq!(state.to_string(), s);
        }
        assert!(DownloadState::from_str("unknown").is_err());
    }

    #[test]
    fn test_ephemeral_headers_debug_handles_none_and_some_cookie() {
        let none_cookie = EphemeralRequestHeaders::default();
        let dbg_none = format!("{none_cookie:?}");
        assert!(!dbg_none.contains("<redacted>"));

        let some_cookie = EphemeralRequestHeaders {
            referer: None,
            user_agent: None,
            cookie: Some("token=xyz".into()),
        };
        let dbg_some = format!("{some_cookie:?}");
        assert!(!dbg_some.contains("token=xyz"));
        assert!(dbg_some.contains("<redacted>"));
    }

    #[test]
    fn test_ephemeral_headers_wipe_zeroes_cookie_bytes() {
        let mut headers = EphemeralRequestHeaders {
            referer: Some("https://portal.test/".into()),
            user_agent: Some("BridgeTest/1.0".into()),
            cookie: Some("session=wipe-me".into()),
        };
        let cookie_ptr = headers.cookie.as_ref().unwrap().as_ptr();
        let cookie_len = headers.cookie.as_ref().unwrap().len();
        headers.wipe();
        // SAFETY: `headers` still owns the cookie buffer until it is dropped.
        unsafe {
            let bytes = std::slice::from_raw_parts(cookie_ptr, cookie_len);
            assert!(bytes.iter().all(|byte| *byte == 0));
        }
    }
}
