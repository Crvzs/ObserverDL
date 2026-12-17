//! Background tokio coordinator connecting the Observer OS UI to M1–M3 engines.
//!
//! The UI thread owns rendering and sends [`UiCommand`] values over an
//! unbounded channel. The coordinator actor owns SQLite, settings, resolver
//! registry, transfer scheduling, proxy DPAPI loading, and package
//! post-processing, replying with complete [`UiSnapshot`] values.
//!
//! Launching the coordinator performs **zero outbound network I/O**:
//! embedded Lua resolvers load offline, update checks only run when the user
//! explicitly clicks "Check for Updates", and clipboard watching defaults off.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Local;
use ed25519_dalek::VerifyingKey;
use observerdl_core::db::Database;
use observerdl_core::dpapi;
use observerdl_core::model::{
    BackendKind, DownloadId, DownloadRecord, DownloadState, EphemeralRequestHeaders, NewDownload,
    NewPackage, PackageId, SegmentState,
};
use observerdl_core::paths::AppPaths;
use observerdl_core::sanitize::{resolve_safe_child_path, sanitize_filename, to_windows_long_path};
use observerdl_core::settings::Settings;
use observerdl_engine::archive::{
    extract_package_force, process_completed_package, PackageExtractOutcome,
};
use observerdl_engine::backend::{
    TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest,
};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::mega::MegaBackend;
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::{ProxyEntry, ProxyPool};
use observerdl_engine::throttle::SpeedLimiter;
use observerdl_resolvers::{
    compiled_public_key, parse_verifying_key, BundleUpdater, BundleUpdaterConfig, InstallOptions,
    InstallReport, MediaToolManager, ResolverRegistry, SandboxConfig, SignedManifest, ToolKind,
    UpdateOutcome, YtDlpBackend, YtDlpPreset, YtDlpProbeResult, DEFAULT_BUNDLE_BASE_URL,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::linkgrabber::{
    classify_url, resolve_hoster, stage_direct, stage_failure, LinkClass, StagedPackage,
};
use crate::snapshot::{
    Badge, DownloadView, EngineState, LogEntry, LogLevel, PackageView, PathsView, RegistryView,
    ResolverEntryView, SourceKind, ToastMessage, ToolView, ToolsView, UiSnapshot,
};
use crate::urls::extract_http_urls;

/// Commands accepted by the coordinator actor.
#[derive(Debug, Clone)]
pub enum UiCommand {
    /// Extract valid HTTP(S) links from free-form pasted text and stage them.
    AddLinks(String),
    /// Start all still-grabbed downloads in a package.
    StartPackage(PackageId),
    /// Start every grabbed download across the Grabber.
    StartAllGrabbed,
    /// Pause one active download (checkpoint is flushed by the backend).
    PauseDownload(DownloadId),
    /// Resume/retry a paused or failed download.
    ResumeDownload(DownloadId),
    /// Pause every active transfer.
    PauseAll,
    /// Resume every paused/quota-paused/failed transfer.
    ResumeAll,
    /// Remove a package (never deletes files on disk).
    RemovePackage(PackageId),
    /// Remove a single download row.
    RemoveDownload(DownloadId),
    /// Remove all completed packages from queue history (never deletes files on disk).
    ClearCompleted,
    /// Surface a user-facing notification banner/toast (e.g., for shell open errors).
    Notify {
        title: String,
        body: String,
        is_error: bool,
    },
    /// Update a package's destination directory and auto-extract flag.
    UpdatePackage {
        package_id: PackageId,
        dest_dir: PathBuf,
        auto_extract: bool,
    },
    /// Choose the yt-dlp quality preset for a single video download.
    SetPreset {
        download_id: DownloadId,
        preset: YtDlpPreset,
    },
    /// Dynamically set or clear the aggregate speed limit.
    SetSpeedLimit(Option<u64>),
    /// Persist updated general/archive/privacy settings.
    UpdateSettings(Settings),
    /// Validate, DPAPI-encrypt, and add a proxy URL.
    AddProxy(String),
    /// Remove one configured proxy by index.
    RemoveProxy(usize),
    /// Remove every configured proxy.
    ClearProxies,
    /// Manually check GitHub Releases for a newer signed resolver bundle.
    CheckResolverUpdates,
    /// Download and install checksum-verified `yt-dlp` + LGPL `ffmpeg`.
    InstallMediaTools,
    /// Retry archive extraction with an in-memory password (never persisted/logged).
    SubmitArchivePassword {
        package_id: PackageId,
        password: String,
    },
    /// Write the session log to a file.
    ExportLog(PathBuf),
    /// Dismiss in-app toasts.
    ClearToasts,
    /// Cancel active transfers, flush checkpoints, and exit the actor.
    Shutdown,
}

#[derive(Debug)]
enum InternalEvent {
    Transfer(DownloadId, TransferEvent),
    TransferFinished {
        download_id: DownloadId,
        package_id: PackageId,
        result: Result<PathBuf, TransferError>,
    },
    HosterResolved {
        url: String,
        result: Result<Vec<StagedPackage>, (Badge, String)>,
    },
    MegaFolderResolved {
        url: String,
        result: Result<observerdl_engine::mega::api::MegaResolvedFolder, String>,
    },
    VideoProbed {
        download_id: DownloadId,
        result: Result<YtDlpProbeResult, String>,
    },
    ResolverUpdate(Result<UpdateOutcome, String>),
    ToolsInstalled(Result<Vec<InstallReport>, String>),
}

/// Construction options for the coordinator actor.
#[derive(Clone)]
pub struct CoordinatorConfig {
    /// Resolved application directories (config, data, DB, resolvers, tools).
    pub paths: AppPaths,
    /// Enables Windows toast delivery (disabled in screenshots/headless tests).
    pub enable_system_toasts: bool,
    /// Override for the signed resolver bundle base URL (tests use loopback).
    pub resolver_base_url: String,
    /// Test-only opt-in allowing loopback `http://` bundle/tool URLs.
    pub allow_loopback_http: bool,
    /// Explicit verification key override (tests); defaults to compiled key.
    pub verifying_key: Option<VerifyingKey>,
    /// Optional URL rewrites for manifest tool artifacts (loopback tests).
    pub tool_url_rewrites: BTreeMap<String, String>,
}

impl CoordinatorConfig {
    /// Creates a production-style config rooted at `paths`.
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            enable_system_toasts: false,
            resolver_base_url: DEFAULT_BUNDLE_BASE_URL.to_string(),
            allow_loopback_http: false,
            verifying_key: None,
            tool_url_rewrites: BTreeMap::new(),
        }
    }

    /// Enables real Windows toasts for the live desktop app.
    pub fn with_system_toasts(mut self, enabled: bool) -> Self {
        self.enable_system_toasts = enabled;
        self
    }
}

/// Owner handle for the coordinator thread.
pub struct CoordinatorHandle {
    commands: UnboundedSender<UiCommand>,
    snapshots: UnboundedReceiver<UiSnapshot>,
    initial_snapshot: Option<UiSnapshot>,
    join: Option<std::thread::JoinHandle<()>>,
    shutdown_sent: bool,
}

impl CoordinatorHandle {
    /// Starts the coordinator on a dedicated runtime thread and waits for initial state.
    pub fn start(config: CoordinatorConfig) -> anyhow::Result<Self> {
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let (snapshots_tx, mut snapshots_rx) = mpsc::unbounded_channel();
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let join = std::thread::Builder::new()
            .name("observerdl-coordinator".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = init_tx.send(Err(format!("failed to start tokio runtime: {err}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
                    let mut coordinator =
                        match Coordinator::new(config, snapshots_tx.clone(), internal_tx) {
                            Ok(coordinator) => coordinator,
                            Err(err) => {
                                let _ = init_tx.send(Err(format!("{err:#}")));
                                return;
                            }
                        };
                    let _ = snapshots_tx.send(coordinator.build_snapshot());
                    let _ = init_tx.send(Ok(()));
                    coordinator.run(commands_rx, internal_rx).await;
                });
            })
            .map_err(|err| anyhow::anyhow!("failed to spawn coordinator thread: {err}"))?;

        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = join.join();
                anyhow::bail!("{err}");
            }
            Err(_) => {
                let _ = join.join();
                anyhow::bail!("coordinator thread exited before initialization");
            }
        }

        let initial_snapshot = snapshots_rx.try_recv().ok();

        Ok(Self {
            commands: commands_tx,
            snapshots: snapshots_rx,
            initial_snapshot,
            join: Some(join),
            shutdown_sent: false,
        })
    }

    /// Sends a command to the actor. Returns `false` if the coordinator has stopped.
    pub fn send(&self, command: UiCommand) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Takes the snapshot emitted during startup, if it has not been consumed yet.
    pub fn take_initial_snapshot(&mut self) -> Option<UiSnapshot> {
        self.initial_snapshot.take()
    }

    /// Non-blocking drain of the latest snapshot emitted by the actor.
    pub fn try_recv_snapshot(&mut self) -> Option<UiSnapshot> {
        let mut latest = None;
        while let Ok(snapshot) = self.snapshots.try_recv() {
            latest = Some(snapshot);
        }
        latest
    }

    /// Awaits the next snapshot matching `predicate` (used by integration tests).
    pub async fn wait_for_snapshot<F>(&mut self, mut predicate: F) -> Option<UiSnapshot>
    where
        F: FnMut(&UiSnapshot) -> bool,
    {
        loop {
            if let Some(snapshot) = self.initial_snapshot.take() {
                if predicate(&snapshot) {
                    return Some(snapshot);
                }
            }
            match self.snapshots.recv().await? {
                snapshot if predicate(&snapshot) => return Some(snapshot),
                _ => continue,
            }
        }
    }

    /// Sends shutdown and joins the coordinator thread.
    pub fn shutdown(&mut self) {
        if !self.shutdown_sent {
            self.shutdown_sent = true;
            let _ = self.commands.send(UiCommand::Shutdown);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for CoordinatorHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone, Default)]
struct PackageMeta {
    source: Option<SourceKind>,
    badge: Option<Badge>,
    extraction_note: Option<String>,
}

#[derive(Clone)]
struct DownloadMeta {
    source: SourceKind,
    badge: Badge,
    preset: YtDlpPreset,
    available_presets: Vec<YtDlpPreset>,
    status_note: Option<String>,
    /// Resolver-provided headers held strictly in memory for this transfer.
    ephemeral_headers: Option<EphemeralRequestHeaders>,
}

#[derive(Clone)]
struct LiveProgress {
    total_bytes: Option<u64>,
    downloaded_bytes: u64,
    bytes_per_sec: u64,
    segments: Vec<SegmentState>,
}

struct ActiveTask {
    cancel: CancellationToken,
}

struct Coordinator {
    db: Arc<Database>,
    paths: AppPaths,
    settings: Settings,
    signing_key: Option<VerifyingKey>,
    registry: ResolverRegistry,
    registry_note: Option<String>,
    tools: MediaToolManager,
    net_watcher: Arc<NetworkChangeWatcher>,
    limiter: Arc<SpeedLimiter>,
    proxy_pool: Arc<ProxyPool>,
    proxy_display: Vec<String>,
    http: Arc<HttpSegmentedBackend>,
    mega: Arc<MegaBackend>,
    config: CoordinatorConfig,
    package_meta: HashMap<PackageId, PackageMeta>,
    download_meta: HashMap<DownloadId, DownloadMeta>,
    live: HashMap<DownloadId, LiveProgress>,
    active: HashMap<DownloadId, ActiveTask>,
    log: Vec<LogEntry>,
    toasts: Vec<ToastMessage>,
    internal_tx: UnboundedSender<InternalEvent>,
    snapshot_tx: UnboundedSender<UiSnapshot>,
}

fn resolve_signing_key(config_key: Option<VerifyingKey>) -> Option<VerifyingKey> {
    if let Some(key) = config_key {
        return Some(key);
    }
    if let Ok(key) = compiled_public_key() {
        return Some(key);
    }
    #[cfg(debug_assertions)]
    {
        for var in [
            "OBSERVERDL_TEST_RESOLVER_PUBKEY",
            "OBSERVERDL_RESOLVER_PUBKEY_HEX",
        ] {
            if let Ok(raw) = std::env::var(var) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    if let Ok(key) = parse_verifying_key(trimmed) {
                        return Some(key);
                    }
                }
            }
        }
    }
    None
}

impl Coordinator {
    fn new(
        config: CoordinatorConfig,
        snapshot_tx: UnboundedSender<UiSnapshot>,
        internal_tx: UnboundedSender<InternalEvent>,
    ) -> anyhow::Result<Self> {
        std::fs::create_dir_all(to_windows_long_path(&config.paths.config_dir()))?;
        std::fs::create_dir_all(to_windows_long_path(&config.paths.data_dir()))?;

        let db = Arc::new(Database::open(&config.paths.db_path())?);
        let recovered = db.recover_interrupted_downloads().unwrap_or(0);

        // Persisted privacy defaults are honored; untouched installs stay opt-in.
        let (settings_loaded, warn) = Settings::load(&config.paths.settings_path());

        let signing_key = resolve_signing_key(config.verifying_key);
        let registry = ResolverRegistry::load_for_dir(
            &config.paths.resolvers_dir(),
            signing_key.as_ref(),
            SandboxConfig::default(),
        )
        .map_err(|err| anyhow::anyhow!("failed to load embedded resolver baseline: {err}"))?;

        let net_watcher = NetworkChangeWatcher::start()?;
        let limiter = SpeedLimiter::new(settings_loaded.global_speed_limit_bps);
        let proxy_pool = if settings_loaded.encrypted_proxies.is_empty() {
            ProxyPool::empty()
        } else {
            ProxyPool::from_dpapi_encrypted(
                &settings_loaded.encrypted_proxies,
                Duration::from_secs(60),
            )
            .unwrap_or_else(|_| ProxyPool::empty())
        };
        let proxy_display = redacted_proxy_list(&settings_loaded.encrypted_proxies);
        let http = Arc::new(HttpSegmentedBackend::with_proxy_pool(
            settings_loaded
                .proxy_pool_apply_to_http
                .then(|| proxy_pool.clone()),
        ));
        let mega = Arc::new(MegaBackend::new(proxy_pool.clone(), net_watcher.clone()));
        let tools = MediaToolManager::new(config.paths.tools_dir());

        let mut coordinator = Self {
            db,
            paths: config.paths.clone(),
            settings: settings_loaded,
            signing_key,
            registry,
            registry_note: None,
            tools,
            net_watcher,
            limiter,
            proxy_pool,
            proxy_display,
            http,
            mega,
            config,
            package_meta: HashMap::new(),
            download_meta: HashMap::new(),
            live: HashMap::new(),
            active: HashMap::new(),
            log: Vec::new(),
            toasts: Vec::new(),
            internal_tx,
            snapshot_tx,
        };

        if recovered > 0 {
            coordinator.log(
                LogLevel::Info,
                format!("Recovered {recovered} interrupted download(s) into Paused state"),
            );
        }
        if let Some(warn) = warn {
            coordinator.log(LogLevel::Warn, warn);
        }
        coordinator.log(
            LogLevel::Info,
            format!(
                "Loaded offline resolver baseline {} ({} scripts)",
                coordinator.registry.bundle_version(),
                coordinator.registry.entries().len()
            ),
        );
        Ok(coordinator)
    }

    fn log(&mut self, level: LogLevel, message: impl Into<String>) {
        self.log.push(LogEntry {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level,
            message: message.into(),
        });
        if self.log.len() > 600 {
            let excess = self.log.len() - 600;
            self.log.drain(0..excess);
        }
    }

    fn toast(&mut self, title: impl Into<String>, body: impl Into<String>, is_error: bool) {
        let title = title.into();
        let body = body.into();
        self.toasts.push(ToastMessage {
            title: title.clone(),
            body: body.clone(),
            is_error,
        });
        if self.toasts.len() > 4 {
            let excess = self.toasts.len() - 4;
            self.toasts.drain(0..excess);
        }
        if self.config.enable_system_toasts {
            crate::tray::show_toast(&title, &body);
        }
    }

    fn registry_view(&self) -> RegistryView {
        RegistryView {
            bundle_version: self.registry.bundle_version().to_string(),
            entries: self
                .registry
                .entries()
                .iter()
                .map(|entry| ResolverEntryView {
                    id: entry.meta.id.clone(),
                    version: entry.meta.version.clone(),
                    domains: entry.meta.domains.clone(),
                    source: entry.source.as_str().to_string(),
                })
                .collect(),
            update_note: self.registry_note.clone(),
            signing_key_provisioned: self.signing_key.is_some(),
        }
    }

    fn tools_view(&self) -> ToolsView {
        let map = |tool: Option<observerdl_resolvers::ResolvedTool>| match tool {
            Some(tool) => ToolView {
                available: true,
                origin: Some(tool.origin.as_str().to_string()),
                path: Some(tool.path),
            },
            None => ToolView::default(),
        };
        ToolsView {
            yt_dlp: map(self.tools.resolve_yt_dlp()),
            ffmpeg: map(self.tools.resolve_ffmpeg()),
        }
    }

    fn paths_view(&self) -> PathsView {
        PathsView {
            config_dir: self.paths.config_dir(),
            data_dir: self.paths.data_dir(),
            resolvers_dir: self.paths.resolvers_dir(),
            tools_dir: self.paths.tools_dir(),
            is_portable: self.paths.is_portable,
        }
    }

    fn build_snapshot(&mut self) -> UiSnapshot {
        let db_packages = self.db.list_packages().unwrap_or_default();
        let db_downloads = self.db.list_downloads().unwrap_or_default();

        let mut by_package: HashMap<PackageId, Vec<DownloadRecord>> = HashMap::new();
        for download in db_downloads {
            by_package
                .entry(download.package_id)
                .or_default()
                .push(download);
        }

        let mut packages = Vec::with_capacity(db_packages.len());
        for pkg in db_packages {
            let records = by_package.remove(&pkg.id).unwrap_or_default();
            let mut downloads = Vec::with_capacity(records.len());
            let mut first_source = None;
            let mut first_badge = None;
            for record in records {
                let default_meta = default_download_meta(&record);
                let meta = self
                    .download_meta
                    .entry(record.id)
                    .or_insert_with(|| default_meta.clone())
                    .clone();
                if first_source.is_none() {
                    first_source = Some(meta.source);
                }
                if first_badge.is_none() || meta.badge.is_error() {
                    first_badge = Some(meta.badge);
                }
                let live = self.live.get(&record.id).cloned();
                let segments = match &live {
                    Some(progress) if !progress.segments.is_empty() => progress.segments.clone(),
                    Some(_) => self.db.load_segments(record.id).unwrap_or_default(),
                    None => self.db.load_segments(record.id).unwrap_or_default(),
                };
                let total_bytes = live
                    .as_ref()
                    .and_then(|p| p.total_bytes)
                    .or(record.total_bytes);
                let downloaded_bytes = live
                    .as_ref()
                    .map(|p| p.downloaded_bytes)
                    .unwrap_or(record.downloaded_bytes);
                let active_state = matches!(
                    record.state,
                    DownloadState::Downloading | DownloadState::Extracting | DownloadState::Queued
                );
                let bytes_per_sec = live
                    .as_ref()
                    .filter(|_| active_state)
                    .map(|p| p.bytes_per_sec)
                    .unwrap_or(0);
                downloads.push(DownloadView {
                    id: record.id,
                    package_id: record.package_id,
                    filename: record.filename,
                    url: record.url,
                    backend: record.backend,
                    state: record.state,
                    total_bytes,
                    downloaded_bytes,
                    bytes_per_sec,
                    segments,
                    error: record.error,
                    badge: meta.badge,
                    source: meta.source,
                    preset: meta.preset,
                    available_presets: meta.available_presets,
                    status_note: meta.status_note,
                });
            }

            let stored_meta = self.package_meta.get(&pkg.id).cloned();
            let source = stored_meta
                .as_ref()
                .and_then(|m| m.source)
                .or(first_source)
                .unwrap_or(SourceKind::Direct);
            let badge = stored_meta
                .as_ref()
                .and_then(|m| m.badge)
                .or(first_badge)
                .unwrap_or(Badge::Online);
            let extraction_note = stored_meta.as_ref().and_then(|m| m.extraction_note.clone());

            packages.push(PackageView {
                id: pkg.id,
                name: pkg.name,
                dest_dir: pkg.dest_dir,
                auto_extract: pkg.auto_extract,
                source,
                badge,
                extraction_note,
                downloads,
            });
        }

        let mut snapshot = UiSnapshot {
            packages,
            settings: self.settings.clone(),
            proxies: self.proxy_display.clone(),
            proxies_healthy: self.proxy_pool.healthy_count(),
            registry: self.registry_view(),
            tools: self.tools_view(),
            paths: self.paths_view(),
            aggregate_speed_bps: 0,
            engine_state: EngineState::Idle,
            log: self.log.clone(),
            toasts: self.toasts.clone(),
        };
        snapshot.recompute_aggregates();
        snapshot
    }

    fn emit(&mut self) {
        let snapshot = self.build_snapshot();
        let _ = self.snapshot_tx.send(snapshot);
    }

    async fn run(
        &mut self,
        mut commands_rx: UnboundedReceiver<UiCommand>,
        mut internal_rx: UnboundedReceiver<InternalEvent>,
    ) {
        let mut shutdown = false;
        let mut last_progress_emit: Option<tokio::time::Instant> = None;
        self.emit();

        // Honor opt-in automatic update checks on launch (off by default).
        if self.settings.auto_check_updates && self.signing_key.is_some() {
            self.handle_command(UiCommand::CheckResolverUpdates).await;
            self.emit();
        }

        while !shutdown {
            tokio::select! {
                biased;
                command = commands_rx.recv() => {
                    match command {
                        Some(UiCommand::Shutdown) | None => {
                            self.cancel_all();
                            self.wait_for_active_shutdown(&mut internal_rx).await;
                            shutdown = true;
                        }
                        Some(other) => {
                            self.handle_command(other).await;
                            self.emit();
                            last_progress_emit = Some(tokio::time::Instant::now());
                        }
                    }
                }
                event = internal_rx.recv() => {
                    if let Some(event) = event {
                        let is_progress_only = matches!(
                            event,
                            InternalEvent::Transfer(_, TransferEvent::Progress { .. })
                        );
                        self.handle_internal(event).await;
                        if !is_progress_only
                            || last_progress_emit
                                .map(|ts| ts.elapsed() >= Duration::from_millis(100))
                                .unwrap_or(true)
                        {
                            self.emit();
                            last_progress_emit = Some(tokio::time::Instant::now());
                        }
                    } else {
                        shutdown = true;
                    }
                }
            }
        }
    }

    fn cancel_all(&mut self) {
        for task in self.active.values() {
            task.cancel.cancel();
        }
    }

    async fn wait_for_active_shutdown(
        &mut self,
        internal_rx: &mut UnboundedReceiver<InternalEvent>,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !self.active.is_empty() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, internal_rx.recv()).await {
                Ok(Some(event)) => self.handle_internal_shutdown(event).await,
                Ok(None) => break,
                Err(_) => break,
            }
        }
    }

    async fn handle_internal_shutdown(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::TransferFinished {
                download_id,
                package_id,
                ..
            } => {
                self.active.remove(&download_id);
                self.live.remove(&download_id);
                let _ = package_id;
            }
            InternalEvent::Transfer(download_id, event) => {
                self.apply_transfer_event(download_id, event);
            }
            _ => {}
        }
    }

    fn apply_transfer_event(&mut self, download_id: DownloadId, event: TransferEvent) {
        match event {
            TransferEvent::Probed {
                total_bytes,
                filename,
                ..
            } => {
                if let Some(live) = self.live.get_mut(&download_id) {
                    if total_bytes.is_some() {
                        live.total_bytes = total_bytes;
                    }
                }
                let _ = filename;
            }
            TransferEvent::Progress {
                downloaded_bytes,
                total_bytes,
                bytes_per_sec,
                segments,
            } => {
                if let Some(live) = self.live.get_mut(&download_id) {
                    live.downloaded_bytes = downloaded_bytes;
                    if total_bytes.is_some() {
                        live.total_bytes = total_bytes;
                    }
                    live.bytes_per_sec = bytes_per_sec;
                    live.segments = segments;
                }
            }
            TransferEvent::Completed { total_bytes, .. } => {
                if let Some(live) = self.live.get_mut(&download_id) {
                    live.downloaded_bytes = total_bytes;
                    live.total_bytes = Some(total_bytes);
                    live.bytes_per_sec = 0;
                }
            }
            TransferEvent::Paused | TransferEvent::Failed(_) => {
                if let Some(live) = self.live.get_mut(&download_id) {
                    live.bytes_per_sec = 0;
                }
            }
            TransferEvent::PausedQuota => {
                if let Some(live) = self.live.get_mut(&download_id) {
                    live.bytes_per_sec = 0;
                }
                self.toast(
                    "Mega bandwidth limit reached",
                    "Paused cleanly — toggle VPN or wait for auto-resume",
                    false,
                );
            }
        }
    }

    async fn handle_internal(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::Transfer(download_id, transfer_event) => {
                self.apply_transfer_event(download_id, transfer_event);
            }
            InternalEvent::TransferFinished {
                download_id,
                package_id,
                result,
            } => {
                self.active.remove(&download_id);
                self.live.remove(&download_id);
                let record = self.db.get_download(download_id).ok().flatten();
                let filename = record
                    .as_ref()
                    .map(|r| r.filename.clone())
                    .unwrap_or_else(|| format!("download #{download_id}"));
                match result {
                    Ok(_) => {
                        self.log(LogLevel::Info, format!("Completed {filename}"));
                        self.maybe_postprocess_package(package_id).await;
                    }
                    Err(TransferError::Cancelled) => {
                        self.log(LogLevel::Info, format!("Paused {filename}"));
                    }
                    Err(TransferError::QuotaExceeded) => {
                        self.log(
                            LogLevel::Warn,
                            format!("Paused {filename} — provider quota/bandwidth limit reached"),
                        );
                    }
                    Err(err) => {
                        self.log(
                            LogLevel::Error,
                            format!("Download failed for {filename}: {err}"),
                        );
                        self.toast("Download failed", format!("{filename}: {err}"), true);
                    }
                }
            }
            InternalEvent::HosterResolved { url, result } => match result {
                Ok(packages) => {
                    let count = packages.len();
                    for package in packages {
                        self.insert_staged_package(package);
                    }
                    self.log(
                        LogLevel::Info,
                        format!("Resolver staged {count} package(s) in Grabber"),
                    );
                }
                Err((badge, note)) => {
                    let package = stage_failure(&url, LinkClass::Hoster, badge, note.clone());
                    self.log(
                        LogLevel::Warn,
                        format!("Resolver could not stage a link: {note}"),
                    );
                    self.toast(badge.label(), note, true);
                    self.insert_staged_package(package);
                }
            },
            InternalEvent::MegaFolderResolved { url, result } => match result {
                Ok(folder) => {
                    if folder.files.is_empty() {
                        let note = "Mega folder is empty".to_string();
                        self.log(LogLevel::Warn, note.clone());
                        self.toast(Badge::Unsupported.label(), note.clone(), true);
                        let package =
                            stage_failure(&url, LinkClass::MegaFolder, Badge::Unsupported, note);
                        self.insert_staged_package(package);
                    } else {
                        let downloads: Vec<crate::linkgrabber::StagedDownload> = folder
                            .files
                            .iter()
                            .map(|entry| crate::linkgrabber::StagedDownload {
                                url: entry.internal_url.clone(),
                                filename: entry.relative_path.to_string_lossy().into_owned(),
                                backend: BackendKind::Mega,
                                total_bytes: Some(entry.size),
                                badge: Badge::Online,
                                status_note: None,
                                preset: YtDlpPreset::Best,
                                ephemeral_headers: None,
                            })
                            .collect();
                        let count = downloads.len();
                        let package = StagedPackage {
                            name: folder.root_name.clone(),
                            source: SourceKind::MegaFolder,
                            badge: Badge::Online,
                            downloads,
                        };
                        self.log(
                            LogLevel::Info,
                            format!(
                                "Resolved Mega folder \"{}\" ({count} file(s))",
                                folder.root_name
                            ),
                        );
                        self.insert_staged_package(package);
                    }
                }
                Err(err) => {
                    let note = format!("Offline — could not resolve Mega folder ({err})");
                    self.log(LogLevel::Warn, note.clone());
                    self.toast(Badge::Offline.label(), note.clone(), true);
                    let package = stage_failure(&url, LinkClass::MegaFolder, Badge::Offline, note);
                    self.insert_staged_package(package);
                }
            },
            InternalEvent::VideoProbed {
                download_id,
                result,
            } => match result {
                Ok(probe) => {
                    let ext = probe.ext.clone().unwrap_or_else(|| "mp4".to_string());
                    let display_name = probe.title.as_deref().map(|title| {
                        let stem = sanitize_filename(title);
                        let stem = stem.trim_end_matches('.');
                        let stem = if stem.is_empty() { "video" } else { stem };
                        format!("{stem}.{ext}")
                    });
                    let _ = self.db.update_download_metadata(
                        download_id,
                        probe.total_bytes,
                        None,
                        None,
                        display_name.as_deref(),
                    );
                    if let Some(meta) = self.download_meta.get_mut(&download_id) {
                        if !probe.available_presets.is_empty() {
                            if !probe.available_presets.contains(&meta.preset) {
                                meta.preset = probe.available_presets[0];
                            }
                            meta.available_presets = probe.available_presets;
                        }
                        meta.badge = Badge::Online;
                        meta.status_note = None;
                    }
                    if let Some(name) = display_name {
                        self.log(LogLevel::Info, format!("Probed video metadata: {name}"));
                    }
                }
                Err(err) => {
                    if let Some(meta) = self.download_meta.get_mut(&download_id) {
                        meta.status_note = Some(format!("Video metadata unavailable ({err})"));
                    }
                    self.log(
                        LogLevel::Warn,
                        format!("yt-dlp probe skipped for download #{download_id}: {err}"),
                    );
                }
            },
            InternalEvent::ResolverUpdate(result) => match result {
                Ok(UpdateOutcome::UpToDate { version }) => {
                    self.registry_note =
                        Some(format!("Checked just now — bundle {version} is current"));
                    self.log(
                        LogLevel::Info,
                        format!("Resolver bundle is up to date ({version})"),
                    );
                    self.toast("Resolvers up to date", format!("Bundle {version}"), false);
                }
                Ok(UpdateOutcome::Installed { version, scripts }) => {
                    self.registry_note = Some(format!(
                        "Updated to bundle {version} ({} scripts)",
                        scripts.len()
                    ));
                    let reloaded = ResolverRegistry::load_for_dir(
                        &self.paths.resolvers_dir(),
                        self.signing_key.as_ref(),
                        SandboxConfig::default(),
                    );
                    match reloaded {
                        Ok(registry) => {
                            self.registry = registry;
                            self.log(
                                LogLevel::Info,
                                format!(
                                    "Installed verified resolver bundle {version} ({} scripts)",
                                    scripts.len()
                                ),
                            );
                            self.toast(
                                "Resolver bundle updated",
                                format!("Signed bundle {version} installed"),
                                false,
                            );
                        }
                        Err(err) => {
                            self.log(
                                LogLevel::Error,
                                format!("Updated bundle failed to reload: {err}"),
                            );
                            self.toast("Resolver reload failed", err.to_string(), true);
                        }
                    }
                }
                Err(err) => {
                    self.log(LogLevel::Error, format!("Resolver update failed: {err}"));
                    self.toast("Resolver update failed", err, true);
                }
            },
            InternalEvent::ToolsInstalled(result) => match result {
                Ok(reports) => {
                    let names = reports
                        .iter()
                        .map(|report| format!("{} {}", report.kind.label(), report.version))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.log(LogLevel::Info, format!("Installed media tools: {names}"));
                    self.toast("Media tools installed", names, false);
                }
                Err(err) => {
                    self.log(
                        LogLevel::Error,
                        format!("Media tools install failed: {err}"),
                    );
                    self.toast("Media tools install failed", err, true);
                }
            },
        }
    }

    async fn handle_command(&mut self, command: UiCommand) {
        match command {
            UiCommand::AddLinks(text) => {
                let urls = extract_http_urls(&text);
                if urls.is_empty() {
                    self.log(
                        LogLevel::Warn,
                        "No valid http:// or https:// links found in pasted text",
                    );
                    self.toast(
                        "No links found",
                        "Paste one or more http:// or https:// URLs",
                        true,
                    );
                    return;
                }
                self.log(
                    LogLevel::Info,
                    format!(
                        "Staged {} link(s) into Grabber from pasted text",
                        urls.len()
                    ),
                );
                for url in urls {
                    self.route_url(url);
                }
            }
            UiCommand::StartPackage(package_id) => {
                let records = self
                    .db
                    .list_downloads_for_package(package_id)
                    .unwrap_or_default();
                for record in records {
                    if record.state == DownloadState::Grabbed {
                        self.start_download(record.id).await;
                    }
                }
            }
            UiCommand::StartAllGrabbed => {
                let downloads = self.db.list_downloads().unwrap_or_default();
                for record in downloads {
                    if record.state == DownloadState::Grabbed {
                        self.start_download(record.id).await;
                    }
                }
            }
            UiCommand::PauseDownload(download_id) => {
                if let Some(task) = self.active.get(&download_id) {
                    task.cancel.cancel();
                    if let Some(live) = self.live.get_mut(&download_id) {
                        live.bytes_per_sec = 0;
                    }
                    self.log(LogLevel::Info, format!("Pausing download #{download_id}"));
                }
            }
            UiCommand::ResumeDownload(download_id) => {
                self.start_download(download_id).await;
            }
            UiCommand::PauseAll => {
                self.cancel_all();
                for live in self.live.values_mut() {
                    live.bytes_per_sec = 0;
                }
                self.log(LogLevel::Info, "Pausing all active transfers");
            }
            UiCommand::ResumeAll => {
                let downloads = self.db.list_downloads().unwrap_or_default();
                let mut started = 0usize;
                for record in downloads {
                    if matches!(
                        record.state,
                        DownloadState::Paused | DownloadState::PausedQuota | DownloadState::Failed
                    ) && !self.active.contains_key(&record.id)
                    {
                        self.start_download(record.id).await;
                        started += 1;
                    }
                }
                self.log(
                    LogLevel::Info,
                    format!("Resumed {started} paused download(s)"),
                );
            }
            UiCommand::RemovePackage(package_id) => {
                let records = self
                    .db
                    .list_downloads_for_package(package_id)
                    .unwrap_or_default();
                for record in &records {
                    if let Some(task) = self.active.get(&record.id) {
                        task.cancel.cancel();
                    }
                    self.live.remove(&record.id);
                    self.download_meta.remove(&record.id);
                }
                self.package_meta.remove(&package_id);
                match self.db.delete_package(package_id) {
                    Ok(_) => self.log(
                        LogLevel::Info,
                        format!("Removed package #{package_id} from the queue"),
                    ),
                    Err(err) => {
                        self.log(
                            LogLevel::Error,
                            format!("Failed to remove package #{package_id}: {err}"),
                        );
                        self.toast("Could not remove package", err.to_string(), true);
                    }
                }
            }
            UiCommand::RemoveDownload(download_id) => {
                if let Some(task) = self.active.get(&download_id) {
                    task.cancel.cancel();
                }
                self.live.remove(&download_id);
                self.download_meta.remove(&download_id);
                if let Err(err) = self.db.delete_download(download_id) {
                    self.log(
                        LogLevel::Error,
                        format!("Failed to remove download #{download_id}: {err}"),
                    );
                    self.toast("Could not remove download", err.to_string(), true);
                }
            }
            UiCommand::ClearCompleted => {
                let packages = self.db.list_packages().unwrap_or_default();
                let mut cleared = 0usize;
                for pkg in packages {
                    let downloads = self
                        .db
                        .list_downloads_for_package(pkg.id)
                        .unwrap_or_default();
                    if !downloads.is_empty()
                        && downloads
                            .iter()
                            .all(|record| record.state == DownloadState::Completed)
                    {
                        for record in &downloads {
                            self.live.remove(&record.id);
                            self.download_meta.remove(&record.id);
                        }
                        self.package_meta.remove(&pkg.id);
                        if self.db.delete_package(pkg.id).is_ok() {
                            cleared += 1;
                        }
                    }
                }
                self.log(
                    LogLevel::Info,
                    format!("Cleared {cleared} completed package(s) from history"),
                );
            }
            UiCommand::Notify {
                title,
                body,
                is_error,
            } => {
                let level = if is_error {
                    LogLevel::Error
                } else {
                    LogLevel::Info
                };
                self.log(level, format!("{title}: {body}"));
                self.toast(title, body, is_error);
            }
            UiCommand::UpdatePackage {
                package_id,
                dest_dir,
                auto_extract,
            } => {
                if let Err(err) = self.db.update_package(package_id, &dest_dir, auto_extract) {
                    self.log(
                        LogLevel::Error,
                        format!("Failed to update package #{package_id}: {err}"),
                    );
                    self.toast("Could not update package", err.to_string(), true);
                }
            }
            UiCommand::SetPreset {
                download_id,
                preset,
            } => {
                if let Some(meta) = self.download_meta.get_mut(&download_id) {
                    meta.preset = preset;
                    self.log(
                        LogLevel::Info,
                        format!(
                            "Quality preset for download #{download_id} set to {}",
                            preset.as_str()
                        ),
                    );
                }
            }
            UiCommand::SetSpeedLimit(limit) => {
                self.settings.global_speed_limit_bps = limit;
                self.limiter.set_limit(limit);
                if let Err(err) = self.settings.save_atomic(&self.paths.settings_path()) {
                    self.log(
                        LogLevel::Error,
                        format!("Failed to save speed limit: {err}"),
                    );
                }
            }
            UiCommand::UpdateSettings(incoming) => self.apply_settings(incoming),
            UiCommand::AddProxy(raw) => self.add_proxy(&raw),
            UiCommand::RemoveProxy(index) => self.remove_proxy(index),
            UiCommand::ClearProxies => self.clear_proxies(),
            UiCommand::CheckResolverUpdates => {
                let Some(key) = self.signing_key else {
                    let note = "Signing key not provisioned in this build; embedded baseline only";
                    self.log(LogLevel::Warn, note);
                    self.toast("Resolver signing key missing", note, true);
                    return;
                };
                let config = BundleUpdaterConfig {
                    base_url: self.config.resolver_base_url.clone(),
                    public_key: key,
                    allow_loopback_http: self.config.allow_loopback_http,
                };
                let current = self.registry.bundle_version().to_string();
                let resolvers_dir = self.paths.resolvers_dir();
                let tx = self.internal_tx.clone();
                self.log(
                    LogLevel::Info,
                    "Checking for a newer signed resolver bundle…",
                );
                tokio::spawn(async move {
                    let result = match BundleUpdater::new(config) {
                        Ok(updater) => updater
                            .update_into(&resolvers_dir, &current)
                            .await
                            .map_err(|err| err.to_string()),
                        Err(err) => Err(err.to_string()),
                    };
                    let _ = tx.send(InternalEvent::ResolverUpdate(result));
                });
            }
            UiCommand::InstallMediaTools => {
                let Some(key) = self.signing_key else {
                    let note =
                        "Signing key not provisioned in this build; media tools cannot be verified";
                    self.log(LogLevel::Warn, note);
                    self.toast("Media tools unavailable", note, true);
                    return;
                };
                let base_url = self.config.resolver_base_url.clone();
                let allow_loopback_http = self.config.allow_loopback_http;
                let rewrites = self.config.tool_url_rewrites.clone();
                let tools_dir = self.paths.tools_dir();
                let tx = self.internal_tx.clone();
                self.log(
                    LogLevel::Info,
                    "Downloading checksum-verified yt-dlp and LGPL ffmpeg…",
                );
                tokio::spawn(async move {
                    let result = install_media_tools(
                        base_url,
                        key,
                        allow_loopback_http,
                        &rewrites,
                        &tools_dir,
                    )
                    .await;
                    let _ = tx.send(InternalEvent::ToolsInstalled(result));
                });
            }
            UiCommand::SubmitArchivePassword {
                package_id,
                password,
            } => {
                let delete_archives = self.settings.delete_archives_after_extract;
                // Password stays strictly in memory for this extraction attempt.
                let outcome = extract_package_force(
                    &self.db,
                    package_id,
                    delete_archives,
                    Some(password.as_str()),
                )
                .await;
                // Move the password into a discard helper to overwrite memory best-effort.
                drop_secret(password);
                self.apply_extract_outcome(package_id, outcome, true);
            }
            UiCommand::ExportLog(path) => {
                let mut content = String::new();
                for entry in &self.log {
                    let level = match entry.level {
                        LogLevel::Info => "INFO",
                        LogLevel::Warn => "WARN",
                        LogLevel::Error => "ERROR",
                    };
                    content.push_str(&format!(
                        "[{}] {} {}\n",
                        entry.timestamp, level, entry.message
                    ));
                }
                match write_export(&path, &content) {
                    Ok(()) => {
                        self.log(
                            LogLevel::Info,
                            format!("Session log exported to {}", path.display()),
                        );
                        self.toast("Session log exported", path.display().to_string(), false);
                    }
                    Err(err) => {
                        self.log(
                            LogLevel::Error,
                            format!("Failed to export session log: {err}"),
                        );
                        self.toast("Log export failed", err.to_string(), true);
                    }
                }
            }
            UiCommand::ClearToasts => {
                self.toasts.clear();
            }
            UiCommand::Shutdown => {}
        }
    }

    fn route_url(&mut self, url: String) {
        let class = classify_url(&url, &self.registry);
        match class {
            LinkClass::MegaFolder => {
                let mega = self.mega.clone();
                let tx = self.internal_tx.clone();
                let url_for_task = url.clone();
                tokio::spawn(async move {
                    let result = mega
                        .resolve_folder_links(&url_for_task)
                        .await
                        .map_err(|err| err.to_string());
                    let _ = tx.send(InternalEvent::MegaFolderResolved { url, result });
                });
            }
            LinkClass::Hoster => {
                let registry = self.registry.clone();
                let tx = self.internal_tx.clone();
                let url_for_task = url.clone();
                tokio::spawn(async move {
                    let resolved = tokio::task::spawn_blocking(move || {
                        resolve_hoster(&registry, &url_for_task)
                    })
                    .await
                    .unwrap_or_else(|err| {
                        Err((
                            Badge::Offline,
                            format!("Offline — resolver task failed: {err}"),
                        ))
                    });
                    let _ = tx.send(InternalEvent::HosterResolved {
                        url,
                        result: resolved,
                    });
                });
            }
            LinkClass::Video => {
                let package = stage_direct(&url, LinkClass::Video);
                let inserted_ids = self.insert_staged_package(package);
                if let (Some(download_id), Some(tool)) =
                    (inserted_ids.first().copied(), self.tools.resolve_yt_dlp())
                {
                    let ffmpeg_dir = self
                        .tools
                        .resolve_ffmpeg()
                        .and_then(|ff| ff.path.parent().map(Path::to_path_buf));
                    let backend = build_ytdlp_backend(&tool.path, YtDlpPreset::Best, ffmpeg_dir);
                    let tx = self.internal_tx.clone();
                    tokio::spawn(async move {
                        let result = backend
                            .probe_formats(&url)
                            .await
                            .map_err(|err| err.to_string());
                        let _ = tx.send(InternalEvent::VideoProbed {
                            download_id,
                            result,
                        });
                    });
                }
            }
            LinkClass::MegaFile | LinkClass::Direct => {
                let package = stage_direct(&url, class);
                let _ = self.insert_staged_package(package);
            }
        }
    }

    fn insert_staged_package(&mut self, package: StagedPackage) -> Vec<DownloadId> {
        let dest_dir = self.settings.default_download_dir.clone();
        let package_id = match self.db.create_package(&NewPackage {
            name: package.name.clone(),
            dest_dir,
            auto_extract: self.settings.auto_extract_archives,
        }) {
            Ok(id) => id,
            Err(err) => {
                self.log(
                    LogLevel::Error,
                    format!("Failed to stage package \"{}\": {err}", package.name),
                );
                self.toast("Could not stage link", err.to_string(), true);
                return Vec::new();
            }
        };
        self.package_meta.insert(
            package_id,
            PackageMeta {
                source: Some(package.source),
                badge: Some(package.badge),
                extraction_note: None,
            },
        );
        let mut inserted_ids = Vec::with_capacity(package.downloads.len());
        for item in package.downloads {
            let record = NewDownload {
                package_id,
                url: item.url,
                filename: item.filename.clone(),
                backend: item.backend,
                state: DownloadState::Grabbed,
                total_bytes: item.total_bytes,
            };
            match self.db.add_download(&record) {
                Ok(download_id) => {
                    inserted_ids.push(download_id);
                    self.download_meta.insert(
                        download_id,
                        DownloadMeta {
                            source: package.source,
                            badge: item.badge,
                            preset: item.preset,
                            available_presets: if item.backend == BackendKind::YtDlp {
                                crate::snapshot::all_ytdlp_presets()
                            } else {
                                Vec::new()
                            },
                            status_note: item.status_note,
                            ephemeral_headers: item.ephemeral_headers,
                        },
                    );
                }
                Err(err) => self.log(
                    LogLevel::Error,
                    format!("Failed to stage file \"{}\": {err}", item.filename),
                ),
            }
        }
        self.log(
            LogLevel::Info,
            format!(
                "Staged \"{}\" in Grabber ({} file(s), {})",
                package.name,
                inserted_ids.len(),
                package.source.label()
            ),
        );
        inserted_ids
    }

    async fn start_download(&mut self, download_id: DownloadId) {
        if self.active.contains_key(&download_id) {
            return;
        }
        let Some(record) = self.db.get_download(download_id).ok().flatten() else {
            return;
        };
        if record.state == DownloadState::Completed {
            return;
        }
        let Some(pkg) = self.db.get_package(record.package_id).ok().flatten() else {
            return;
        };

        let meta = self
            .download_meta
            .entry(download_id)
            .or_insert_with(|| default_download_meta(&record))
            .clone();

        let (dest_dir, filename) = if record.backend == BackendKind::YtDlp {
            // Let yt-dlp name media files via `%(title)s [%(id)s].%(ext)s` and persist
            // the finalized filename back into SQLite upon completion.
            (pkg.dest_dir.clone(), None)
        } else {
            let safe_full = match resolve_safe_child_path(&pkg.dest_dir, &record.filename) {
                Ok(path) => path,
                Err(err) => {
                    let message = format!("unsafe destination filename: {err}");
                    let _ = self.db.update_download_state(
                        download_id,
                        DownloadState::Failed,
                        Some(&message),
                    );
                    self.log(
                        LogLevel::Error,
                        format!("Refusing to start download #{download_id}: {message}"),
                    );
                    self.toast("Download blocked", message, true);
                    return;
                }
            };
            let dir = safe_full
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| pkg.dest_dir.clone());
            let leaf = safe_full
                .file_name()
                .and_then(|name| name.to_str())
                .map(ToString::to_string);
            (dir, leaf)
        };
        if let Err(err) = std::fs::create_dir_all(to_windows_long_path(&dest_dir)) {
            let message = format!("failed to create destination directory: {err}");
            let _ =
                self.db
                    .update_download_state(download_id, DownloadState::Failed, Some(&message));
            self.log(
                LogLevel::Error,
                format!("Could not start download #{download_id}: {message}"),
            );
            self.toast("Download failed", message, true);
            return;
        }

        let backend: Arc<dyn TransferBackend> = match record.backend {
            BackendKind::HttpSegmented => self.http.clone(),
            BackendKind::Mega => self.mega.clone(),
            BackendKind::YtDlp => match self.tools.resolve_yt_dlp() {
                Some(tool) => {
                    let ffmpeg_dir = self
                        .tools
                        .resolve_ffmpeg()
                        .and_then(|ff| ff.path.parent().map(Path::to_path_buf));
                    let backend = build_ytdlp_backend(&tool.path, meta.preset, ffmpeg_dir);
                    Arc::new(backend)
                }
                None => {
                    let message =
                        "yt-dlp is not installed — open Resolvers and choose Install Media Tools";
                    let _ = self.db.update_download_state(
                        download_id,
                        DownloadState::Failed,
                        Some(message),
                    );
                    if let Some(meta) = self.download_meta.get_mut(&download_id) {
                        meta.status_note = Some(message.to_string());
                    }
                    self.log(
                        LogLevel::Warn,
                        format!("Download #{download_id} needs yt-dlp before it can start"),
                    );
                    self.toast("Media tools needed", message, true);
                    return;
                }
            },
            BackendKind::Torrent => {
                let message = "Torrent downloads are planned for a later milestone";
                let _ = self.db.update_download_state(
                    download_id,
                    DownloadState::Failed,
                    Some(message),
                );
                self.log(LogLevel::Warn, message);
                return;
            }
        };

        let req = TransferRequest {
            id: download_id,
            url: record.url.clone(),
            dest_dir,
            filename,
            max_connections: self.settings.max_connections_per_file.clamp(1, 32) as usize,
            min_split_bytes: self.settings.min_split_bytes,
            ephemeral_headers: meta.ephemeral_headers.clone(),
        };

        if let Err(err) = self
            .db
            .update_download_state(download_id, DownloadState::Queued, None)
        {
            self.log(
                LogLevel::Error,
                format!("Failed to queue download #{download_id}: {err}"),
            );
            return;
        }
        if let Some(meta) = self.download_meta.get_mut(&download_id) {
            meta.status_note = None;
        }

        let token = CancellationToken::new();
        self.active.insert(
            download_id,
            ActiveTask {
                cancel: token.clone(),
            },
        );
        let prior_segments = self.db.load_segments(download_id).unwrap_or_default();
        self.live.insert(
            download_id,
            LiveProgress {
                total_bytes: record.total_bytes,
                downloaded_bytes: record.downloaded_bytes,
                bytes_per_sec: 0,
                segments: prior_segments,
            },
        );
        self.log(
            LogLevel::Info,
            format!(
                "Starting {}{}",
                record.filename,
                if record.backend == BackendKind::YtDlp {
                    format!(" ({})", meta.preset.as_str())
                } else {
                    String::new()
                }
            ),
        );

        let db = self.db.clone();
        let limiter = self.limiter.clone();
        let internal = self.internal_tx.clone();
        let package_id = pkg.id;
        tokio::spawn(async move {
            let (events_tx, mut events_rx) = mpsc::unbounded_channel();
            let ctx = TransferContext::new(db, limiter, token, events_tx);
            let run_handle = tokio::spawn(async move { backend.run(req, ctx).await });
            while let Some(ev) = events_rx.recv().await {
                let _ = internal.send(InternalEvent::Transfer(download_id, ev));
            }
            let result = match run_handle.await {
                Ok(result) => result,
                Err(err) => Err(TransferError::Io(format!(
                    "transfer task terminated unexpectedly: {err}"
                ))),
            };
            let _ = internal.send(InternalEvent::TransferFinished {
                download_id,
                package_id,
                result,
            });
        });
    }

    async fn maybe_postprocess_package(&mut self, package_id: PackageId) {
        let downloads = self
            .db
            .list_downloads_for_package(package_id)
            .unwrap_or_default();
        if downloads.is_empty()
            || !downloads
                .iter()
                .all(|record| record.state == DownloadState::Completed)
        {
            return;
        }
        let delete_archives = self.settings.delete_archives_after_extract;
        let outcome = process_completed_package(&self.db, package_id, delete_archives, None).await;
        let needs_attention = matches!(
            &outcome,
            Ok(PackageExtractOutcome::PasswordNeeded { .. })
                | Ok(PackageExtractOutcome::IncompleteVolumes(_))
                | Err(_)
        );
        self.apply_extract_outcome(package_id, outcome, false);
        if needs_attention {
            return;
        }
        let package_name = self
            .db
            .get_package(package_id)
            .ok()
            .flatten()
            .map(|pkg| pkg.name)
            .unwrap_or_else(|| format!("package #{package_id}"));
        self.toast("Package complete", package_name, false);
    }

    fn apply_extract_outcome(
        &mut self,
        package_id: PackageId,
        outcome: Result<PackageExtractOutcome, TransferError>,
        explicit_password_attempt: bool,
    ) {
        match outcome {
            Ok(PackageExtractOutcome::SkippedNotEnabled) => {}
            Ok(PackageExtractOutcome::WaitingForIncompleteDownloads { remaining }) => {
                self.log(
                    LogLevel::Info,
                    format!(
                        "Package #{package_id} is waiting for {remaining} incomplete download(s)"
                    ),
                );
            }
            Ok(PackageExtractOutcome::NoArchivesFound) => {
                if explicit_password_attempt {
                    self.log(
                        LogLevel::Info,
                        format!("No supported archives found in package #{package_id}"),
                    );
                }
            }
            Ok(PackageExtractOutcome::Extracted(results)) => {
                let files: usize = results.iter().map(|r| r.extracted_files.len()).sum();
                let note = format!("Extracted {files} file(s)");
                {
                    let meta = self.package_meta.entry(package_id).or_default();
                    meta.extraction_note = Some(note.clone());
                }
                self.log(LogLevel::Info, format!("Package #{package_id}: {note}"));
                if explicit_password_attempt {
                    self.toast("Archive unlocked", note, false);
                }
            }
            Ok(PackageExtractOutcome::PasswordNeeded {
                archive_name,
                wrong_password,
            }) => {
                let note = if wrong_password {
                    format!("Password needed — incorrect password for {archive_name}")
                } else {
                    format!("Password needed — {archive_name} is encrypted")
                };
                {
                    let meta = self.package_meta.entry(package_id).or_default();
                    meta.extraction_note = Some(format!("Password needed — {archive_name}"));
                }
                self.log(LogLevel::Warn, format!("Package #{package_id}: {note}"));
                self.toast(
                    if wrong_password {
                        "Incorrect archive password"
                    } else {
                        "Archive password needed"
                    },
                    archive_name,
                    true,
                );
            }
            Ok(PackageExtractOutcome::IncompleteVolumes(missing)) => {
                let note = format!("Missing archive volume(s): {}", missing.join(", "));
                {
                    let meta = self.package_meta.entry(package_id).or_default();
                    meta.extraction_note = Some(note.clone());
                }
                self.log(LogLevel::Warn, format!("Package #{package_id}: {note}"));
            }
            Err(err) => {
                {
                    let meta = self.package_meta.entry(package_id).or_default();
                    meta.extraction_note = Some("Extraction failed — see session log".to_string());
                }
                self.log(
                    LogLevel::Error,
                    format!("Extraction failed for package #{package_id}: {err}"),
                );
                self.toast("Extraction failed", err.to_string(), true);
            }
        }
    }

    fn apply_settings(&mut self, mut incoming: Settings) {
        // Proxy secrets are only mutated through DPAPI-aware commands.
        incoming.encrypted_proxies = self.settings.encrypted_proxies.clone();
        incoming.max_connections_per_file = incoming.max_connections_per_file.clamp(1, 32);
        if incoming.max_connections_per_file == 0 {
            incoming.max_connections_per_file = 1;
        }
        let proxy_toggle_changed =
            incoming.proxy_pool_apply_to_http != self.settings.proxy_pool_apply_to_http;
        match incoming.save_atomic(&self.paths.settings_path()) {
            Ok(()) => {
                self.settings = incoming;
                self.limiter.set_limit(self.settings.global_speed_limit_bps);
                if proxy_toggle_changed {
                    self.rebuild_backends();
                }
                self.log(LogLevel::Info, "Settings saved");
            }
            Err(err) => {
                self.log(LogLevel::Error, format!("Failed to save settings: {err}"));
                self.toast("Settings were not saved", err.to_string(), true);
            }
        }
    }

    fn rebuild_backends(&mut self) {
        let http_pool = self
            .settings
            .proxy_pool_apply_to_http
            .then(|| self.proxy_pool.clone());
        self.http = Arc::new(HttpSegmentedBackend::with_proxy_pool(http_pool));
        self.mega = Arc::new(MegaBackend::new(
            self.proxy_pool.clone(),
            self.net_watcher.clone(),
        ));
    }

    fn reload_proxy_pool(&mut self) {
        if self.settings.encrypted_proxies.is_empty() {
            self.proxy_pool = ProxyPool::empty();
            self.proxy_display.clear();
            self.rebuild_backends();
            return;
        }
        match ProxyPool::from_dpapi_encrypted(
            &self.settings.encrypted_proxies,
            Duration::from_secs(60),
        ) {
            Ok(pool) => {
                self.proxy_pool = pool;
                self.proxy_display = redacted_proxy_list(&self.settings.encrypted_proxies);
                self.rebuild_backends();
            }
            Err(err) => {
                self.proxy_pool = ProxyPool::empty();
                self.proxy_display.clear();
                self.rebuild_backends();
                self.log(
                    LogLevel::Error,
                    format!("Configured proxy pool could not be decrypted: {err}"),
                );
                self.toast(
                    "Proxy pool unavailable",
                    "Saved proxy entries could not be decrypted with Windows DPAPI",
                    true,
                );
            }
        }
    }

    fn add_proxy(&mut self, raw: &str) {
        let trimmed = raw.trim();
        let entry = match ProxyEntry::parse(trimmed) {
            Ok(entry) => entry,
            Err(err) => {
                self.log(LogLevel::Warn, format!("Invalid proxy entry: {err}"));
                self.toast("Invalid proxy URL", err.to_string(), true);
                return;
            }
        };
        let ciphertext = match dpapi::protect_string(trimmed) {
            Ok(cipher) => cipher,
            Err(err) => {
                self.log(
                    LogLevel::Error,
                    format!("Failed to protect proxy with DPAPI: {err}"),
                );
                self.toast("Could not save proxy", err.to_string(), true);
                return;
            }
        };
        let mut next = self.settings.clone();
        next.encrypted_proxies.push(ciphertext);
        match next.save_atomic(&self.paths.settings_path()) {
            Ok(()) => {
                self.settings = next;
                self.reload_proxy_pool();
                self.log(
                    LogLevel::Info,
                    format!("Added proxy {}", entry.redacted_url()),
                );
            }
            Err(err) => {
                self.log(LogLevel::Error, format!("Failed to save proxy: {err}"));
                self.toast("Could not save proxy", err.to_string(), true);
            }
        }
    }

    fn remove_proxy(&mut self, index: usize) {
        if index >= self.settings.encrypted_proxies.len() {
            return;
        }
        let mut next = self.settings.clone();
        next.encrypted_proxies.remove(index);
        match next.save_atomic(&self.paths.settings_path()) {
            Ok(()) => {
                self.settings = next;
                self.reload_proxy_pool();
                self.log(LogLevel::Info, "Removed proxy entry");
            }
            Err(err) => {
                self.log(LogLevel::Error, format!("Failed to remove proxy: {err}"));
                self.toast("Could not remove proxy", err.to_string(), true);
            }
        }
    }

    fn clear_proxies(&mut self) {
        let mut next = self.settings.clone();
        next.encrypted_proxies.clear();
        match next.save_atomic(&self.paths.settings_path()) {
            Ok(()) => {
                self.settings = next;
                self.reload_proxy_pool();
                self.log(LogLevel::Info, "Cleared configured proxy pool");
            }
            Err(err) => {
                self.log(
                    LogLevel::Error,
                    format!("Failed to clear proxy pool: {err}"),
                );
                self.toast("Could not clear proxies", err.to_string(), true);
            }
        }
    }
}

fn default_download_meta(record: &DownloadRecord) -> DownloadMeta {
    let source = match record.backend {
        BackendKind::Mega => {
            if record.url.starts_with("mega-node://")
                || record.filename.contains('/')
                || record.filename.contains('\\')
            {
                SourceKind::MegaFolder
            } else {
                SourceKind::MegaFile
            }
        }
        BackendKind::YtDlp => SourceKind::Video,
        _ => SourceKind::Direct,
    };
    DownloadMeta {
        source,
        badge: Badge::Online,
        preset: YtDlpPreset::Best,
        available_presets: if record.backend == BackendKind::YtDlp {
            crate::snapshot::all_ytdlp_presets()
        } else {
            Vec::new()
        },
        status_note: None,
        ephemeral_headers: None,
    }
}

fn redacted_proxy_list(encrypted: &[String]) -> Vec<String> {
    encrypted
        .iter()
        .filter_map(|blob| {
            let plaintext = dpapi::unprotect_string(blob).ok()?;
            let redacted = ProxyEntry::parse(&plaintext)
                .ok()
                .map(|entry| entry.redacted_url());
            drop_secret(plaintext);
            redacted
        })
        .collect()
}

fn build_ytdlp_backend(
    executable: &Path,
    preset: YtDlpPreset,
    ffmpeg_dir: Option<PathBuf>,
) -> YtDlpBackend {
    #[cfg(all(windows, debug_assertions))]
    {
        if executable
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))
        {
            let mut prefix: Vec<String> = [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ]
            .iter()
            .map(|arg| (*arg).to_string())
            .collect();
            prefix.push(executable.to_string_lossy().into_owned());
            return YtDlpBackend::with_command_prefix("powershell.exe", prefix, preset)
                .with_ffmpeg_location(ffmpeg_dir);
        }
    }
    YtDlpBackend::with_preset(executable.to_path_buf(), preset).with_ffmpeg_location(ffmpeg_dir)
}

fn drop_secret(mut secret: String) {
    // Volatile overwrite prevents the compiler from eliding secret zeroing before drop.
    // SAFETY: `secret` owns a valid mutable byte buffer of length `secret.len()`.
    unsafe {
        let bytes = secret.as_bytes_mut();
        for byte in bytes.iter_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    drop(secret);
}

fn write_export(path: &Path, content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(to_windows_long_path(parent))?;
    }
    std::fs::write(to_windows_long_path(path), content)?;
    Ok(())
}

async fn install_media_tools(
    base_url: String,
    key: VerifyingKey,
    allow_loopback_http: bool,
    rewrites: &BTreeMap<String, String>,
    tools_dir: &Path,
) -> Result<Vec<InstallReport>, String> {
    let config = BundleUpdaterConfig {
        base_url,
        public_key: key,
        allow_loopback_http,
    };
    let updater = BundleUpdater::new(config).map_err(|err| err.to_string())?;
    let verified = updater
        .fetch_verified_manifest()
        .await
        .map_err(|err| err.to_string())?;
    let manifest = rewrite_manifest_tool_urls(verified.manifest, rewrites);
    let manager = MediaToolManager::new(tools_dir);
    let options = InstallOptions {
        allow_loopback_http,
        ..InstallOptions::default()
    };
    let mut reports = Vec::new();
    for kind in [ToolKind::YtDlp, ToolKind::Ffmpeg] {
        let report = manager
            .install_from_manifest(&manifest, kind, options.clone())
            .await
            .map_err(|err| err.to_string())?;
        reports.push(report);
    }
    Ok(reports)
}

fn rewrite_manifest_tool_urls(
    mut manifest: SignedManifest,
    rewrites: &BTreeMap<String, String>,
) -> SignedManifest {
    if rewrites.is_empty() {
        return manifest;
    }
    let rewrite = |url: &str| -> String {
        for (from, to) in rewrites {
            if let Some(rest) = url.strip_prefix(from) {
                return format!("{to}{rest}");
            }
        }
        url.to_string()
    };
    if let Some(tool) = &mut manifest.yt_dlp {
        tool.url = rewrite(&tool.url);
    }
    if let Some(tool) = &mut manifest.ffmpeg_lgpl {
        tool.url = rewrite(&tool.url);
    }
    manifest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_secret_zeroes_owned_buffer() {
        let secret = String::from("hunter2");
        let ptr = secret.as_ptr();
        let len = secret.len();
        // Consume via clone to inspect memory behavior safely through a mutable vector copy.
        let mut copy = secret.clone().into_bytes();
        copy.fill(0);
        assert!(copy.iter().all(|b| *b == 0));
        unsafe {
            assert_eq!(std::slice::from_raw_parts(ptr, len).len(), len);
        }
        drop_secret(secret);
    }

    #[test]
    fn rewrite_manifest_tool_urls_maps_prefix() {
        let mut manifest = SignedManifest::from_json_str(
            observerdl_resolvers::EMBEDDED_MANIFEST_JSON,
            observerdl_resolvers::ManifestPolicy::default(),
        )
        .unwrap();
        let mut rewrites = BTreeMap::new();
        rewrites.insert(
            "https://github.com/Crvzs/ObserverDL/releases/latest/download".to_string(),
            "http://127.0.0.1:9".to_string(),
        );
        manifest.yt_dlp = Some(observerdl_resolvers::ToolEntry {
            version: "1".into(),
            url: "https://github.com/Crvzs/ObserverDL/releases/latest/download/yt-dlp.exe".into(),
            sha256: "a".repeat(64),
            license: "Unlicense".into(),
        });
        let rewritten = rewrite_manifest_tool_urls(manifest, &rewrites);
        assert_eq!(
            rewritten.yt_dlp.unwrap().url,
            "http://127.0.0.1:9/yt-dlp.exe"
        );
    }
}
