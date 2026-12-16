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
