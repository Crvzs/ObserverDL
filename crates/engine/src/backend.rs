//! Transfer backend trait, request/context types, progress events, and errors.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadId, EphemeralRequestHeaders, SegmentState};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::throttle::SpeedLimiter;

/// Parameters describing a single transfer execution request.
#[derive(Debug, Clone)]
pub struct TransferRequest {
    /// Persisted download identifier in SQLite.
    pub id: DownloadId,
    /// Source URL to transfer.
    pub url: String,
    /// Destination directory where the output file will be placed.
    pub dest_dir: PathBuf,
    /// Optional explicit filename override.
    pub filename: Option<String>,
    /// Maximum number of concurrent segment connections.
    pub max_connections: usize,
    /// Minimum byte threshold before splitting a transfer into multiple segments.
    pub min_split_bytes: u64,
    /// Ephemeral browser-forwarded request headers (never persisted to disk).
    pub ephemeral_headers: Option<EphemeralRequestHeaders>,
}

/// Real-time lifecycle and progress events emitted by a [`TransferBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferEvent {
    /// Initial remote metadata discovered via probe (`HEAD`/`GET`).
    Probed {
        filename: String,
        total_bytes: Option<u64>,
        etag: Option<String>,
        last_modified: Option<String>,
        supports_ranges: bool,
    },
    /// Periodic byte progress and per-segment checkpoint snapshot.
    Progress {
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        bytes_per_sec: u64,
        segments: Vec<SegmentState>,
    },
    /// Transfer finished and output file was finalized at `final_path`.
    Completed {
        final_path: PathBuf,
        total_bytes: u64,
    },
    /// Transfer paused cleanly via cancellation token.
    Paused,
    /// Transfer paused due to host bandwidth/quota limits (e.g. Mega 509) without a healthy proxy.
    PausedQuota,
    /// Transfer terminated with a fatal or retry-exhausted error.
    Failed(TransferError),
}

/// Typed failure modes returned by [`TransferBackend::run`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    /// Server rejected credentials or session cookie (e.g. HTTP 401/403).
    #[error("authentication required (HTTP {status})")]
    AuthRequired { status: u16 },
    /// Server returned an HTML login page instead of the expected file.
    #[error("login page returned instead of a downloadable file")]
    LoginPageDetected,
    /// Remote validator (`ETag` or `Last-Modified`) changed across resume.
    #[error("remote resource changed")]
    RemoteChanged,
    /// Host bandwidth or transfer quota exceeded (e.g. Mega 509).
    #[error("quota exceeded")]
    QuotaExceeded,
    /// Server does not support byte-range requests where required.
    #[error("byte range requests are not supported")]
    RangeNotSupported,
    /// Transport, DNS, TLS, or HTTP protocol failure.
    #[error("network error: {0}")]
    Network(String),
    /// Local filesystem or SQLite I/O failure.
    #[error("I/O error: {0}")]
    Io(String),
    /// Transfer was cancelled (paused or aborted) by the caller.
    #[error("transfer cancelled")]
    Cancelled,
}

/// Shared execution context passed to [`TransferBackend::run`].
#[derive(Clone)]
pub struct TransferContext {
    /// Persistent SQLite database handle for segment and state checkpoints.
    pub db: Arc<Database>,
    /// Shared global/per-engine token-bucket bandwidth limiter.
    pub limiter: Arc<SpeedLimiter>,
    /// Cancellation signal used for cooperative pause/abort.
    pub cancel: CancellationToken,
    /// Channel for streaming [`TransferEvent`] updates to the UI/scheduler.
    pub events: mpsc::UnboundedSender<TransferEvent>,
}

impl TransferContext {
    /// Creates a new [`TransferContext`] carrying database, limiter, cancellation, and event handles.
    pub fn new(
        db: Arc<Database>,
        limiter: Arc<SpeedLimiter>,
        cancel: CancellationToken,
        events: mpsc::UnboundedSender<TransferEvent>,
    ) -> Self {
        Self {
            db,
            limiter,
            cancel,
            events,
        }
    }
}

impl fmt::Debug for TransferContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransferContext")
            .field("cancel_requested", &self.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

/// Pluggable transfer backend (HTTP segmented, Mega, yt-dlp, torrent).
#[async_trait]
pub trait TransferBackend: Send + Sync {
    /// Stable backend identifier persisted in SQLite.
    fn kind(&self) -> BackendKind;

    /// Returns `true` if this backend handles the given URL.
    fn can_handle(&self, url: &str) -> bool;

    /// Executes the transfer to completion, returning the finalized local file path.
    async fn run(
        &self,
        req: TransferRequest,
        ctx: TransferContext,
    ) -> Result<PathBuf, TransferError>;
}

fn normalized_relative_parts(raw: &str) -> Vec<&str> {
    raw.split(['/', '\\'])
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != ".." && !seg.contains(':'))
        .collect()
}

/// Extracts the normalized `/`-separated relative parent directory prefix from a persisted
/// `downloads.filename` value (e.g. `"Disc_01\\track.zip"` -> `Some("Disc_01")`).
pub(crate) fn relative_parent_prefix(persisted_filename: &str) -> Option<String> {
    let parts = normalized_relative_parts(persisted_filename);
    if parts.len() > 1 {
        Some(parts[..parts.len() - 1].join("/"))
    } else {
        None
    }
}

/// Combines any relative parent directory prefix from `existing_filename` with the updated `leaf`
/// filename so nested package-relative paths in SQLite `downloads.filename` are never stripped.
pub(crate) fn persisted_filename_with_leaf(existing_filename: Option<&str>, leaf: &str) -> String {
    match existing_filename.and_then(relative_parent_prefix) {
        Some(prefix) => format!("{prefix}/{leaf}"),
        None => leaf.to_string(),
    }
}

/// Compares a persisted SQLite `downloads.filename` against an expected relative path, normalizing
/// `/` and `\` directory separators so Windows and POSIX paths match cleanly during resume checks.
pub(crate) fn persisted_filename_matches(recorded: &str, expected: &str) -> bool {
    let rec_parts = normalized_relative_parts(recorded);
    let exp_parts = normalized_relative_parts(expected);
    !rec_parts.is_empty() && rec_parts == exp_parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_persisted_filename_helpers_preserve_nested_parents() {
        assert_eq!(
            persisted_filename_with_leaf(Some(r"Disc_01\track.zip"), "track.zip"),
            "Disc_01/track.zip"
        );
        assert_eq!(
            persisted_filename_with_leaf(Some("Disc_01/track.zip"), "track (1).zip"),
            "Disc_01/track (1).zip"
        );
        assert_eq!(
            persisted_filename_with_leaf(Some(r"Season_1\Disc_01/track.zip"), "probed.zip"),
            "Season_1/Disc_01/probed.zip"
        );
        assert_eq!(
            persisted_filename_with_leaf(Some("pending"), "track.zip"),
            "track.zip"
        );
        assert_eq!(persisted_filename_with_leaf(None, "track.zip"), "track.zip");

        assert!(persisted_filename_matches(
            r"Disc_01\track.zip",
            "Disc_01/track.zip"
        ));
        assert!(persisted_filename_matches(
            "Disc_01/track.zip",
            "Disc_01/track.zip"
        ));
        assert!(!persisted_filename_matches(
            "Disc_01/other.zip",
            "Disc_01/track.zip"
        ));
        assert!(!persisted_filename_matches("track.zip", "Disc_01/track.zip"));
        assert!(!persisted_filename_matches("", "track.zip"));
    }
}
