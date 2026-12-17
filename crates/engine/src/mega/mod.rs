//! Mega.nz public link parser, cryptographic primitives, public API client, and native transfer backend.

pub mod api;
pub mod crypto;
pub mod link;
#[cfg(any(test, feature = "test-utils"))]
pub mod mock_mega;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use observerdl_core::model::{BackendKind, DownloadState};
use observerdl_core::sanitize::to_windows_long_path;
use reqwest::header::RANGE;
use reqwest::StatusCode;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::backend::{
    persisted_filename_matches, persisted_filename_with_leaf, TransferBackend, TransferContext,
    TransferError, TransferEvent, TransferRequest,
};
use crate::http::probe::{apply_ephemeral_headers, sanitize_leaf_candidate};
use crate::http::scheduler::SegmentScheduler;
use crate::http::writer::PartFileWriter;
use crate::http::{
    backoff_duration, build_transfer_client, flush_and_checkpoint, sleep_with_cancel,
    ProxyClientCache, CHECKPOINT_INTERVAL, MAX_IO_RETRIES_PER_SEGMENT,
};
use crate::mega::api::{MegaApiClient, MegaResolvedFile, MegaResolvedFolder, DEFAULT_MEGA_API_URL};
use crate::mega::crypto::{decrypt_ctr_at_offset, MegaMacVerifier, UnfoldedFileKey};
use crate::mega::link::MegaLink;
use crate::netwatch::NetworkChangeWatcher;
use crate::proxy::{ProxyLease, ProxyPool};

const MAX_POST_WAKEUP_RESOLVE_RETRIES: usize = 4;
const DEFAULT_POST_WAKEUP_BACKOFF_BASE: Duration = Duration::from_millis(250);

/// Native Mega.nz transfer backend supporting AES-128-CTR range decryption,
/// chunked CBC-MAC verification, HTTP `509` BYO proxy rotation, and local IP-change auto-resume.
pub struct MegaBackend {
    api: MegaApiClient,
    direct_client: reqwest::Client,
    proxy_clients: Arc<ProxyClientCache>,
    proxy_pool: Arc<ProxyPool>,
    net_watcher: Arc<NetworkChangeWatcher>,
    wait_on_quota: bool,
    post_wakeup_backoff_base: Duration,
}

impl MegaBackend {
    /// Creates a [`MegaBackend`] targeting Mega's public `/cs` API gateway.
    pub fn new(proxy_pool: Arc<ProxyPool>, net_watcher: Arc<NetworkChangeWatcher>) -> Self {
        Self::with_api_base(DEFAULT_MEGA_API_URL.to_string(), proxy_pool, net_watcher)
    }

    /// Creates a [`MegaBackend`] targeting a custom Mega `/cs` API base URL (e.g., for tests).
    pub fn with_api_base(
        api_base_url: String,
        proxy_pool: Arc<ProxyPool>,
        net_watcher: Arc<NetworkChangeWatcher>,
    ) -> Self {
        let direct_client =
            build_transfer_client(None).unwrap_or_else(|_| reqwest::Client::new());
        Self {
            api: MegaApiClient::with_base_url(api_base_url),
            direct_client,
            proxy_clients: Arc::new(ProxyClientCache::new()),
            proxy_pool,
            net_watcher,
            wait_on_quota: true,
            post_wakeup_backoff_base: DEFAULT_POST_WAKEUP_BACKOFF_BASE,
        }
    }

    /// Controls whether HTTP `509` exhaustion without a healthy proxy waits on
    /// [`NetworkChangeWatcher`] (`true`, default) or immediately checkpoints
    /// `PausedQuota` and returns `Err(TransferError::QuotaExceeded)` (`false`).
    pub fn with_wait_on_quota(mut self, wait_on_quota: bool) -> Self {
        self.wait_on_quota = wait_on_quota;
        self
    }

    /// Overrides the base exponential backoff delay used for transient post-wakeup API retries.
    pub fn with_post_wakeup_backoff_base(mut self, base: Duration) -> Self {
        self.post_wakeup_backoff_base = base;
        self
    }

    /// Expands a public Mega folder URL into its sanitized relative child entries.
    pub async fn resolve_folder_links(
        &self,
        url: &str,
    ) -> Result<MegaResolvedFolder, TransferError> {
        let parsed = MegaLink::parse(url)
            .map_err(|err| TransferError::Network(format!("invalid Mega URL: {err}")))?;
        match parsed {
            MegaLink::Folder {
                handle,
                master_key,
                target_node,
            } => {
                self.api
                    .resolve_folder(&handle, &master_key, target_node.as_deref())
                    .await
            }
            MegaLink::File { .. } | MegaLink::FolderChild { .. } => Err(TransferError::Network(
                "URL is not a Mega folder link".to_string(),
            )),
        }
    }
}

#[derive(Debug)]
enum MegaWorkerFailure {
    QuotaExhausted,
    Fatal(TransferError),
}

enum PassOutcome {
    Done,
    QuotaExhausted,
}

#[async_trait]
impl TransferBackend for MegaBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Mega
    }

    fn can_handle(&self, url: &str) -> bool {
        MegaLink::parse(url).is_ok()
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
            Err(TransferError::QuotaExceeded) => {
                // `PausedQuota` state and `TransferEvent::PausedQuota` were already persisted/emitted.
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

impl MegaBackend {
    async fn resolve_link_once(&self, url: &str) -> Result<MegaResolvedFile, TransferError> {
        let parsed = MegaLink::parse(url)
            .map_err(|err| TransferError::Network(format!("invalid Mega URL: {err}")))?;
        match parsed {
            MegaLink::File { handle, key_bytes } => {
                self.api.resolve_file(&handle, &key_bytes).await
            }
            MegaLink::FolderChild {
                folder_handle,
                node_handle,
                key_bytes,
            } => {
                self.api
                    .resolve_folder_child(&folder_handle, &node_handle, &key_bytes)
                    .await
            }
            MegaLink::Folder { .. } => Err(TransferError::Network(
                "Mega folder URL must be expanded via resolve_folder_links before downloading"
                    .to_string(),
            )),
        }
    }

    async fn resolve_with_quota_wait(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        after_wakeup: bool,
    ) -> Result<MegaResolvedFile, TransferError> {
        let mut settle_retries_remaining = if after_wakeup {
            MAX_POST_WAKEUP_RESOLVE_RETRIES
        } else {
            0
        };
        let mut settle_attempt = 0usize;

        loop {
            let res = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                r = self.resolve_link_once(&req.url) => r,
            };

            match res {
                Ok(file) => return Ok(file),
                Err(TransferError::QuotaExceeded) => {
                    self.pause_for_quota_and_wait(req, ctx).await?;
                    settle_retries_remaining = MAX_POST_WAKEUP_RESOLVE_RETRIES;
                    settle_attempt = 0;
                }
                Err(err) if settle_retries_remaining > 0 && is_transient_resolve_error(&err) => {
                    settle_retries_remaining -= 1;
                    let delay = self
                        .post_wakeup_backoff_base
                        .saturating_mul(1u32 << (settle_attempt.min(3) as u32));
                    settle_attempt += 1;
                    tokio::select! {
                        biased;
                        _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn pause_for_quota_and_wait(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
    ) -> Result<(), TransferError> {
        // Subscribe BEFORE emitting PausedQuota so fast test or OS callbacks are never missed.
        let mut net_rx = self.net_watcher.subscribe();

        ctx.db
            .update_download_state(req.id, DownloadState::PausedQuota, None)
            .map_err(|err| {
                TransferError::Io(format!("failed to persist PausedQuota state: {err}"))
            })?;
        let _ = ctx.events.send(TransferEvent::PausedQuota);

        if !self.wait_on_quota {
            return Err(TransferError::QuotaExceeded);
        }

        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return Err(TransferError::Cancelled),
            recv = net_rx.recv() => {
                match recv {
                    Ok(()) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return Err(TransferError::QuotaExceeded),
                }
            }
        }

        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        ctx.db
            .update_download_state(req.id, DownloadState::Downloading, None)
            .map_err(|err| {
                TransferError::Io(format!("failed to restore Downloading state: {err}"))
            })?;
        Ok(())
    }

    async fn run_inner(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
    ) -> Result<PathBuf, TransferError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        let mut resolved = self.resolve_with_quota_wait(req, ctx, false).await?;

        let _ = ctx.events.send(TransferEvent::Probed {
            filename: resolved.filename.clone(),
            total_bytes: Some(resolved.size),
            etag: None,
            last_modified: None,
            supports_ranges: true,
        });

        let filename = req
            .filename
            .as_deref()
            .and_then(sanitize_leaf_candidate)
            .unwrap_or_else(|| resolved.filename.clone());

        let final_path = req.dest_dir.join(&filename);
        let part_path = req.dest_dir.join(format!("{filename}.part"));

        let existing_dl = ctx
            .db
            .get_download(req.id)
            .map_err(|err| TransferError::Io(format!("failed to load download record: {err}")))?;
        let existing_filename = existing_dl.as_ref().map(|rec| rec.filename.as_str());
        let persisted_filename = persisted_filename_with_leaf(existing_filename, &filename);
        let saved_segments = ctx
            .db
            .load_segments(req.id)
            .map_err(|err| TransferError::Io(format!("failed to load saved segments: {err}")))?;

        let part_len_matches = std::fs::metadata(to_windows_long_path(&part_path))
            .is_ok_and(|m| m.is_file() && m.len() == resolved.size);

        let can_resume = !saved_segments.is_empty()
            && part_len_matches
            && existing_dl.as_ref().is_some_and(|rec| {
                persisted_filename_matches(&rec.filename, &persisted_filename)
                    && rec.total_bytes == Some(resolved.size)
            });

        if !can_resume && !saved_segments.is_empty() {
            ctx.db
                .save_segments(req.id, &[], 0)
                .map_err(|err| TransferError::Io(format!("failed to reset segments: {err}")))?;
        }

        let writer = if can_resume {
            PartFileWriter::open_or_create(&part_path, Some(resolved.size))
                .map_err(|err| TransferError::Io(format!("failed to open .part file: {err}")))?
        } else {
            let writer = PartFileWriter::open_or_create(&part_path, None).map_err(|err| {
                TransferError::Io(format!("failed to create .part file: {err}"))
            })?;
            writer.set_len(0).map_err(|err| {
                TransferError::Io(format!("failed to truncate stale .part file: {err}"))
            })?;
            drop(writer);
            PartFileWriter::open_or_create(&part_path, Some(resolved.size)).map_err(|err| {
                TransferError::Io(format!("failed to initialize .part file: {err}"))
            })?
        };
        let writer = Arc::new(writer);

        ctx.db
            .replace_download_probe_metadata(
                req.id,
                Some(resolved.size),
                None,
                None,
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

        if resolved.size == 0 {
            writer.flush_all().map_err(|err| {
                TransferError::Io(format!("failed to flush empty .part file: {err}"))
            })?;
            drop(writer);
            return self
                .verify_and_finalize(
                    req,
                    ctx,
                    &part_path,
                    &final_path,
                    &resolved,
                    existing_filename,
                )
                .await;
        }

        let desired_workers = req.max_connections.clamp(1, 32);
        let scheduler = Arc::new(if can_resume {
            SegmentScheduler::from_saved(saved_segments, req.min_split_bytes)
        } else {
            SegmentScheduler::new(resolved.size, req.min_split_bytes, desired_workers)
        });

        while !scheduler.is_all_done() {
            match self
                .run_download_pass(
                    req,
                    ctx,
                    &resolved,
                    desired_workers,
                    Arc::clone(&scheduler),
                    Arc::clone(&writer),
                )
                .await?
            {
                PassOutcome::Done => break,
                PassOutcome::QuotaExhausted => {
                    self.pause_for_quota_and_wait(req, ctx).await?;
                    let fresh = self.resolve_with_quota_wait(req, ctx, true).await?;
                    if fresh.size != resolved.size {
                        return Err(TransferError::RemoteChanged);
                    }
                    resolved = fresh;
                }
            }
        }

        let snap = scheduler.snapshot();
        writer
            .flush_all()
            .map_err(|err| TransferError::Io(format!("failed to flush .part file: {err}")))?;
        ctx.db
            .save_segments(req.id, &snap, resolved.size)
            .map_err(|err| {
                TransferError::Io(format!("failed to save final segment checkpoint: {err}"))
            })?;

        // Drop the open writer handle before verifying MAC and renaming on Windows.
        drop(writer);

        self.verify_and_finalize(
            req,
            ctx,
            &part_path,
            &final_path,
            &resolved,
            existing_filename,
        )
        .await
    }

    async fn run_download_pass(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        resolved: &MegaResolvedFile,
        desired_workers: usize,
        scheduler: Arc<SegmentScheduler>,
        writer: Arc<PartFileWriter>,
    ) -> Result<PassOutcome, TransferError> {
        let internal_cancel = CancellationToken::new();
        let mut join_set: JoinSet<Result<(), MegaWorkerFailure>> = JoinSet::new();

        for _ in 0..desired_workers {
            let params = MegaWorkerParams {
                direct_client: self.direct_client.clone(),
                proxy_clients: Arc::clone(&self.proxy_clients),
                proxy_pool: Arc::clone(&self.proxy_pool),
                download_url: resolved.download_url.clone(),
                key: resolved.key,
                ephemeral_headers: req.ephemeral_headers.clone(),
                scheduler: Arc::clone(&scheduler),
                writer: Arc::clone(&writer),
                limiter: Arc::clone(&ctx.limiter),
                parent_cancel: ctx.cancel.clone(),
                internal_cancel: internal_cancel.clone(),
            };
            join_set.spawn(run_mega_worker(params));
        }

        let mut tick = tokio::time::interval(CHECKPOINT_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;

        let mut last_tick_at = Instant::now();
        let mut last_bytes = scheduler.total_downloaded();
        let mut first_error: Option<MegaWorkerFailure> = None;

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
                                first_error = Some(MegaWorkerFailure::Fatal(TransferError::Io(
                                    format!("Mega worker task panicked: {join_err}"),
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
                        Some(resolved.size),
                        &mut last_tick_at,
                        &mut last_bytes,
                    ) {
                        if first_error.is_none() {
                            first_error = Some(MegaWorkerFailure::Fatal(err));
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
            Some(resolved.size),
            &mut last_tick_at,
            &mut last_bytes,
        );

        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        if let Some(err) = first_error {
            return match err {
                MegaWorkerFailure::QuotaExhausted => {
                    final_checkpoint?;
                    Ok(PassOutcome::QuotaExhausted)
                }
                MegaWorkerFailure::Fatal(e) => Err(e),
            };
        }

        final_checkpoint?;

        if !scheduler.is_all_done() {
            return Err(TransferError::Network(
                "Mega download workers exited before all byte ranges completed".to_string(),
            ));
        }

        Ok(PassOutcome::Done)
    }

    async fn verify_and_finalize(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
        part_path: &std::path::Path,
        final_path: &std::path::Path,
        resolved: &MegaResolvedFile,
        existing_filename: Option<&str>,
    ) -> Result<PathBuf, TransferError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        let verify_path = part_path.to_path_buf();
        let aes_key = resolved.key.aes_key;
        let nonce = resolved.key.nonce;
        let meta_mac = resolved.key.meta_mac;
        let verified = tokio::task::spawn_blocking(move || {
            MegaMacVerifier::verify_file(&verify_path, &aes_key, &nonce, &meta_mac)
        })
        .await
        .map_err(|err| TransferError::Io(format!("Mega MAC verification task panicked: {err}")))?
        .map_err(|err| TransferError::Io(format!("Mega MAC verification failed to read: {err}")))?;

        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        if !verified {
            return Err(TransferError::Network(
                "Mega MAC verification failed".to_string(),
            ));
        }

        let finalized = PartFileWriter::finalize_rename(part_path, final_path)
            .map_err(|err| TransferError::Io(format!("failed to finalize .part rename: {err}")))?;

        let final_name = finalized
            .file_name()
            .and_then(|n| n.to_str())
            .map(|leaf| persisted_filename_with_leaf(existing_filename, leaf));

        ctx.db
            .update_download_metadata(req.id, Some(resolved.size), None, None, final_name.as_deref())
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
            total_bytes: resolved.size,
        });

        Ok(finalized)
    }
}

fn is_transient_resolve_error(err: &TransferError) -> bool {
    let TransferError::Network(msg) = err else {
        return false;
    };
    if msg.starts_with("Mega API request failed:")
        || msg.starts_with("failed reading Mega API body:")
        || msg.starts_with("Mega API error -3")
    {
        return true;
    }
    if let Some(code_str) = msg.strip_prefix("Mega API returned HTTP ") {
        if let Ok(code) = code_str.trim().parse::<u16>() {
            return code == 408 || (500..600).contains(&code);
        }
    }
    false
}

struct MegaWorkerParams {
    direct_client: reqwest::Client,
    proxy_clients: Arc<ProxyClientCache>,
    proxy_pool: Arc<ProxyPool>,
    download_url: String,
    key: UnfoldedFileKey,
    ephemeral_headers: Option<observerdl_core::model::EphemeralRequestHeaders>,
    scheduler: Arc<SegmentScheduler>,
    writer: Arc<PartFileWriter>,
    limiter: Arc<crate::throttle::SpeedLimiter>,
    parent_cancel: CancellationToken,
    internal_cancel: CancellationToken,
}

fn acquire_mega_client(
    params: &MegaWorkerParams,
) -> Result<(reqwest::Client, Option<ProxyLease>), MegaWorkerFailure> {
    if params.proxy_pool.is_empty() {
        return Ok((params.direct_client.clone(), None));
    }

    let Some(lease) = params.proxy_pool.acquire() else {
        return Err(MegaWorkerFailure::QuotaExhausted);
    };
    let client = params
        .proxy_clients
        .get_or_build(&lease)
        .map_err(MegaWorkerFailure::Fatal)?;
    Ok((client, Some(lease)))
}

async fn handle_mega_retry_or_proxy_rotate(
    params: &MegaWorkerParams,
    lease: Option<&ProxyLease>,
    io_failures: &mut usize,
    proxy_rotations: &mut usize,
    err: TransferError,
) -> Result<(), MegaWorkerFailure> {
    if let Some(lease) = lease {
        params.proxy_pool.report_quota_or_stall(lease.id(), None);
        *proxy_rotations += 1;
        let max_rotations = params
            .proxy_pool
            .len()
            .saturating_mul(2)
            .max(MAX_IO_RETRIES_PER_SEGMENT);
        if *proxy_rotations > max_rotations {
            return Err(MegaWorkerFailure::QuotaExhausted);
        }
        return Ok(());
    }

    *io_failures += 1;
    if *io_failures > MAX_IO_RETRIES_PER_SEGMENT {
        return Err(MegaWorkerFailure::Fatal(err));
    }
    sleep_with_cancel(
        &params.parent_cancel,
        &params.internal_cancel,
        backoff_duration(*io_failures - 1),
    )
    .await;
    Ok(())
}

async fn run_mega_worker(params: MegaWorkerParams) -> Result<(), MegaWorkerFailure> {
    let mut io_failures_on_segment = 0usize;
    let mut proxy_rotations_on_segment = 0usize;
    let mut last_seg_index: Option<u32> = None;

    loop {
        if params.parent_cancel.is_cancelled() || params.internal_cancel.is_cancelled() {
            return Ok(());
        }

        let Some(work) = params.scheduler.next_work() else {
            if params.scheduler.has_pending() {
                continue;
            }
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

        let (req_client, active_lease) = match acquire_mega_client(&params) {
            Ok(pair) => pair,
            Err(failure) => {
                params.scheduler.requeue_remaining(work.index);
                return Err(failure);
            }
        };

        let req_builder = apply_ephemeral_headers(
            req_client.get(&params.download_url),
            params.ephemeral_headers.as_ref(),
        )
        .header(RANGE, format!("bytes={current_offset}-{current_end}"));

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
                        "Mega segment {} request failed: {err}",
                        work.index
                    ));
                    handle_mega_retry_or_proxy_rotate(
                        &params,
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
            if let Some(lease) = active_lease.as_ref() {
                params.proxy_pool.report_quota_or_stall(lease.id(), None);
                proxy_rotations_on_segment += 1;
                let max_rotations = params
                    .proxy_pool
                    .len()
                    .saturating_mul(2)
                    .max(MAX_IO_RETRIES_PER_SEGMENT);
                if proxy_rotations_on_segment > max_rotations {
                    return Err(MegaWorkerFailure::QuotaExhausted);
                }
                continue;
            }
            return Err(MegaWorkerFailure::QuotaExhausted);
        }

        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            params.scheduler.requeue_remaining(work.index);
            return Err(MegaWorkerFailure::Fatal(TransferError::AuthRequired {
                status: status.as_u16(),
            }));
        }

        if status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::SERVICE_UNAVAILABLE
            || status.is_server_error()
        {
            params.scheduler.requeue_remaining(work.index);
            let err = TransferError::Network(format!(
                "Mega segment {} returned HTTP {status}",
                work.index
            ));
            handle_mega_retry_or_proxy_rotate(
                &params,
                active_lease.as_ref(),
                &mut io_failures_on_segment,
                &mut proxy_rotations_on_segment,
                err,
            )
            .await?;
            continue;
        }

        if status == StatusCode::OK && current_offset > 0 {
            params.scheduler.requeue_remaining(work.index);
            if let Some(lease) = active_lease.as_ref() {
                params.proxy_pool.report_quota_or_stall(lease.id(), None);
                proxy_rotations_on_segment += 1;
                let max_rotations = params
                    .proxy_pool
                    .len()
                    .saturating_mul(2)
                    .max(MAX_IO_RETRIES_PER_SEGMENT);
                if proxy_rotations_on_segment > max_rotations {
                    return Err(MegaWorkerFailure::Fatal(TransferError::RangeNotSupported));
                }
                continue;
            }
            return Err(MegaWorkerFailure::Fatal(TransferError::RangeNotSupported));
        }

        let allowed_success = status == StatusCode::PARTIAL_CONTENT
            || (status == StatusCode::OK && current_offset == 0);
        if !allowed_success {
            params.scheduler.requeue_remaining(work.index);
            return Err(MegaWorkerFailure::Fatal(TransferError::Network(format!(
                "unexpected HTTP {status} from Mega CDN for segment {}",
                work.index
            ))));
        }

        if let Some(lease) = active_lease.as_ref() {
            params.proxy_pool.report_success(lease.id());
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
                            "Mega segment {} truncated at byte {current_offset} (expected {end_limit})",
                            work.index
                        ));
                        handle_mega_retry_or_proxy_rotate(
                            &params,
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
                        "Mega segment {} stream dropped: {err}",
                        work.index
                    ));
                    handle_mega_retry_or_proxy_rotate(
                        &params,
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

                    let mut plain = slice.to_vec();
                    decrypt_ctr_at_offset(
                        &params.key.aes_key,
                        &params.key.nonce,
                        current_offset,
                        &mut plain,
                    );

                    params.writer.write_at(current_offset, &plain).map_err(|err| {
                        params.scheduler.requeue_remaining(work.index);
                        MegaWorkerFailure::Fatal(TransferError::Io(format!(
                            "Mega segment {} write failed: {err}",
                            work.index
                        )))
                    })?;

                    current_offset += plain.len() as u64;
                    params
                        .scheduler
                        .record_progress(work.index, plain.len() as u64);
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
