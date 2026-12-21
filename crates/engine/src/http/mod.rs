//! Dynamic segmented HTTP/HTTPS transfer backend with crash-safe SQLite resume.

pub mod probe;
pub mod scheduler;
pub mod writer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use observerdl_core::model::{BackendKind, DownloadState, SegmentState};
use observerdl_core::sanitize::to_windows_long_path;
use reqwest::header::{IF_RANGE, RANGE};
use reqwest::StatusCode;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::backend::{
    persisted_filename_matches, persisted_filename_with_leaf, TransferBackend, TransferContext,
    TransferError, TransferEvent, TransferRequest,
};
use crate::proxy::{ProxyLease, ProxyPool};

use self::probe::{
    apply_ephemeral_headers, is_html_login_response, probe_url, probe_url_classified,
    sanitize_leaf_candidate, HostConnectionCaps, ProbeFailure, ProbeResult,
};
use self::scheduler::SegmentScheduler;
use self::writer::PartFileWriter;

pub(crate) const MAX_IO_RETRIES_PER_SEGMENT: usize = 8;
const MAX_THROTTLE_RETRIES_TOTAL: usize = 32;
const MAX_REMOTE_RESTARTS: usize = 2;
pub(crate) const CHECKPOINT_INTERVAL: Duration = Duration::from_millis(250);

/// Builds a `reqwest::Client` configured for raw byte-range transfers (`no_gzip` + `no_deflate`).
pub(crate) fn build_transfer_client(proxy: Option<&ProxyLease>) -> Result<reqwest::Client, TransferError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(10))
        .no_gzip()
        .no_deflate();
    if let Some(lease) = proxy {
        let reqwest_proxy = lease
            .to_reqwest_proxy()
            .map_err(|err| TransferError::Network(format!("invalid proxy configuration: {err}")))?;
        builder = builder.proxy(reqwest_proxy);
    }
    builder
        .build()
        .map_err(|err| TransferError::Network(format!("failed to build HTTP client: {err}")))
}

/// Thread-safe cache of `reqwest::Client` instances keyed by [`ProxyPool`] slot ID.
#[derive(Debug, Default)]
pub(crate) struct ProxyClientCache {
    clients: Mutex<HashMap<usize, reqwest::Client>>,
}

impl ProxyClientCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get_or_build(&self, lease: &ProxyLease) -> Result<reqwest::Client, TransferError> {
        {
            let guard = self
                .clients
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(client) = guard.get(&lease.id()) {
                return Ok(client.clone());
            }
        }

        let built = build_transfer_client(Some(lease))?;
        let mut guard = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.entry(lease.id()).or_insert(built).clone())
    }
}

/// HTTP/HTTPS transfer backend supporting dynamic range splitting, adaptive host
/// connection capping, `If-Range` validation, optional BYO proxy rotation, and crash-safe `.part` persistence.
pub struct HttpSegmentedBackend {
    client: reqwest::Client,
    proxy_clients: Arc<ProxyClientCache>,
    proxy_pool: Option<Arc<ProxyPool>>,
    host_caps: Arc<HostConnectionCaps>,
}

impl HttpSegmentedBackend {
    /// Creates a new [`HttpSegmentedBackend`] without a proxy pool.
    pub fn new() -> Self {
        Self::with_proxy_pool(None)
    }

    /// Creates an [`HttpSegmentedBackend`] that optionally routes requests through `pool`
    /// (typically gated by `Settings::proxy_pool_apply_to_http`).
    pub fn with_proxy_pool(pool: Option<Arc<ProxyPool>>) -> Self {
        let client = build_transfer_client(None).unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            proxy_clients: Arc::new(ProxyClientCache::new()),
            proxy_pool: pool,
            host_caps: Arc::new(HostConnectionCaps::new()),
        }
    }

    /// Runs a quick metadata/auth probe for a browser-caught URL using the backend's HTTP client.
    pub async fn probe_for_catch(
        &self,
        url: &str,
        ephemeral_headers: Option<&observerdl_core::model::EphemeralRequestHeaders>,
    ) -> Result<ProbeResult, TransferError> {
        probe_url(&self.client, url, ephemeral_headers).await
    }
}

impl Default for HttpSegmentedBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
enum SegmentedOutcome {
    Completed,
    RangeIgnored,
    RemoteChanged,
}

#[derive(Debug)]
enum WorkerFailure {
    RemoteChanged,
    Fatal(TransferError),
}

#[async_trait]
impl TransferBackend for HttpSegmentedBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::HttpSegmented
    }

    fn can_handle(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
    }

    async fn run(
        &self,
        req: TransferRequest,
        ctx: TransferContext,
    ) -> Result<PathBuf, TransferError> {
        let result = self.run_inner(&req, &ctx).await;
        match &result {
            Ok(_) => {}
            Err(TransferError::Cancelled) => {
                let _ = ctx
                    .db
                    .update_download_state(req.id, DownloadState::Paused, None);
                let _ = ctx.events.send(TransferEvent::Paused);
            }
            Err(err) => {
                let _ = ctx.db.update_download_state(
                    req.id,
                    DownloadState::Failed,
                    Some(&err.to_string()),
                );
                let _ = ctx.events.send(TransferEvent::Failed(err.clone()));
            }
        }
        result
    }
}

impl HttpSegmentedBackend {
    async fn run_inner(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
    ) -> Result<PathBuf, TransferError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        let existing_dl = ctx
            .db
            .get_download(req.id)
            .map_err(|err| TransferError::Io(format!("failed to load download record: {err}")))?;
        let saved_segments = ctx
            .db
            .load_segments(req.id)
            .map_err(|err| TransferError::Io(format!("failed to load saved segments: {err}")))?;

        let mut force_fresh = false;
        let mut next_probe: Option<ProbeResult> = None;

        for restart_idx in 0..=MAX_REMOTE_RESTARTS {
            let probe = match next_probe.take() {
                Some(p) => p,
                None => tokio::select! {
                    biased;
                    _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                    res = self.probe_with_optional_proxy(req) => res?,
                },
            };

            let _ = ctx.events.send(TransferEvent::Probed {
                filename: probe.filename.clone(),
                total_bytes: probe.total_bytes,
                etag: probe.etag.clone(),
                last_modified: probe.last_modified.clone(),
                supports_ranges: probe.supports_ranges,
            });

            let filename = match req.filename.as_deref().and_then(sanitize_leaf_candidate) {
                Some(explicit) => {
                    if observerdl_core::sanitize::split_filename_extension(&explicit)
                        .1
                        .is_none()
                    {
                        if let (_, Some(probed_ext)) =
                            observerdl_core::sanitize::split_filename_extension(&probe.filename)
                        {
                            format!("{explicit}{probed_ext}")
                        } else {
                            explicit
                        }
                    } else {
                        explicit
                    }
                }
                None => probe.filename.clone(),
            };
            let existing_filename = existing_dl.as_ref().map(|rec| rec.filename.as_str());
            let persisted_filename = persisted_filename_with_leaf(existing_filename, &filename);

            let final_path = req.dest_dir.join(&filename);
            let part_path = req.dest_dir.join(format!("{filename}.part"));

            let part_len_matches = probe.total_bytes.is_some_and(|total_bytes| {
                std::fs::metadata(to_windows_long_path(&part_path))
                    .is_ok_and(|m| m.is_file() && m.len() == total_bytes)
            });

            let can_resume = !force_fresh
                && restart_idx == 0
                && !saved_segments.is_empty()
                && probe.supports_ranges
                && part_len_matches
                && existing_dl.as_ref().is_some_and(|rec| {
                    persisted_filename_matches(&rec.filename, &persisted_filename)
                        && rec.total_bytes == probe.total_bytes
                        && (rec.etag.is_some() || rec.last_modified.is_some())
                        && rec.etag == probe.etag
                        && rec.last_modified == probe.last_modified
                });

            if !can_resume && !saved_segments.is_empty() {
                ctx.db
                    .save_segments(req.id, &[], 0)
                    .map_err(|err| TransferError::Io(format!("failed to reset segments: {err}")))?;
            }

            let writer = if can_resume {
                PartFileWriter::open_or_create(&part_path, probe.total_bytes)
                    .map_err(|err| TransferError::Io(format!("failed to open .part file: {err}")))?
            } else {
                let writer = PartFileWriter::open_or_create(&part_path, None).map_err(|err| {
                    TransferError::Io(format!("failed to create .part file: {err}"))
                })?;
                writer.set_len(0).map_err(|err| {
                    TransferError::Io(format!("failed to truncate stale .part file: {err}"))
                })?;
                drop(writer);
                PartFileWriter::open_or_create(&part_path, probe.total_bytes).map_err(|err| {
                    TransferError::Io(format!("failed to initialize .part file: {err}"))
                })?
            };
            let writer = Arc::new(writer);

            ctx.db
                .replace_download_probe_metadata(
                    req.id,
                    probe.total_bytes,
                    probe.etag.as_deref(),
                    probe.last_modified.as_deref(),
                    Some(&persisted_filename),
                )
                .map_err(|err| {
                    TransferError::Io(format!("failed to update download metadata: {err}"))
                })?;

            ctx.db
                .update_download_state(req.id, DownloadState::Downloading, None)
                .map_err(|err| {
                    TransferError::Io(format!("failed to update download state: {err}"))
                })?;

            if probe.supports_ranges {
                if let Some(total_bytes) = probe.total_bytes.filter(|n| *n > 0) {
                    let initial_segments = if can_resume {
                        Some(saved_segments.clone())
                    } else {
                        None
                    };
                    match self
                        .run_segmented(
                            req,
                            ctx,
                            &probe,
                            total_bytes,
                            initial_segments,
                            Arc::clone(&writer),
                        )
                        .await?
                    {
                        SegmentedOutcome::Completed => {
                            writer.flush_all().map_err(|err| {
                                TransferError::Io(format!("failed to flush .part file: {err}"))
                            })?;
                            drop(writer);
                            return self
                                .finish_transfer(
                                    req,
                                    ctx,
                                    &part_path,
                                    &final_path,
                                    total_bytes,
                                    existing_filename,
                                )
                                .await;
                        }
                        SegmentedOutcome::RangeIgnored => {
                            ctx.db.save_segments(req.id, &[], 0).map_err(|err| {
                                TransferError::Io(format!("failed to reset segments: {err}"))
                            })?;
                            writer.set_len(0).map_err(|err| {
                                TransferError::Io(format!("failed to reset .part file: {err}"))
                            })?;
                        }
                        SegmentedOutcome::RemoteChanged => {
                            let new_probe = tokio::select! {
                                biased;
                                _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                                res = self.probe_with_optional_proxy(req) => res?,
                            };
                            let unchanged = new_probe.etag == probe.etag
                                && new_probe.last_modified == probe.last_modified
                                && new_probe.total_bytes == probe.total_bytes;
                            if unchanged {
                                ctx.db.save_segments(req.id, &[], 0).map_err(|err| {
                                    TransferError::Io(format!("failed to reset segments: {err}"))
                                })?;
                                writer.set_len(0).map_err(|err| {
                                    TransferError::Io(format!("failed to reset .part file: {err}"))
                                })?;
                            } else {
                                drop(writer);
                                let _ = ctx.db.save_segments(req.id, &[], 0);
                                force_fresh = true;
                                next_probe = Some(new_probe);
                                continue;
                            }
                        }
                    }
                }
            }

            // When probing reported 0 bytes (e.g. dynamic image CDNs returning Content-Length: 0
            // on HEAD/probe), still perform a real GET without forcing a 0-byte expectation.
            let stream_probe = if probe.total_bytes == Some(0) {
                ProbeResult {
                    total_bytes: None,
                    ..probe.clone()
                }
            } else {
                probe.clone()
            };
            let total_written = self
                .run_single_stream(req, ctx, &stream_probe, &writer)
                .await?;
            writer.flush_all().map_err(|err| {
                TransferError::Io(format!("failed to flush streamed .part file: {err}"))
            })?;
            drop(writer);
            return self
                .finish_transfer(
                    req,
                    ctx,
                    &part_path,
                    &final_path,
                    total_written,
                    existing_filename,
                )
                .await;
        }

        Err(TransferError::RemoteChanged)
    }

    async fn finish_transfer(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        part_path: &std::path::Path,
        final_path: &std::path::Path,
        total_bytes: u64,
        existing_filename: Option<&str>,
    ) -> Result<PathBuf, TransferError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        let finalized = PartFileWriter::finalize_rename(part_path, final_path)
            .map_err(|err| TransferError::Io(format!("failed to finalize .part rename: {err}")))?;

        let final_name = finalized
            .file_name()
            .and_then(|n| n.to_str())
            .map(|leaf| persisted_filename_with_leaf(existing_filename, leaf));

        ctx.db
            .update_download_metadata(req.id, Some(total_bytes), None, None, final_name.as_deref())
            .map_err(|err| {
                TransferError::Io(format!("failed to persist final download metadata: {err}"))
            })?;

        ctx.db
            .update_download_state(req.id, DownloadState::Completed, None)
            .map_err(|err| {
                TransferError::Io(format!("failed to mark download completed: {err}"))
            })?;

        let _ = ctx.events.send(TransferEvent::Completed {
            final_path: finalized.clone(),
            total_bytes,
        });

        Ok(finalized)
    }

    async fn run_segmented(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        probe: &ProbeResult,
        total_bytes: u64,
        saved_segments: Option<Vec<SegmentState>>,
        writer: Arc<PartFileWriter>,
    ) -> Result<SegmentedOutcome, TransferError> {
        let host = Url::parse(&req.url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
            .unwrap_or_else(|| "default".to_string());

        let desired_workers = req.max_connections.clamp(1, 32);
        let initial_workers = self.host_caps.effective_cap(&host, desired_workers);

        let scheduler = Arc::new(match saved_segments {
            Some(segs) => SegmentScheduler::from_saved(segs, req.min_split_bytes),
            None => SegmentScheduler::new(total_bytes, req.min_split_bytes, initial_workers),
        });

        if scheduler.is_all_done() {
            return Ok(SegmentedOutcome::Completed);
        }

        let if_range = select_if_range_validator(probe);
        let internal_cancel = CancellationToken::new();
        let pool_live = Arc::new(Mutex::new(initial_workers));
        let throttle_retries = Arc::new(AtomicUsize::new(0));
        let last_proxy_error = Arc::new(Mutex::new(None));

        let mut join_set: JoinSet<Result<(), WorkerFailure>> = JoinSet::new();
        for _ in 0..initial_workers {
            let worker_ctx = WorkerParams {
                client: self.client.clone(),
                proxy_clients: Arc::clone(&self.proxy_clients),
                proxy_pool: self.proxy_pool.clone(),
                last_proxy_error: Arc::clone(&last_proxy_error),
                url: req.url.clone(),
                host: host.clone(),
                ephemeral_headers: req.ephemeral_headers.clone(),
                if_range: if_range.clone(),
                scheduler: Arc::clone(&scheduler),
                writer: Arc::clone(&writer),
                host_caps: Arc::clone(&self.host_caps),
                limiter: Arc::clone(&ctx.limiter),
                parent_cancel: ctx.cancel.clone(),
                internal_cancel: internal_cancel.clone(),
                pool_live: Arc::clone(&pool_live),
                throttle_retries: Arc::clone(&throttle_retries),
            };
            join_set.spawn(run_segment_worker(worker_ctx));
        }

        let mut tick = tokio::time::interval(CHECKPOINT_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;

        let mut last_tick_at = Instant::now();
        let mut last_bytes = scheduler.total_downloaded();
        let mut first_error: Option<WorkerFailure> = None;

        while !join_set.is_empty() {
            tokio::select! {
                joined = join_set.join_next() => {
                    match joined {
                        Some(Ok(Ok(()))) => {}
                        Some(Ok(Err(err))) => {
                            if first_error.is_none() {
                                first_error = Some(err);
                                internal_cancel.cancel();
                            }
                        }
                        Some(Err(join_err)) => {
                            if first_error.is_none() {
                                first_error = Some(WorkerFailure::Fatal(TransferError::Io(
                                    format!("worker task panicked: {join_err}"),
                                )));
                                internal_cancel.cancel();
                            }
                        }
                        None => break,
                    }
                }
                _ = tick.tick() => {
                    if let Err(err) = flush_and_checkpoint(
                        req.id,
                        ctx,
                        &writer,
                        &scheduler,
                        Some(total_bytes),
                        &mut last_tick_at,
                        &mut last_bytes,
                    ) {
                        if first_error.is_none() {
                            first_error = Some(WorkerFailure::Fatal(err));
                            internal_cancel.cancel();
                        }
                    }
                }
            }
        }

        let final_checkpoint = flush_and_checkpoint(
            req.id,
            ctx,
            &writer,
            &scheduler,
            Some(total_bytes),
            &mut last_tick_at,
            &mut last_bytes,
        );

        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        if let Some(err) = first_error {
            return match err {
                WorkerFailure::RemoteChanged => {
                    if if_range.is_none() {
                        Ok(SegmentedOutcome::RangeIgnored)
                    } else {
                        Ok(SegmentedOutcome::RemoteChanged)
                    }
                }
                WorkerFailure::Fatal(e) => Err(e),
            };
        }

        final_checkpoint?;

        if !scheduler.is_all_done() {
            return Err(TransferError::Network(
                "download workers exited before all byte ranges completed".to_string(),
            ));
        }

        Ok(SegmentedOutcome::Completed)
    }

    async fn probe_with_optional_proxy(
        &self,
        req: &TransferRequest,
    ) -> Result<ProbeResult, TransferError> {
        let Some(pool) = self.proxy_pool.as_ref().filter(|p| !p.is_empty()) else {
            return probe_url(&self.client, &req.url, req.ephemeral_headers.as_ref()).await;
        };

        let max_attempts = pool.len().saturating_mul(2).max(1);
        let mut last_err: Option<TransferError> = None;
        for _ in 0..max_attempts {
            let Some(lease) = pool.acquire() else {
                return Err(last_err.unwrap_or(TransferError::QuotaExceeded));
            };
            let client = self.proxy_clients.get_or_build(&lease)?;
            match probe_url_classified(&client, &req.url, req.ephemeral_headers.as_ref()).await {
                Ok(probe) => {
                    pool.report_success(lease.id());
                    return Ok(probe);
                }
                Err(ProbeFailure::RetryableProxy(err)) => {
                    pool.report_quota_or_stall(lease.id(), None);
                    last_err = Some(err);
                }
                Err(ProbeFailure::Fatal(err)) => return Err(err),
            }
        }

        Err(last_err.unwrap_or(TransferError::QuotaExceeded))
    }

    async fn run_single_stream(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        probe: &ProbeResult,
        writer: &PartFileWriter,
    ) -> Result<u64, TransferError> {
        let mut last_err: Option<TransferError> = None;
        let active_pool = self.proxy_pool.as_ref().filter(|p| !p.is_empty());
        let max_attempts = active_pool
            .map(|p| p.len().saturating_mul(2).max(MAX_IO_RETRIES_PER_SEGMENT))
            .unwrap_or(MAX_IO_RETRIES_PER_SEGMENT);

        for attempt in 0..=max_attempts {
            if ctx.cancel.is_cancelled() {
                return Err(TransferError::Cancelled);
            }

            if attempt > 0 {
                writer.set_len(0).map_err(|err| {
                    TransferError::Io(format!("failed to reset .part for retry: {err}"))
                })?;
                if active_pool.is_none() {
                    let backoff = backoff_duration(attempt - 1);
                    tokio::select! {
                        biased;
                        _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                        _ = tokio::time::sleep(backoff) => {}
                    }
                }
            }

            let (req_client, active_lease) = if let Some(pool) = active_pool {
                let Some(lease) = pool.acquire() else {
                    return Err(last_err.unwrap_or(TransferError::QuotaExceeded));
                };
                let client = self.proxy_clients.get_or_build(&lease)?;
                (client, Some(lease))
            } else {
                (self.client.clone(), None)
            };

            let resp = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                res = apply_ephemeral_headers(req_client.get(&req.url), req.ephemeral_headers.as_ref()).send() => {
                    match res {
                        Ok(r) => r,
                        Err(err) => {
                            let net_err = TransferError::Network(format!("stream request failed: {err}"));
                            if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                                pool.report_quota_or_stall(lease.id(), None);
                            }
                            last_err = Some(net_err);
                            continue;
                        }
                    }
                }
            };

            let status = resp.status();
            if status.as_u16() == 509 {
                if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                    pool.report_quota_or_stall(lease.id(), None);
                    last_err = Some(TransferError::QuotaExceeded);
                    continue;
                }
                return Err(TransferError::QuotaExceeded);
            }
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Err(TransferError::AuthRequired {
                    status: status.as_u16(),
                });
            }
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ) {
                if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                    pool.report_quota_or_stall(lease.id(), None);
                }
                last_err = Some(TransferError::Network(format!("HTTP {status}")));
                continue;
            }
            if status.is_server_error() {
                if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                    pool.report_quota_or_stall(lease.id(), None);
                }
                last_err = Some(TransferError::Network(format!("HTTP {status}")));
                continue;
            }
            if status == StatusCode::NO_CONTENT {
                return Err(TransferError::Network(
                    "server returned HTTP 204 No Content".to_string(),
                ));
            }
            if !status.is_success() {
                return Err(TransferError::Network(format!(
                    "unexpected HTTP {status} during stream"
                )));
            }
            if is_html_login_response(resp.headers(), resp.url().as_str()) {
                return Err(TransferError::LoginPageDetected);
            }
            if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                pool.report_success(lease.id());
            }

            let mut offset = 0u64;
            let mut last_emit = Instant::now();
            let mut last_bytes = 0u64;
            let mut stream = resp.bytes_stream();
            let mut stream_failed = false;

            loop {
                let next_item = tokio::select! {
                    biased;
                    _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                    item = stream.next() => item,
                };

                match next_item {
                    None => break,
                    Some(Err(err)) => {
                        last_err = Some(TransferError::Network(format!("stream read error: {err}")));
                        stream_failed = true;
                        break;
                    }
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        tokio::select! {
                            biased;
                            _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                            _ = ctx.limiter.acquire(chunk.len()) => {}
                        }

                        writer.write_at(offset, &chunk).map_err(|err| {
                            TransferError::Io(format!("failed writing stream chunk: {err}"))
                        })?;
                        offset += chunk.len() as u64;

                        if last_emit.elapsed() >= CHECKPOINT_INTERVAL {
                            let elapsed = last_emit.elapsed().as_secs_f64().max(0.001);
                            let bps = ((offset - last_bytes) as f64 / elapsed) as u64;
                            let seg = vec![SegmentState {
                                index: 0,
                                start_byte: 0,
                                end_byte: offset.saturating_sub(1),
                                downloaded_bytes: offset,
                                done: false,
                            }];
                            writer
                                .flush_all()
                                .map_err(|e| TransferError::Io(e.to_string()))?;
                            ctx.db
                                .save_segments(req.id, &seg, offset)
                                .map_err(|e| TransferError::Io(e.to_string()))?;
                            let _ = ctx.events.send(TransferEvent::Progress {
                                downloaded_bytes: offset,
                                total_bytes: probe.total_bytes,
                                bytes_per_sec: bps,
                                segments: seg,
                            });
                            last_emit = Instant::now();
                            last_bytes = offset;
                        }
                    }
                }
            }

            if stream_failed {
                if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                    pool.report_quota_or_stall(lease.id(), None);
                }
                continue;
            }

            if let Some(expected) = probe.total_bytes {
                if offset < expected {
                    if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                        pool.report_quota_or_stall(lease.id(), None);
                    }
                    last_err = Some(TransferError::Network(format!(
                        "stream ended prematurely at {offset} of {expected} bytes"
                    )));
                    continue;
                }
            }

            let final_seg = if offset > 0 {
                vec![SegmentState {
                    index: 0,
                    start_byte: 0,
                    end_byte: offset - 1,
                    downloaded_bytes: offset,
                    done: true,
                }]
            } else {
                Vec::new()
            };
            writer
                .flush_all()
                .map_err(|e| TransferError::Io(e.to_string()))?;
            ctx.db
                .save_segments(req.id, &final_seg, offset)
                .map_err(|e| TransferError::Io(e.to_string()))?;
            return Ok(offset);
        }

        Err(last_err.unwrap_or_else(|| {
            TransferError::Network("single-stream download exhausted retries".to_string())
        }))
    }
}

struct WorkerParams {
    client: reqwest::Client,
    proxy_clients: Arc<ProxyClientCache>,
    proxy_pool: Option<Arc<ProxyPool>>,
    last_proxy_error: Arc<Mutex<Option<TransferError>>>,
    url: String,
    host: String,
    ephemeral_headers: Option<observerdl_core::model::EphemeralRequestHeaders>,
    if_range: Option<String>,
    scheduler: Arc<SegmentScheduler>,
    writer: Arc<PartFileWriter>,
    host_caps: Arc<HostConnectionCaps>,
    limiter: Arc<crate::throttle::SpeedLimiter>,
    parent_cancel: CancellationToken,
    internal_cancel: CancellationToken,
    pool_live: Arc<Mutex<usize>>,
    throttle_retries: Arc<AtomicUsize>,
}

async fn run_segment_worker(params: WorkerParams) -> Result<(), WorkerFailure> {
    let mut io_failures_on_segment = 0usize;
    let mut proxy_rotations_on_segment = 0usize;
    let mut last_seg_index: Option<u32> = None;

    loop {
        if params.parent_cancel.is_cancelled() || params.internal_cancel.is_cancelled() {
            return Ok(());
        }

        let Some(work) = params.scheduler.next_work() else {
            let mut live = params
                .pool_live
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if params.scheduler.has_pending() {
                continue;
            }
            *live = live.saturating_sub(1);
            return Ok(());
        };

        if last_seg_index != Some(work.index) {
            io_failures_on_segment = 0;
            proxy_rotations_on_segment = 0;
            last_seg_index = Some(work.index);
        }

        let mut current_offset = work.resume_from;
        let current_end = work.end_byte.load(Ordering::SeqCst);
        if current_offset > current_end {
            params.scheduler.mark_done(work.index);
            continue;
        }

        let active_pool = params.proxy_pool.as_ref().filter(|p| !p.is_empty());
        let (req_client, active_lease) = if let Some(pool) = active_pool {
            let Some(lease) = pool.acquire() else {
                params.scheduler.requeue_remaining(work.index);
                let fallback = params
                    .last_proxy_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                    .unwrap_or(TransferError::QuotaExceeded);
                return Err(WorkerFailure::Fatal(fallback));
            };
            let client = params.proxy_clients.get_or_build(&lease).map_err(|err| {
                params.scheduler.requeue_remaining(work.index);
                WorkerFailure::Fatal(err)
            })?;
            (client, Some(lease))
        } else {
            (params.client.clone(), None)
        };

        let mut req_builder = apply_ephemeral_headers(
            req_client.get(&params.url),
            params.ephemeral_headers.as_ref(),
        )
        .header(RANGE, format!("bytes={current_offset}-{current_end}"));

        if let Some(validator) = &params.if_range {
            req_builder = req_builder.header(IF_RANGE, validator);
        }

        let resp = tokio::select! {
            biased;
            _ = params.parent_cancel.cancelled() => {
                params.scheduler.requeue_remaining(work.index);
                return Ok(());
            }
            _ = params.internal_cancel.cancelled() => {
                params.scheduler.requeue_remaining(work.index);
                return Ok(());
            }
            res = req_builder.send() => match res {
                Ok(r) => r,
                Err(err) => {
                    params.scheduler.requeue_remaining(work.index);
                    let net_err = TransferError::Network(format!(
                        "segment {} request failed: {err}",
                        work.index
                    ));
                    handle_http_retry_or_proxy_rotate(
                        &params,
                        active_pool,
                        active_lease.as_ref(),
                        &mut io_failures_on_segment,
                        &mut proxy_rotations_on_segment,
                        net_err,
                    )
                    .await?;
                    continue;
                }
            }
        };

        let status = resp.status();
        if status.as_u16() == 509 {
            params.scheduler.requeue_remaining(work.index);
            if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                rotate_http_proxy_or_fail(
                    pool,
                    lease,
                    &params.last_proxy_error,
                    &mut proxy_rotations_on_segment,
                    TransferError::QuotaExceeded,
                )?;
                continue;
            }
            return Err(WorkerFailure::Fatal(TransferError::QuotaExceeded));
        }

        if status == StatusCode::UNAUTHORIZED {
            params.scheduler.requeue_remaining(work.index);
            return Err(WorkerFailure::Fatal(TransferError::AuthRequired {
                status: status.as_u16(),
            }));
        }

        // Many hosters/CDNs (e.g. Pixeldrain, Nginx limit_conn, Cloudflare) enforce a
        // per-IP concurrent connection limit by returning HTTP 403 once too many parallel
        // segment workers open at once, even though probing already succeeded. Step down
        // concurrency smoothly when multiple workers are active, and only fail as
        // AuthRequired(403) if a single connection still receives 403.
        let is_concurrency_403 = if status == StatusCode::FORBIDDEN {
            let live_now = *params
                .pool_live
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if live_now > 1 {
                true
            } else if params.throttle_retries.load(Ordering::SeqCst) > 0
                && io_failures_on_segment < 3
            {
                // Allow a brief grace retry after retiring excess workers so closing
                // server-side sockets settle before declaring a fatal 403.
                io_failures_on_segment += 1;
                params.scheduler.requeue_remaining(work.index);
                sleep_with_cancel(
                    &params.parent_cancel,
                    &params.internal_cancel,
                    Duration::from_millis(350 * io_failures_on_segment as u64),
                )
                .await;
                continue;
            } else {
                params.scheduler.requeue_remaining(work.index);
                return Err(WorkerFailure::Fatal(TransferError::AuthRequired {
                    status: status.as_u16(),
                }));
            }
        } else {
            false
        };

        if is_concurrency_403
            || matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            )
        {
            if !is_concurrency_403 {
                if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
                    params.scheduler.requeue_remaining(work.index);
                    rotate_http_proxy_or_fail(
                        pool,
                        lease,
                        &params.last_proxy_error,
                        &mut proxy_rotations_on_segment,
                        TransferError::Network(format!("HTTP {status} via proxy")),
                    )?;
                    continue;
                }
            }

            params.scheduler.requeue_remaining(work.index);
            let retry_num = params.throttle_retries.fetch_add(1, Ordering::SeqCst) + 1;
            if retry_num > MAX_THROTTLE_RETRIES_TOTAL {
                return Err(WorkerFailure::Fatal(TransferError::Network(format!(
                    "HTTP {status} persisted after {retry_num} throttle retries"
                ))));
            }

            let should_retire = {
                let mut live = params
                    .pool_live
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let new_cap = params.host_caps.record_throttle_for_live(&params.host, *live);
                if *live > new_cap && *live > 1 {
                    *live -= 1;
                    true
                } else {
                    false
                }
            };
            if should_retire {
                return Ok(());
            }

            sleep_with_cancel(&params.parent_cancel, &params.internal_cancel, backoff_duration((retry_num - 1).min(4))).await;
            continue;
        }

        if status == StatusCode::OK {
            params.scheduler.requeue_remaining(work.index);
            return Err(WorkerFailure::RemoteChanged);
        }

        if status.is_server_error() {
            params.scheduler.requeue_remaining(work.index);
            let err = TransferError::Network(format!(
                "segment {} returned HTTP {status}",
                work.index
            ));
            handle_http_retry_or_proxy_rotate(
                &params,
                active_pool,
                active_lease.as_ref(),
                &mut io_failures_on_segment,
                &mut proxy_rotations_on_segment,
                err,
            )
            .await?;
            continue;
        }

        if status != StatusCode::PARTIAL_CONTENT {
            params.scheduler.requeue_remaining(work.index);
            return Err(WorkerFailure::Fatal(TransferError::Network(format!(
                "expected 206 Partial Content for segment {}, got HTTP {status}",
                work.index
            ))));
        }

        if let (Some(pool), Some(lease)) = (active_pool, active_lease.as_ref()) {
            pool.report_success(lease.id());
        }

        let mut stream = resp.bytes_stream();

        loop {
            let item = tokio::select! {
                biased;
                _ = params.parent_cancel.cancelled() => {
                    params.scheduler.requeue_remaining(work.index);
                    return Ok(());
                }
                _ = params.internal_cancel.cancelled() => {
                    params.scheduler.requeue_remaining(work.index);
                    return Ok(());
                }
                item = stream.next() => item,
            };

            match item {
                None => {
                    let end_limit = work.end_byte.load(Ordering::SeqCst);
                    if current_offset <= end_limit {
                        params.scheduler.requeue_remaining(work.index);
                        let err = TransferError::Network(format!(
                            "segment {} truncated at byte {current_offset} (expected {end_limit})",
                            work.index
                        ));
                        handle_http_retry_or_proxy_rotate(
                            &params,
                            active_pool,
                            active_lease.as_ref(),
                            &mut io_failures_on_segment,
                            &mut proxy_rotations_on_segment,
                            err,
                        )
                        .await?;
                    } else {
                        params.scheduler.mark_done(work.index);
                    }
                    break;
                }
                Some(Err(err)) => {
                    params.scheduler.requeue_remaining(work.index);
                    let net_err = TransferError::Network(format!(
                        "segment {} stream dropped: {err}",
                        work.index
                    ));
                    handle_http_retry_or_proxy_rotate(
                        &params,
                        active_pool,
                        active_lease.as_ref(),
                        &mut io_failures_on_segment,
                        &mut proxy_rotations_on_segment,
                        net_err,
                    )
                    .await?;
                    break;
                }
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let end_limit = work.end_byte.load(Ordering::SeqCst);
                    if current_offset > end_limit {
                        params.scheduler.mark_done(work.index);
                        break;
                    }
                    let max_needed = (end_limit - current_offset + 1) as usize;
                    let slice = if chunk.len() > max_needed {
                        &chunk[..max_needed]
                    } else {
                        &chunk[..]
                    };

                    tokio::select! {
                        biased;
                        _ = params.parent_cancel.cancelled() => {
                            params.scheduler.requeue_remaining(work.index);
                            return Ok(());
                        }
                        _ = params.internal_cancel.cancelled() => {
                            params.scheduler.requeue_remaining(work.index);
                            return Ok(());
                        }
                        _ = params.limiter.acquire(slice.len()) => {}
                    }

                    params.writer.write_at(current_offset, slice).map_err(|err| {
                        params.scheduler.requeue_remaining(work.index);
                        WorkerFailure::Fatal(TransferError::Io(format!(
                            "segment {} write failed: {err}",
                            work.index
                        )))
                    })?;

                    current_offset += slice.len() as u64;
                    params
                        .scheduler
                        .record_progress(work.index, slice.len() as u64);
                    io_failures_on_segment = 0;
                    proxy_rotations_on_segment = 0;

                    if current_offset > work.end_byte.load(Ordering::SeqCst) {
                        params.scheduler.mark_done(work.index);
                        break;
                    }
                }
            }
        }
    }
}

fn rotate_http_proxy_or_fail(
    pool: &ProxyPool,
    lease: &ProxyLease,
    last_proxy_error: &Mutex<Option<TransferError>>,
    proxy_rotations: &mut usize,
    err: TransferError,
) -> Result<(), WorkerFailure> {
    pool.report_quota_or_stall(lease.id(), None);
    *last_proxy_error
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(err.clone());
    *proxy_rotations += 1;
    let max_rotations = pool
        .len()
        .saturating_mul(2)
        .max(MAX_IO_RETRIES_PER_SEGMENT);
    if *proxy_rotations > max_rotations {
        return Err(WorkerFailure::Fatal(err));
    }
    Ok(())
}

async fn handle_http_retry_or_proxy_rotate(
    params: &WorkerParams,
    active_pool: Option<&Arc<ProxyPool>>,
    active_lease: Option<&ProxyLease>,
    io_failures: &mut usize,
    proxy_rotations: &mut usize,
    err: TransferError,
) -> Result<(), WorkerFailure> {
    if let (Some(pool), Some(lease)) = (active_pool, active_lease) {
        return rotate_http_proxy_or_fail(
            pool,
            lease,
            &params.last_proxy_error,
            proxy_rotations,
            err,
        );
    }

    *io_failures += 1;
    if *io_failures > MAX_IO_RETRIES_PER_SEGMENT {
        return Err(WorkerFailure::Fatal(err));
    }
    sleep_with_cancel(
        &params.parent_cancel,
        &params.internal_cancel,
        backoff_duration(*io_failures - 1),
    )
    .await;
    Ok(())
}

pub(crate) async fn sleep_with_cancel(
    parent_cancel: &CancellationToken,
    internal_cancel: &CancellationToken,
    duration: Duration,
) {
    tokio::select! {
        biased;
        _ = parent_cancel.cancelled() => {}
        _ = internal_cancel.cancelled() => {}
        _ = tokio::time::sleep(duration) => {}
    }
}

fn is_weak_etag(etag: &str) -> bool {
    etag.trim_start()
        .get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("w/"))
}

fn select_if_range_validator(probe: &ProbeResult) -> Option<String> {
    probe
        .etag
        .as_deref()
        .filter(|etag| !is_weak_etag(etag))
        .map(ToString::to_string)
        .or_else(|| probe.last_modified.clone())
}

pub(crate) fn backoff_duration(attempt: usize) -> Duration {
    let shift = attempt.min(5) as u32;
    Duration::from_millis(50u64.saturating_mul(1u64 << shift)).min(Duration::from_secs(2))
}

pub(crate) fn flush_and_checkpoint(
    id: observerdl_core::model::DownloadId,
    ctx: &TransferContext,
    writer: &PartFileWriter,
    scheduler: &SegmentScheduler,
    total_bytes: Option<u64>,
    last_tick_at: &mut Instant,
    last_bytes: &mut u64,
) -> Result<(), TransferError> {
    let snapshot = scheduler.snapshot();
    let downloaded_bytes: u64 = snapshot.iter().map(|s| s.downloaded_bytes).sum();
    writer
        .flush_all()
        .map_err(|err| TransferError::Io(format!("failed to flush .part file: {err}")))?;
    ctx.db
        .save_segments(id, &snapshot, downloaded_bytes)
        .map_err(|err| TransferError::Io(format!("failed to checkpoint segments: {err}")))?;

    let elapsed = last_tick_at.elapsed().as_secs_f64().max(0.001);
    let delta = downloaded_bytes.saturating_sub(*last_bytes);
    let bytes_per_sec = (delta as f64 / elapsed) as u64;
    *last_tick_at = Instant::now();
    *last_bytes = downloaded_bytes;

    let _ = ctx.events.send(TransferEvent::Progress {
        downloaded_bytes,
        total_bytes,
        bytes_per_sec,
        segments: snapshot,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use observerdl_core::db::Database;
    use observerdl_core::model::{NewDownload, NewPackage};
    use sha2::{Digest, Sha256};
    use tempfile::tempdir;
    use tokio::sync::mpsc;

    use crate::testserver::{MockHttpServer, MockServerConfig};
    use crate::throttle::SpeedLimiter;

    #[test]
    fn test_backend_kind_and_can_handle() {
        let backend = HttpSegmentedBackend::new();
        assert_eq!(backend.kind(), BackendKind::HttpSegmented);
        assert!(backend.can_handle("https://example.com/file.bin"));
        assert!(backend.can_handle("http://127.0.0.1:8080/a"));
        assert!(!backend.can_handle("ftp://example.com/file.bin"));
        assert!(!backend.can_handle("magnet:?xt=urn:btih:0123456789"));
    }

    #[tokio::test]
    async fn test_resume_continues_when_etag_matches() {
        let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| ((i * 13) % 241) as u8).collect();
        let server = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: Some("\"stable-v1\"".into()),
            support_ranges: true,
            per_chunk_delay_ms: 15,
            ..Default::default()
        })
        .await;

        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
        let pkg = db
            .create_package(&NewPackage {
                name: "resume".into(),
                dest_dir: dir.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: server.url("/stable.bin"),
                filename: "stable.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let cancel = CancellationToken::new();
        let cancel_soon = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_soon.cancel();
        });

        let (tx, _rx) = mpsc::unbounded_channel();
        let res = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/stable.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
            )
            .await;
        assert!(matches!(res, Err(TransferError::Cancelled)));

        let saved_before_resume = db.load_segments(dl).unwrap();
        assert!(!saved_before_resume.is_empty());
        assert_eq!(db.get_download(dl).unwrap().unwrap().state, DownloadState::Paused);

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let final_path = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/stable.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(
                    db.clone(),
                    SpeedLimiter::new(None),
                    CancellationToken::new(),
                    tx2,
                ),
            )
            .await
            .unwrap();

        assert_eq!(
            Sha256::digest(std::fs::read(&final_path).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );
        assert_eq!(
            db.get_download(dl).unwrap().unwrap().state,
            DownloadState::Completed
        );
    }

    #[test]
    fn test_select_if_range_validator_excludes_weak_etags() {
        let with_weak_only = ProbeResult {
            filename: "a.bin".into(),
            total_bytes: Some(100),
            supports_ranges: true,
            etag: Some("W/\"weak-1\"".into()),
            last_modified: None,
        };
        assert_eq!(select_if_range_validator(&with_weak_only), None);

        let with_lowercase_weak_and_lm = ProbeResult {
            filename: "a.bin".into(),
            total_bytes: Some(100),
            supports_ranges: true,
            etag: Some("w/\"weak-2\"".into()),
            last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
        };
        assert_eq!(
            select_if_range_validator(&with_lowercase_weak_and_lm).as_deref(),
            Some("Wed, 21 Oct 2015 07:28:00 GMT")
        );

        let with_strong = ProbeResult {
            filename: "a.bin".into(),
            total_bytes: Some(100),
            supports_ranges: true,
            etag: Some("\"strong-1\"".into()),
            last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
        };
        assert_eq!(
            select_if_range_validator(&with_strong).as_deref(),
            Some("\"strong-1\"")
        );
    }

    #[tokio::test]
    async fn test_segmented_requests_do_not_advertise_gzip_or_deflate() {
        let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();
        let server = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: Some("\"identity-1\"".into()),
            support_ranges: true,
            ..Default::default()
        })
        .await;

        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
        let pkg = db
            .create_package(&NewPackage {
                name: "enc".into(),
                dest_dir: dir.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: server.url("/compressible.txt"),
                filename: "compressible.txt".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let final_path = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/compressible.txt"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 4,
                    min_split_bytes: 524_288,
                    ephemeral_headers: None,
                },
                TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
            )
            .await
            .unwrap();

        assert_eq!(
            Sha256::digest(std::fs::read(&final_path).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );

        let encodings = server.observed_accept_encodings();
        assert!(!encodings.is_empty(), "server must observe HTTP requests");
        for header_val in encodings.into_iter().flatten() {
            let lower = header_val.to_ascii_lowercase();
            assert!(
                !lower.contains("gzip") && !lower.contains("deflate"),
                "unexpected Accept-Encoding header: {header_val}"
            );
        }
    }

    #[tokio::test]
    async fn test_weak_etag_excluded_from_if_range_and_resumes_cleanly() {
        let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| ((i * 7) % 239) as u8).collect();
        let server = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: Some("W/\"weak-1\"".into()),
            support_ranges: true,
            per_chunk_delay_ms: 15,
            ..Default::default()
        })
        .await;

        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
        let pkg = db
            .create_package(&NewPackage {
                name: "weak".into(),
                dest_dir: dir.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: server.url("/weak.bin"),
                filename: "weak.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let cancel = CancellationToken::new();
        let cancel_soon = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_soon.cancel();
        });

        let (tx, _rx) = mpsc::unbounded_channel();
        let res = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/weak.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
            )
            .await;
        assert!(matches!(res, Err(TransferError::Cancelled)));

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let final_path = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/weak.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(
                    db.clone(),
                    SpeedLimiter::new(None),
                    CancellationToken::new(),
                    tx2,
                ),
            )
            .await
            .unwrap();

        assert_eq!(
            Sha256::digest(std::fs::read(&final_path).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );
        assert!(
            server.observed_if_ranges().is_empty(),
            "weak ETag must never be sent in If-Range"
        );
    }

    #[tokio::test]
    async fn test_head_accept_ranges_with_200_on_get_falls_back_to_single_stream() {
        let payload: Vec<u8> = (0..1_500_000u32).map(|i| ((i * 19) % 251) as u8).collect();

        // Case 1: With strong ETag (re-probe confirms validators/size did not change).
        let server_with_etag = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: Some("\"fixed-1\"".into()),
            support_ranges: true,
            ignore_range_on_get: true,
            ..Default::default()
        })
        .await;

        let dir1 = tempdir().unwrap();
        let db1 = Arc::new(Database::open(&dir1.path().join("state.db")).unwrap());
        let pkg1 = db1
            .create_package(&NewPackage {
                name: "fallback1".into(),
                dest_dir: dir1.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl1 = db1
            .add_download(&NewDownload {
                package_id: pkg1,
                url: server_with_etag.url("/lie1.bin"),
                filename: "lie1.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let (tx1, _rx1) = mpsc::unbounded_channel();
        let path1 = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl1,
                    url: server_with_etag.url("/lie1.bin"),
                    dest_dir: dir1.path().into(),
                    filename: None,
                    max_connections: 4,
                    min_split_bytes: 524_288,
                    ephemeral_headers: None,
                },
                TransferContext::new(db1, SpeedLimiter::new(None), CancellationToken::new(), tx1),
            )
            .await
            .unwrap();
        assert_eq!(
            Sha256::digest(std::fs::read(&path1).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );

        // Case 2: Without validators (if_range is None -> immediate fallback without re-probe).
        let server_no_validators = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: None,
            last_modified: None,
            support_ranges: true,
            ignore_range_on_get: true,
            ..Default::default()
        })
        .await;

        let dir2 = tempdir().unwrap();
        let db2 = Arc::new(Database::open(&dir2.path().join("state.db")).unwrap());
        let pkg2 = db2
            .create_package(&NewPackage {
                name: "fallback2".into(),
                dest_dir: dir2.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl2 = db2
            .add_download(&NewDownload {
                package_id: pkg2,
                url: server_no_validators.url("/lie2.bin"),
                filename: "lie2.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let path2 = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl2,
                    url: server_no_validators.url("/lie2.bin"),
                    dest_dir: dir2.path().into(),
                    filename: None,
                    max_connections: 4,
                    min_split_bytes: 524_288,
                    ephemeral_headers: None,
                },
                TransferContext::new(db2, SpeedLimiter::new(None), CancellationToken::new(), tx2),
            )
            .await
            .unwrap();
        assert_eq!(
            Sha256::digest(std::fs::read(&path2).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );
    }

    #[tokio::test]
    async fn test_resume_restarts_from_zero_when_part_file_truncated() {
        let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| ((i * 23) % 247) as u8).collect();
        let server = MockHttpServer::start(MockServerConfig {
            body: payload.clone(),
            etag: Some("\"trunc-1\"".into()),
            support_ranges: true,
            per_chunk_delay_ms: 15,
            ..Default::default()
        })
        .await;

        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
        let pkg = db
            .create_package(&NewPackage {
                name: "trunc".into(),
                dest_dir: dir.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: server.url("/trunc.bin"),
                filename: "trunc.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let cancel = CancellationToken::new();
        let cancel_soon = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_soon.cancel();
        });

        let (tx, _rx) = mpsc::unbounded_channel();
        let res = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/trunc.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
            )
            .await;
        assert!(matches!(res, Err(TransferError::Cancelled)));

        let part_path = dir.path().join("trunc.bin.part");
        assert!(part_path.exists());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&part_path)
            .unwrap()
            .set_len(128)
            .unwrap();

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let final_path = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/trunc.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(
                    db.clone(),
                    SpeedLimiter::new(None),
                    CancellationToken::new(),
                    tx2,
                ),
            )
            .await
            .unwrap();

        assert_eq!(
            Sha256::digest(std::fs::read(&final_path).unwrap()).as_slice(),
            Sha256::digest(&payload).as_slice()
        );
    }

    #[tokio::test]
    async fn test_remote_mutation_clearing_validators_overwrites_stale_metadata() {
        let v1: Vec<u8> = vec![0xAA; 3 * 1024 * 1024];
        let v2: Vec<u8> = vec![0xCC; 2 * 1024 * 1024];
        let server = MockHttpServer::start(MockServerConfig {
            body: v1,
            etag: Some("\"v1\"".into()),
            support_ranges: true,
            per_chunk_delay_ms: 15,
            ..Default::default()
        })
        .await;

        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
        let pkg = db
            .create_package(&NewPackage {
                name: "mutate".into(),
                dest_dir: dir.path().into(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: server.url("/mut-clear.bin"),
                filename: "mut-clear.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let cancel = CancellationToken::new();
        let cancel_soon = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_soon.cancel();
        });

        let (tx, _rx) = mpsc::unbounded_channel();
        let res = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/mut-clear.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
            )
            .await;
        assert!(matches!(res, Err(TransferError::Cancelled)));
        assert_eq!(db.get_download(dl).unwrap().unwrap().etag.as_deref(), Some("\"v1\""));

        // Mutate remote and clear ETag completely.
        server.set_body(v2.clone());
        server.set_etag_option(None);

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let final_path = HttpSegmentedBackend::new()
            .run(
                TransferRequest {
                    id: dl,
                    url: server.url("/mut-clear.bin"),
                    dest_dir: dir.path().into(),
                    filename: None,
                    max_connections: 2,
                    min_split_bytes: 1_048_576,
                    ephemeral_headers: None,
                },
                TransferContext::new(
                    db.clone(),
                    SpeedLimiter::new(None),
                    CancellationToken::new(),
                    tx2,
                ),
            )
            .await
            .unwrap();

        assert_eq!(
            Sha256::digest(std::fs::read(&final_path).unwrap()).as_slice(),
            Sha256::digest(&v2).as_slice()
        );
        let rec = db.get_download(dl).unwrap().unwrap();
        assert_eq!(rec.etag, None);
        assert_eq!(rec.total_bytes, Some(v2.len() as u64));
    }
}
