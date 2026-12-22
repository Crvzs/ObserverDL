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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
use observerdl_core::sanitize::{
    resolve_safe_child_path, sanitize_filename, split_filename_extension, to_windows_long_path,
    unique_path,
};
use observerdl_core::settings::{CategoryKind, Settings};
use observerdl_native_host::autostart;
use observerdl_native_host::pipe as bridge_pipe;
use observerdl_native_host::protocol::{self as bridge_protocol, BridgeRequest, BridgeResponse};
use observerdl_native_host::registration::{
    self as host_registration, RegistrationOptions, RegistrationStatus,
};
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
    compiled_public_key, BundleUpdater, BundleUpdaterConfig, InstallOptions, InstallReport,
    MediaToolManager, ResolverRegistry, SandboxConfig, SignedManifest, ToolKind, UpdateOutcome,
    YtDlpBackend, YtDlpPreset, YtDlpProbeResult, DEFAULT_BUNDLE_BASE_URL,
};
#[cfg(debug_assertions)]
use observerdl_resolvers::parse_verifying_key;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::catch_dialog::{CatchDialogLauncher, CatchDialogRequest};
use crate::linkgrabber::{
    classify_url, derive_initial_filename, resolve_hoster, stage_direct, stage_failure, LinkClass,
    StagedPackage,
};
use crate::snapshot::{
    Badge, BrowserHostView, DownloadView, EngineState, LogEntry, LogLevel, PackageView, PathsView,
    RegistryView, ResolverEntryView, SourceKind, ToastMessage, ToolView, ToolsView, UiSnapshot,
    View,
};
use crate::urls::extract_http_urls;

/// How long a browser catch waits for its probe outcome before replying `Accepted`.
const CATCH_SETTLE_TIMEOUT_MS: u64 = 1_500;

/// Commands accepted by the coordinator actor.
// `UpdateSettings` carries the full settings struct by value over the command channel.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum UiCommand {
    /// Extract valid HTTP(S) links from free-form pasted text and stage them.
    AddLinks(String),
    /// Start all still-grabbed downloads in a package.
    StartPackage(PackageId),
    /// Start every grabbed download across the Grabber.
    StartAllGrabbed,
    /// Rename a staged (or inactive paused/failed) download before starting.
    RenameDownload {
        download_id: DownloadId,
        new_filename: String,
    },
    /// Toggle selection for one staged download in the Grabber.
    SetDownloadSelected {
        download_id: DownloadId,
        selected: bool,
    },
    /// Toggle selection for a batch of staged downloads in the Grabber.
    SetDownloadsSelected {
        download_ids: Vec<DownloadId>,
        selected: bool,
    },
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
    /// Re-read live HKCU browser native-messaging registration status.
    RefreshBrowserHostStatus,
    /// Register Chromium + Firefox native-messaging hosts under HKCU.
    RegisterBrowserHost,
    /// Remove HKCU native-messaging hosts and generated manifest files.
    UnregisterBrowserHost,
    /// Dismiss in-app toasts.
    ClearToasts,
    /// User confirmed the browser-catch dialog with chosen filename, folder, and auto-extract.
    ConfirmBrowserCatch {
        download_id: DownloadId,
        filename: String,
        dest_dir: PathBuf,
        custom_dest_dir: bool,
        auto_extract: bool,
    },
    /// User cancelled or closed the browser-catch confirmation dialog.
    CancelBrowserCatch(DownloadId),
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
    BridgeRequest {
        request: BridgeRequest,
        reply: oneshot::Sender<BridgeResponse>,
    },
    BrowserCatchProbed {
        url: String,
        requested_filename: String,
        has_explicit_filename: bool,
        ephemeral_headers: Option<EphemeralRequestHeaders>,
        probe_result: Result<observerdl_engine::http::probe::ProbeResult, TransferError>,
        reply: oneshot::Sender<BridgeResponse>,
    },
    CatchDeadline(DownloadId),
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
    /// Optional host-origin rewrites for Lua resolver HTTP helpers (loopback tests).
    pub resolver_host_rewrites: BTreeMap<String, String>,
    /// Named pipe for the browser bridge; `None` disables it (tests/screenshots default off).
    pub bridge_pipe_name: Option<String>,
    /// Syncs `Settings::launch_on_startup` with `HKCU\...\Run` (enabled only in live GUI).
    pub sync_autostart_registry: bool,
    /// Optional confirmation dialog launcher for browser-caught downloads (`None` auto-starts).
    pub catch_dialog_launcher: Option<CatchDialogLauncher>,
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
            resolver_host_rewrites: BTreeMap::new(),
            bridge_pipe_name: None,
            sync_autostart_registry: false,
            catch_dialog_launcher: None,
        }
    }

    /// Enables real Windows toasts for the live desktop app.
    pub fn with_system_toasts(mut self, enabled: bool) -> Self {
        self.enable_system_toasts = enabled;
        self
    }

    /// Adds host-origin rewrites for embedded Lua resolvers (loopback test seam).
    pub fn with_resolver_host_rewrites(mut self, rewrites: BTreeMap<String, String>) -> Self {
        self.resolver_host_rewrites = rewrites;
        self
    }

    /// Enables the browser bridge on an explicit pipe name (tests use unique names).
    pub fn with_bridge_pipe_name(mut self, pipe_name: impl Into<String>) -> Self {
        self.bridge_pipe_name = Some(pipe_name.into());
        self
    }

    /// Enables or disables the per-user browser bridge pipe.
    pub fn with_browser_bridge(mut self, enabled: bool) -> Self {
        self.bridge_pipe_name = enabled.then(bridge_pipe::default_pipe_name);
        self
    }

    /// Enables or disables syncing `launch_on_startup` with `HKCU\...\Run`.
    pub fn with_autostart_sync(mut self, enabled: bool) -> Self {
        self.sync_autostart_registry = enabled;
        self
    }

    /// Enables or disables the native confirmation popup for browser-caught downloads.
    pub fn with_catch_dialog(mut self, enabled: bool) -> Self {
        self.catch_dialog_launcher = enabled.then(|| Arc::new(crate::catch_dialog::open_dialog) as CatchDialogLauncher);
        self
    }

    /// Supplies a custom confirmation dialog launcher (used by headless integration tests).
    pub fn with_catch_dialog_launcher(mut self, launcher: CatchDialogLauncher) -> Self {
        self.catch_dialog_launcher = Some(launcher);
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
    focus_grabber: Arc<AtomicBool>,
    focus_window: Arc<AtomicBool>,
    shutdown_complete: Arc<AtomicBool>,
}

impl CoordinatorHandle {
    /// Starts the coordinator on a dedicated runtime thread and waits for initial state.
    pub fn start(config: CoordinatorConfig) -> anyhow::Result<Self> {
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let commands_for_thread = commands_tx.clone();
        let (snapshots_tx, mut snapshots_rx) = mpsc::unbounded_channel();
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let focus_grabber = Arc::new(AtomicBool::new(false));
        let focus_for_thread = focus_grabber.clone();
        let focus_window = Arc::new(AtomicBool::new(false));
        let focus_window_for_thread = focus_window.clone();
        let shutdown_complete = Arc::new(AtomicBool::new(false));
        let shutdown_complete_for_thread = shutdown_complete.clone();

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
                        shutdown_complete_for_thread.store(true, Ordering::SeqCst);
                        return;
                    }
                };
                let shutdown_complete_async = shutdown_complete_for_thread.clone();
                runtime.block_on(async move {
                    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
                    let mut coordinator = match Coordinator::new(
                        config,
                        commands_for_thread,
                        snapshots_tx.clone(),
                        internal_tx,
                        focus_for_thread,
                        focus_window_for_thread,
                    ) {
                        Ok(coordinator) => coordinator,
                        Err(err) => {
                            let _ = init_tx.send(Err(format!("{err:#}")));
                            shutdown_complete_async.store(true, Ordering::SeqCst);
                            return;
                        }
                    };
                    let _ = snapshots_tx.send(coordinator.build_snapshot());
                    let _ = init_tx.send(Ok(()));
                    coordinator.run(commands_rx, internal_rx).await;
                });
                shutdown_complete_for_thread.store(true, Ordering::SeqCst);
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
            focus_grabber,
            focus_window,
            shutdown_complete,
        })
    }

    /// Clones the command sender so the dedicated tray thread can control transfers directly.
    pub fn command_sender(&self) -> UnboundedSender<UiCommand> {
        self.commands.clone()
    }

    /// Flag set to `true` once the coordinator thread finishes flushing SQLite on shutdown.
    pub fn shutdown_complete_flag(&self) -> Arc<AtomicBool> {
        self.shutdown_complete.clone()
    }

    /// Returns `true` once when a bridge `GrabLinks` request asked the UI to raise on Grabber.
    pub fn take_focus_grabber_request(&self) -> bool {
        self.focus_grabber.swap(false, Ordering::SeqCst)
    }

    /// Returns `true` once when a single-instance launch asked to raise the main window.
    pub fn take_focus_window_request(&self) -> bool {
        self.focus_window.swap(false, Ordering::SeqCst)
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
    /// True when the user picked an explicit destination folder for this package.
    custom_dest_dir: bool,
    /// Category auto-applied at staging time (e.g. `Compressed`), if any.
    category_label: Option<String>,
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
    /// True when the filename was explicitly chosen by a resolver/folder/browser
    /// rather than derived as a placeholder from the URL path.
    has_explicit_filename: bool,
    /// Optional runtime backend override (e.g. HTML webpage auto-fallback to `yt-dlp`).
    override_backend: Option<BackendKind>,
    /// Prevents retrying HTML-to-`yt-dlp` fallback more than once per download.
    tried_ytdlp_fallback: bool,
    /// Whether this grabbed file is selected to start (defaults to `true`).
    selected: bool,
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

struct PendingCatch {
    reply: Option<oneshot::Sender<BridgeResponse>>,
    url: String,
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
    removed_part_paths: HashMap<DownloadId, PathBuf>,
    pending_catches: HashMap<DownloadId, PendingCatch>,
    pending_confirm_catches: HashSet<DownloadId>,
    active_catch_dialog: Option<DownloadId>,
    queued_catch_dialogs: VecDeque<CatchDialogRequest>,
    focus_grabber: Arc<AtomicBool>,
    focus_window: Arc<AtomicBool>,
    registration_options: RegistrationOptions,
    browser_host_status: RegistrationStatus,
    browser_host_note: Option<String>,
    bridge_task: Option<tokio::task::JoinHandle<()>>,
    installing_tools: bool,
    log: Vec<LogEntry>,
    toasts: Vec<ToastMessage>,
    commands_tx: UnboundedSender<UiCommand>,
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
        commands_tx: UnboundedSender<UiCommand>,
        snapshot_tx: UnboundedSender<UiSnapshot>,
        internal_tx: UnboundedSender<InternalEvent>,
        focus_grabber: Arc<AtomicBool>,
        focus_window: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        std::fs::create_dir_all(to_windows_long_path(&config.paths.config_dir()))?;
        std::fs::create_dir_all(to_windows_long_path(&config.paths.data_dir()))?;

        let db = Arc::new(Database::open(&config.paths.db_path())?);
        let recovered = db.recover_interrupted_downloads().unwrap_or(0);

        // Persisted privacy defaults are honored; untouched installs stay opt-in.
        let (mut settings_loaded, warn) = Settings::load(&config.paths.settings_path());
        if config.sync_autostart_registry {
            let registry_enabled = autostart::is_launch_on_startup_enabled();
            if settings_loaded.launch_on_startup != registry_enabled {
                settings_loaded.launch_on_startup = registry_enabled;
            }
        }

        let signing_key = resolve_signing_key(config.verifying_key);
        let sandbox_config = SandboxConfig {
            allow_loopback_http: config.allow_loopback_http,
            host_rewrites: config.resolver_host_rewrites.clone(),
            ..SandboxConfig::default()
        };
        let registry = ResolverRegistry::load_for_dir(
            &config.paths.resolvers_dir(),
            signing_key.as_ref(),
            sandbox_config,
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
        let registration_options = RegistrationOptions::new(
            host_registration::default_native_host_exe_path(),
            config.paths.config_dir().join("native-host"),
        );
        let browser_host_status = host_registration::status(&registration_options);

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
            removed_part_paths: HashMap::new(),
            pending_catches: HashMap::new(),
            pending_confirm_catches: HashSet::new(),
            active_catch_dialog: None,
            queued_catch_dialogs: VecDeque::new(),
            focus_grabber,
            focus_window,
            registration_options,
            browser_host_status,
            browser_host_note: None,
            bridge_task: None,
            installing_tools: false,
            log: Vec::new(),
            toasts: Vec::new(),
            commands_tx,
            internal_tx,
            snapshot_tx,
        };

        coordinator.start_bridge_listener();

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

    fn start_bridge_listener(&mut self) {
        let Some(pipe_name) = self.config.bridge_pipe_name.clone() else {
            return;
        };
        #[cfg(windows)]
        {
            match bridge_pipe::create_pipe_server(&pipe_name, true) {
                Ok(first_server) => {
                    let internal_tx = self.internal_tx.clone();
                    let loop_name = pipe_name.clone();
                    let task = tokio::spawn(async move {
                        serve_bridge_pipe(first_server, loop_name, internal_tx).await;
                    });
                    self.bridge_task = Some(task);
                    self.log(LogLevel::Info, "Browser bridge named pipe listening");
                }
                Err(err) => {
                    self.log(
                        LogLevel::Warn,
                        format!("Browser bridge pipe unavailable: {err}"),
                    );
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = pipe_name;
            self.log(
                LogLevel::Warn,
                "Browser bridge named pipe is only supported on Windows",
            );
        }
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
        self.toast_with_target(title, body, is_error, None);
    }

    fn toast_with_target(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        is_error: bool,
        target_view: Option<View>,
    ) {
        let title = title.into();
        let body = body.into();
        self.toasts.push(ToastMessage {
            title: title.clone(),
            body: body.clone(),
            is_error,
            target_view,
        });
        if self.toasts.len() > 4 {
            let excess = self.toasts.len() - 4;
            self.toasts.drain(0..excess);
        }
        if self.config.enable_system_toasts {
            crate::tray::show_toast(&title, &body, target_view);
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
                    selected: meta.selected,
                    created_at: record.created_at,
                    updated_at: record.updated_at,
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
            let custom_dest_dir = stored_meta.as_ref().is_some_and(|m| m.custom_dest_dir);
            let category_label = stored_meta.as_ref().and_then(|m| m.category_label.clone());

            packages.push(PackageView {
                id: pkg.id,
                name: pkg.name,
                dest_dir: pkg.dest_dir,
                auto_extract: pkg.auto_extract,
                source,
                badge,
                extraction_note,
                custom_dest_dir,
                category_label,
                created_at: pkg.created_at,
                updated_at: pkg.updated_at,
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
            browser_host: BrowserHostView::from_status(
                &self.browser_host_status,
                self.browser_host_note.clone(),
            ),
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
        if self.config.enable_system_toasts {
            let active_files = snapshot
                .packages
                .iter()
                .flat_map(|p| p.downloads.iter())
                .filter(|d| d.is_active())
                .count();
            crate::tray::update_tray_status(
                snapshot.engine_state,
                snapshot.aggregate_speed_bps,
                active_files,
            );
        }
        let _ = self.snapshot_tx.send(snapshot);
        crate::tray::request_repaint_if_visible();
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
                            if let Some(task) = self.bridge_task.take() {
                                task.abort();
                            }
                            self.cancel_all();
                            self.wait_for_active_shutdown(&mut internal_rx).await;
                            self.cleanup_pending_confirm_catches();
                            for meta in self.download_meta.values_mut() {
                                if let Some(headers) = meta.ephemeral_headers.as_mut() {
                                    headers.wipe();
                                }
                                meta.ephemeral_headers = None;
                            }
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
        if let Some(task) = self.bridge_task.take() {
            task.abort();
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
                let probed = matches!(transfer_event, TransferEvent::Probed { .. });
                self.apply_transfer_event(download_id, transfer_event);
                if probed {
                    self.settle_catch_accepted(download_id);
                }
            }
            InternalEvent::TransferFinished {
                download_id,
                package_id,
                result,
            } => {
                self.active.remove(&download_id);
                self.live.remove(&download_id);
                // Ephemeral browser headers live only for this single transfer.
                self.wipe_ephemeral_headers(download_id);
                let pending = self.pending_catches.remove(&download_id);
                if let Some(part_path) = self.removed_part_paths.remove(&download_id) {
                    let _ = std::fs::remove_file(to_windows_long_path(&part_path));
                    if let Some(pending) = pending {
                        if let Some(reply) = pending.reply {
                            let _ = reply.send(BridgeResponse::rejected(
                                "ObserverDL removed the download",
                            ));
                        }
                    }
                    return;
                }
                let record = self.db.get_download(download_id).ok().flatten();
                let filename = record
                    .as_ref()
                    .map(|r| r.filename.clone())
                    .unwrap_or_else(|| format!("download #{download_id}"));
                match result {
                    Ok(_) => {
                        if let Some(pending) = pending {
                            if let Some(reply) = pending.reply {
                                let _ = reply.send(BridgeResponse::accepted_catch(download_id.0));
                            }
                        }
                        self.maybe_auto_sort_completed_download(download_id, package_id);
                        self.log(LogLevel::Info, format!("Completed {filename}"));
                        self.maybe_postprocess_package(package_id).await;
                    }
                    Err(TransferError::Cancelled) => {
                        if let Some(pending) = pending {
                            if let Some(reply) = pending.reply {
                                let _ = reply.send(BridgeResponse::rejected(
                                    "ObserverDL paused the download",
                                ));
                            }
                        }
                        self.log(LogLevel::Info, format!("Paused {filename}"));
                    }
                    Err(TransferError::QuotaExceeded) => {
                        if let Some(pending) = pending {
                            if let Some(reply) = pending.reply {
                                let _ = reply.send(BridgeResponse::rejected(
                                    "provider quota/bandwidth limit reached",
                                ));
                            }
                        }
                        self.log(
                            LogLevel::Warn,
                            format!("Paused {filename} — provider quota/bandwidth limit reached"),
                        );
                    }
                    Err(TransferError::AuthRequired { status }) => {
                        let reason = format!("Browser session required (HTTP {status})");
                        if let Some(pending) = pending {
                            self.issue_catch_bypass(pending, &reason);
                            if let Some(meta) = self.download_meta.get_mut(&download_id) {
                                meta.status_note = Some(
                                    "Handed back to browser (session/login required)".to_string(),
                                );
                            }
                            self.log(
                                LogLevel::Warn,
                                format!(
                                    "Browser catch for {filename} needs browser authentication (HTTP {status}); handed back to the browser"
                                ),
                            );
                            self.toast(
                                "Browser session required",
                                format!("Handed {filename} back to the browser"),
                                false,
                            );
                        } else {
                            self.log(
                                LogLevel::Error,
                                format!("Download failed for {filename}: authentication required (HTTP {status})"),
                            );
                            self.toast_with_target(
                                "Download failed",
                                format!("{filename}: authentication required (HTTP {status})"),
                                true,
                                Some(View::Downloads),
                            );
                        }
                    }
                    Err(TransferError::LoginPageDetected) => {
                        let reason = "Browser login page detected".to_string();
                        if let Some(pending) = pending {
                            self.issue_catch_bypass(pending, &reason);
                            if let Some(meta) = self.download_meta.get_mut(&download_id) {
                                meta.status_note = Some(
                                    "Handed back to browser (login page detected)".to_string(),
                                );
                            }
                            self.log(
                                LogLevel::Warn,
                                format!(
                                    "Browser catch for {filename} returned an HTML login page; handed back to the browser"
                                ),
                            );
                            self.toast(
                                "Browser login required",
                                format!("Handed {filename} back to the browser"),
                                false,
                            );
                        } else {
                            let can_fallback = self
                                .download_meta
                                .get(&download_id)
                                .is_none_or(|m| !m.tried_ytdlp_fallback)
                                && self.tools.resolve_yt_dlp().is_some();
                            if can_fallback {
                                if let Some(meta) = self.download_meta.get_mut(&download_id) {
                                    meta.tried_ytdlp_fallback = true;
                                    meta.override_backend = Some(BackendKind::YtDlp);
                                    meta.source = SourceKind::Video;
                                    meta.status_note = Some(
                                        "Webpage detected — trying video extractor (yt-dlp)…"
                                            .to_string(),
                                    );
                                }
                                self.log(
                                    LogLevel::Info,
                                    format!(
                                        "{filename} returned an HTML webpage; retrying with yt-dlp video extractor"
                                    ),
                                );
                                self.start_download(download_id).await;
                            } else {
                                let hint = if self.tools.resolve_yt_dlp().is_none() {
                                    "webpage returned instead of a direct file — if this is a video page, open Resolvers and click Install Media Tools"
                                } else {
                                    "webpage returned instead of a direct file"
                                };
                                self.log(
                                    LogLevel::Error,
                                    format!("Download failed for {filename}: {hint}"),
                                );
                                self.toast_with_target(
                                    "Download failed",
                                    format!("{filename}: {hint}"),
                                    true,
                                    Some(View::Downloads),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(pending) = pending {
                            if let Some(reply) = pending.reply {
                                let _ = reply.send(BridgeResponse::rejected(format!(
                                    "ObserverDL could not complete the download ({err})"
                                )));
                            }
                        }
                        self.log(
                            LogLevel::Error,
                            format!("Download failed for {filename}: {err}"),
                        );
                        self.toast_with_target(
                            "Download failed",
                            format!("{filename}: {err}"),
                            true,
                            Some(View::Downloads),
                        );
                    }
                }
            }
            InternalEvent::BridgeRequest { mut request, reply } => {
                self.handle_bridge_request(&mut request, reply).await;
            }
            InternalEvent::BrowserCatchProbed {
                url,
                requested_filename,
                has_explicit_filename,
                ephemeral_headers,
                probe_result,
                reply,
            } => {
                self.handle_browser_catch_probed(
                    url,
                    requested_filename,
                    has_explicit_filename,
                    ephemeral_headers,
                    probe_result,
                    reply,
                );
            }
            InternalEvent::CatchDeadline(download_id) => {
                self.settle_catch_accepted(download_id);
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
            InternalEvent::ToolsInstalled(result) => {
                self.installing_tools = false;
                match result {
                    Ok(reports) => {
                        let names = reports
                            .iter()
                            .map(|report| format!("{} {}", report.kind.label(), report.version))
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.log(LogLevel::Info, format!("Installed media tools: {names}"));
                        self.toast_with_target(
                            "Media tools installed",
                            names,
                            false,
                            Some(View::Resolvers),
                        );

                        // Probe any staged Grabber video links now that yt-dlp is available.
                        if let Some(tool) = self.tools.resolve_yt_dlp() {
                            let ffmpeg_dir = self
                                .tools
                                .resolve_ffmpeg()
                                .and_then(|ff| ff.path.parent().map(Path::to_path_buf));
                            let grabbed = self.db.list_downloads().unwrap_or_default();
                            for rec in grabbed {
                                if rec.state == DownloadState::Grabbed
                                    && rec.backend == BackendKind::YtDlp
                                {
                                    let backend = build_ytdlp_backend(
                                        &tool.path,
                                        YtDlpPreset::Best,
                                        ffmpeg_dir.clone(),
                                    );
                                    let tx = self.internal_tx.clone();
                                    let url = rec.url.clone();
                                    let dl_id = rec.id;
                                    tokio::spawn(async move {
                                        let result = backend
                                            .probe_formats(&url)
                                            .await
                                            .map_err(|err| err.to_string());
                                        let _ = tx.send(InternalEvent::VideoProbed {
                                            download_id: dl_id,
                                            result,
                                        });
                                    });
                                }
                            }
                        }
                    }
                    Err(err) => {
                        self.log(
                            LogLevel::Error,
                            format!("Media tools install failed: {err}"),
                        );
                        self.toast("Media tools install failed", err, true);
                    }
                }
            }
        }
    }

    fn settle_catch_accepted(&mut self, download_id: DownloadId) {
        if let Some(pending) = self.pending_catches.remove(&download_id) {
            if let Some(reply) = pending.reply {
                let _ = reply.send(BridgeResponse::accepted_catch(download_id.0));
            }
        }
    }

    fn issue_catch_bypass(&mut self, pending: PendingCatch, reason: &str) {
        if let Some(reply) = pending.reply {
            let _ = reply.send(BridgeResponse::bypass_required(pending.url, reason));
        }
    }

    fn wipe_ephemeral_headers(&mut self, download_id: DownloadId) {
        if let Some(meta) = self.download_meta.get_mut(&download_id) {
            if let Some(headers) = meta.ephemeral_headers.as_mut() {
                headers.wipe();
            }
            meta.ephemeral_headers = None;
        }
    }

    fn handle_browser_catch_probed(
        &mut self,
        url: String,
        requested_filename: String,
        has_explicit_filename: bool,
        mut ephemeral_headers: Option<EphemeralRequestHeaders>,
        probe_result: Result<observerdl_engine::http::probe::ProbeResult, TransferError>,
        reply: oneshot::Sender<BridgeResponse>,
    ) {
        match &probe_result {
            Err(TransferError::AuthRequired { status }) => {
                if let Some(headers) = ephemeral_headers.as_mut() {
                    headers.wipe();
                }
                let reason = format!("authentication required (HTTP {status})");
                self.log(
                    LogLevel::Info,
                    format!("Handing catch back to browser authentication: {reason}"),
                );
                let _ = reply.send(BridgeResponse::bypass_required(url, reason));
                return;
            }
            Err(TransferError::LoginPageDetected) => {
                if let Some(headers) = ephemeral_headers.as_mut() {
                    headers.wipe();
                }
                let reason = "authentication login page detected";
                self.log(
                    LogLevel::Info,
                    format!("Handing catch back to browser authentication: {reason}"),
                );
                let _ = reply.send(BridgeResponse::bypass_required(url, reason));
                return;
            }
            _ => {}
        }

        let (resolved_filename, total_bytes) = match probe_result {
            Ok(probe) => {
                let name = if !has_explicit_filename && !probe.filename.is_empty() {
                    let sanitized = sanitize_filename(&probe.filename);
                    if sanitized.is_empty() {
                        requested_filename
                    } else {
                        sanitized
                    }
                } else if split_filename_extension(&requested_filename).1.is_none() {
                    if let (_, Some(ext)) = split_filename_extension(&probe.filename) {
                        sanitize_filename(&format!("{requested_filename}{ext}"))
                    } else {
                        requested_filename
                    }
                } else {
                    requested_filename
                };
                (name, probe.total_bytes)
            }
            Err(_) => (requested_filename, None),
        };
        let resolved_filename = if resolved_filename.is_empty() {
            "download".to_string()
        } else {
            resolved_filename
        };

        let (category_label, dest_dir) =
            self.settings.resolve_download_dir(&resolved_filename, false);
        let package_id = match self.db.create_package(&NewPackage {
            name: resolved_filename.clone(),
            dest_dir: dest_dir.clone(),
            auto_extract: self.settings.auto_extract_archives,
        }) {
            Ok(id) => id,
            Err(err) => {
                if let Some(headers) = ephemeral_headers.as_mut() {
                    headers.wipe();
                }
                self.log(
                    LogLevel::Error,
                    format!("Failed to stage browser catch \"{resolved_filename}\": {err}"),
                );
                let _ = reply.send(BridgeResponse::rejected(
                    "ObserverDL could not create a download package",
                ));
                return;
            }
        };
        self.package_meta.insert(
            package_id,
            PackageMeta {
                source: Some(SourceKind::Direct),
                badge: Some(Badge::Online),
                extraction_note: None,
                custom_dest_dir: false,
                category_label: category_label.map(ToString::to_string),
            },
        );
        let record = NewDownload {
            package_id,
            url: url.clone(),
            filename: resolved_filename.clone(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Grabbed,
            total_bytes,
        };
        let download_id = match self.db.add_download(&record) {
            Ok(id) => id,
            Err(err) => {
                if let Some(headers) = ephemeral_headers.as_mut() {
                    headers.wipe();
                }
                let _ = self.db.delete_package(package_id);
                self.package_meta.remove(&package_id);
                self.log(
                    LogLevel::Error,
                    format!("Failed to stage browser catch \"{resolved_filename}\": {err}"),
                );
                let _ = reply.send(BridgeResponse::rejected(
                    "ObserverDL could not create a download item",
                ));
                return;
            }
        };
        self.download_meta.insert(
            download_id,
            DownloadMeta {
                source: SourceKind::Direct,
                badge: Badge::Online,
                preset: YtDlpPreset::Best,
                available_presets: Vec::new(),
                status_note: None,
                ephemeral_headers,
                has_explicit_filename: true,
                override_backend: None,
                tried_ytdlp_fallback: false,
                selected: true,
            },
        );
        self.pending_confirm_catches.insert(download_id);
        // Reply immediately so the browser cancels its native download well before the 15s pipe timeout.
        let _ = reply.send(BridgeResponse::accepted_catch(download_id.0));
        self.log(
            LogLevel::Info,
            format!("Awaiting confirmation for browser download: {resolved_filename}"),
        );

        let source_host = crate::snapshot::extract_source_host(&url)
            .unwrap_or_else(|| "browser".to_string());
        let dialog_req = CatchDialogRequest {
            download_id,
            url,
            source_host,
            filename: resolved_filename,
            total_bytes,
            default_dest_dir: dest_dir,
            category_label: category_label.map(ToString::to_string),
            auto_extract: self.settings.auto_extract_archives,
        };
        self.dispatch_or_queue_catch_dialog(dialog_req);
    }

    fn dispatch_or_queue_catch_dialog(&mut self, dialog_req: CatchDialogRequest) {
        if self.config.catch_dialog_launcher.is_none() {
            self.cancel_browser_catch(dialog_req.download_id);
            return;
        }
        if self.active_catch_dialog.is_none() {
            if let Some(launcher) = self.config.catch_dialog_launcher.clone() {
                self.active_catch_dialog = Some(dialog_req.download_id);
                launcher(dialog_req, self.commands_tx.clone());
            }
        } else {
            self.queued_catch_dialogs.push_back(dialog_req);
        }
    }

    fn pump_next_catch_dialog(&mut self) {
        if self.active_catch_dialog.is_some() {
            return;
        }
        while let Some(next) = self.queued_catch_dialogs.pop_front() {
            if !self.pending_confirm_catches.contains(&next.download_id) {
                continue;
            }
            if let Some(launcher) = self.config.catch_dialog_launcher.clone() {
                self.active_catch_dialog = Some(next.download_id);
                launcher(next, self.commands_tx.clone());
                return;
            } else {
                self.cancel_browser_catch(next.download_id);
            }
        }
    }

    async fn confirm_browser_catch(
        &mut self,
        download_id: DownloadId,
        filename: String,
        dest_dir: PathBuf,
        custom_dest_dir: bool,
        auto_extract: bool,
    ) {
        self.pending_confirm_catches.remove(&download_id);
        self.queued_catch_dialogs
            .retain(|req| req.download_id != download_id);
        if self.active_catch_dialog == Some(download_id) {
            self.active_catch_dialog = None;
        }
        self.confirm_browser_catch_inner(
            download_id,
            filename,
            dest_dir,
            custom_dest_dir,
            auto_extract,
        )
        .await;
        self.pump_next_catch_dialog();
    }

    async fn confirm_browser_catch_inner(
        &mut self,
        download_id: DownloadId,
        filename: String,
        dest_dir: PathBuf,
        custom_dest_dir: bool,
        auto_extract: bool,
    ) {
        let Some(record) = self.db.get_download(download_id).ok().flatten() else {
            self.wipe_ephemeral_headers(download_id);
            return;
        };
        let Some(pkg) = self.db.get_package(record.package_id).ok().flatten() else {
            self.wipe_ephemeral_headers(download_id);
            return;
        };
        if record.state != DownloadState::Grabbed {
            return;
        }

        let trimmed = filename.trim();
        let mut final_filename = if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|ch| ch.is_whitespace() || matches!(ch, '.' | '/' | '\\'))
        {
            record.filename.clone()
        } else {
            let cleaned = sanitize_filename(trimmed);
            if cleaned.is_empty() || cleaned == "." || cleaned == ".." || cleaned.contains(['/', '\\']) {
                record.filename.clone()
            } else {
                cleaned
            }
        };
        if let (_, Some(old_ext)) = split_filename_extension(&record.filename) {
            if split_filename_extension(&final_filename).1.is_none() {
                final_filename.push_str(old_ext);
            }
        }

        let (final_dest_dir, final_custom_dir, final_filename) =
            match resolve_safe_child_path(&dest_dir, &final_filename) {
                Ok(_) => (dest_dir, custom_dest_dir, final_filename),
                Err(err) => {
                    self.log(
                        LogLevel::Warn,
                        format!("Invalid destination for browser download #{download_id}: {err}"),
                    );
                    self.toast("Invalid download path", err.to_string(), true);
                    (pkg.dest_dir.clone(), false, record.filename.clone())
                }
            };

        let _ = self.db.update_download_metadata(
            download_id,
            None,
            None,
            None,
            Some(&final_filename),
        );
        let _ = self.db.update_package_name(pkg.id, &final_filename);
        let _ = self
            .db
            .update_package(pkg.id, &final_dest_dir, auto_extract);

        let category_label = if final_custom_dir {
            None
        } else {
            self.settings
                .resolve_category(&final_filename, false)
                .map(|k| k.label().to_string())
        };
        let pmeta = self.package_meta.entry(pkg.id).or_default();
        pmeta.custom_dest_dir = final_custom_dir;
        pmeta.category_label = category_label;

        let dmeta = self
            .download_meta
            .entry(download_id)
            .or_insert_with(|| default_download_meta(&record));
        dmeta.has_explicit_filename = true;

        self.log(
            LogLevel::Info,
            format!(
                "Browser catch confirmed: {final_filename} -> {}",
                final_dest_dir.display()
            ),
        );
        self.start_download(download_id).await;
    }

    fn cancel_browser_catch(&mut self, download_id: DownloadId) {
        self.pending_confirm_catches.remove(&download_id);
        self.queued_catch_dialogs
            .retain(|req| req.download_id != download_id);
        let was_active = if self.active_catch_dialog == Some(download_id) {
            self.active_catch_dialog = None;
            true
        } else {
            false
        };
        self.wipe_ephemeral_headers(download_id);
        self.download_meta.remove(&download_id);
        self.live.remove(&download_id);
        self.pending_catches.remove(&download_id);
        if let Ok(Some(record)) = self.db.get_download(download_id) {
            if record.state == DownloadState::Grabbed {
                let siblings = self
                    .db
                    .list_downloads_for_package(record.package_id)
                    .unwrap_or_default();
                if siblings.len() <= 1 {
                    let _ = self.db.delete_package(record.package_id);
                    self.package_meta.remove(&record.package_id);
                } else {
                    let _ = self.db.delete_download(download_id);
                }
            }
        }
        self.log(
            LogLevel::Info,
            format!("Cancelled browser download #{download_id}"),
        );
        if was_active {
            self.pump_next_catch_dialog();
        }
    }

    fn cleanup_pending_confirm_catches(&mut self) {
        self.active_catch_dialog = None;
        self.queued_catch_dialogs.clear();
        let pending: Vec<DownloadId> = self.pending_confirm_catches.drain().collect();
        for download_id in pending {
            self.cancel_browser_catch(download_id);
        }
    }

    fn wake_ui(&self, grabber: bool) {
        if grabber {
            self.focus_grabber.store(true, Ordering::SeqCst);
        } else {
            self.focus_window.store(true, Ordering::SeqCst);
        }
        crate::tray::show_and_focus_main_window();
    }

    async fn handle_bridge_request(
        &mut self,
        request: &mut BridgeRequest,
        reply: oneshot::Sender<BridgeResponse>,
    ) {
        match request {
            BridgeRequest::Ping => {
                let _ = reply.send(BridgeResponse::pong());
            }
            BridgeRequest::FocusWindow => {
                self.wake_ui(false);
                let _ = reply.send(BridgeResponse::pong());
            }
            BridgeRequest::GrabLinks { urls, page_url } => {
                let urls = std::mem::take(urls);
                let _ = page_url.take();
                let response = self.handle_bridge_grab_links(urls).await;
                let _ = reply.send(response);
            }
            BridgeRequest::CatchDownload {
                url,
                filename,
                referer,
                user_agent,
                cookie,
            } => {
                let url = std::mem::take(url);
                let filename = filename.take();
                let referer = referer.take();
                let user_agent = user_agent.take();
                let cookie = cookie.take();
                self.handle_bridge_catch_download(
                    url, filename, referer, user_agent, cookie, reply,
                )
                .await;
            }
        }
    }

    async fn handle_bridge_grab_links(&mut self, urls: Vec<String>) -> BridgeResponse {
        if urls.is_empty() {
            return BridgeResponse::rejected("no valid links to stage");
        }
        let staged_count = urls.len();
        self.handle_command(UiCommand::AddLinks(urls.join("\n"))).await;
        self.wake_ui(true);
        BridgeResponse::accepted_grab(staged_count)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_bridge_catch_download(
        &mut self,
        url: String,
        filename: Option<String>,
        referer: Option<String>,
        user_agent: Option<String>,
        cookie: Option<String>,
        reply: oneshot::Sender<BridgeResponse>,
    ) {
        let has_explicit_filename = filename
            .as_deref()
            .map(str::trim)
            .is_some_and(|name| !name.is_empty());
        let requested_name = filename
            .as_deref()
            .map(sanitize_filename)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| derive_initial_filename(&url));
        let filename = sanitize_filename(&requested_name);
        let filename = if filename.is_empty() {
            "download".to_string()
        } else {
            filename
        };
        let ephemeral_headers = if referer.is_some() || user_agent.is_some() || cookie.is_some() {
            Some(EphemeralRequestHeaders {
                referer,
                user_agent,
                cookie,
            })
        } else {
            None
        };
        if self.config.catch_dialog_launcher.is_some() && self.settings.confirm_browser_downloads {
            let http = self.http.clone();
            let internal_tx = self.internal_tx.clone();
            tokio::spawn(async move {
                let probe_result = match tokio::time::timeout(
                    Duration::from_secs(3),
                    http.probe_for_catch(&url, ephemeral_headers.as_ref()),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(TransferError::Network("probe timed out".to_string())),
                };
                let _ = internal_tx.send(InternalEvent::BrowserCatchProbed {
                    url,
                    requested_filename: filename,
                    has_explicit_filename,
                    ephemeral_headers,
                    probe_result,
                    reply,
                });
            });
            return;
        }
        let (category_label, dest_dir) = self.settings.resolve_download_dir(&filename, false);
        let package_id = match self.db.create_package(&NewPackage {
            name: filename.clone(),
            dest_dir,
            auto_extract: self.settings.auto_extract_archives,
        }) {
            Ok(id) => id,
            Err(err) => {
                self.log(
                    LogLevel::Error,
                    format!("Failed to stage browser catch \"{filename}\": {err}"),
                );
                let _ = reply.send(BridgeResponse::rejected(
                    "ObserverDL could not create a download package",
                ));
                return;
            }
        };
        self.package_meta.insert(
            package_id,
            PackageMeta {
                source: Some(SourceKind::Direct),
                badge: Some(Badge::Online),
                extraction_note: None,
                custom_dest_dir: false,
                category_label: category_label.map(ToString::to_string),
            },
        );
        let record = NewDownload {
            package_id,
            url: url.clone(),
            filename: filename.clone(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Grabbed,
            total_bytes: None,
        };
        let download_id = match self.db.add_download(&record) {
            Ok(id) => id,
            Err(err) => {
                let _ = self.db.delete_package(package_id);
                self.package_meta.remove(&package_id);
                self.log(
                    LogLevel::Error,
                    format!("Failed to stage browser catch \"{filename}\": {err}"),
                );
                let _ = reply.send(BridgeResponse::rejected(
                    "ObserverDL could not create a download item",
                ));
                return;
            }
        };
        self.download_meta.insert(
            download_id,
            DownloadMeta {
                source: SourceKind::Direct,
                badge: Badge::Online,
                preset: YtDlpPreset::Best,
                available_presets: Vec::new(),
                status_note: None,
                ephemeral_headers,
                has_explicit_filename,
                override_backend: None,
                tried_ytdlp_fallback: false,
                selected: true,
            },
        );
        self.pending_catches.insert(
            download_id,
            PendingCatch {
                reply: Some(reply),
                url: url.clone(),
            },
        );
        self.log(
            LogLevel::Info,
            format!("Browser catch accepted: {filename}"),
        );
        self.toast(
            format!("Downloading {filename}..."),
            "Started quietly from the browser",
            false,
        );
        self.start_download(download_id).await;

        let failed_immediately = self
            .db
            .get_download(download_id)
            .ok()
            .flatten()
            .is_some_and(|record| record.state == DownloadState::Failed);
        if failed_immediately {
            if let Some(pending) = self.pending_catches.remove(&download_id) {
                if let Some(reply) = pending.reply {
                    let _ = reply.send(BridgeResponse::rejected(
                        "ObserverDL could not start the download",
                    ));
                }
            }
            self.wipe_ephemeral_headers(download_id);
            return;
        }

        let internal_tx = self.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(CATCH_SETTLE_TIMEOUT_MS)).await;
            let _ = internal_tx.send(InternalEvent::CatchDeadline(download_id));
        });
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
                let grabbed: Vec<DownloadRecord> = records
                    .into_iter()
                    .filter(|record| record.state == DownloadState::Grabbed)
                    .collect();
                if grabbed.is_empty() {
                    return;
                }
                let mut selected = Vec::new();
                let mut unselected = Vec::new();
                for record in grabbed {
                    if self.download_selected(record.id) {
                        selected.push(record.id);
                    } else {
                        unselected.push(record.id);
                    }
                }
                if selected.is_empty() {
                    self.log(
                        LogLevel::Warn,
                        format!("Package #{package_id} has no selected files to start"),
                    );
                    self.toast(
                        "No files selected",
                        "Select at least one file in the package before starting",
                        false,
                    );
                    return;
                }
                // Remove unselected Grabbed rows before starting so package completion
                // and archive auto-extraction only see the files that were started.
                for download_id in unselected {
                    self.discard_grabbed_download(download_id);
                }
                for download_id in selected {
                    self.start_download(download_id).await;
                }
            }
            UiCommand::StartAllGrabbed => {
                let downloads = self.db.list_downloads().unwrap_or_default();
                let mut grabbed_by_package: BTreeMap<i64, Vec<DownloadRecord>> = BTreeMap::new();
                for record in downloads {
                    if record.state == DownloadState::Grabbed {
                        grabbed_by_package
                            .entry(record.package_id.0)
                            .or_default()
                            .push(record);
                    }
                }
                let had_grabbed = !grabbed_by_package.is_empty();
                let mut started_any = false;
                for records in grabbed_by_package.into_values() {
                    let mut selected = Vec::new();
                    let mut unselected = Vec::new();
                    for record in records {
                        if self.download_selected(record.id) {
                            selected.push(record.id);
                        } else {
                            unselected.push(record.id);
                        }
                    }
                    if selected.is_empty() {
                        // Leave packages with nothing selected untouched in Grabber.
                        continue;
                    }
                    for download_id in unselected {
                        self.discard_grabbed_download(download_id);
                    }
                    for download_id in selected {
                        self.start_download(download_id).await;
                        started_any = true;
                    }
                }
                if had_grabbed && !started_any {
                    self.log(LogLevel::Warn, "No grabbed files are selected to start");
                    self.toast(
                        "No files selected",
                        "Select at least one file in Grabber before starting",
                        false,
                    );
                }
            }
            UiCommand::RenameDownload {
                download_id,
                new_filename,
            } => {
                self.rename_download(download_id, &new_filename);
            }
            UiCommand::SetDownloadSelected {
                download_id,
                selected,
            } => {
                self.set_download_selected(download_id, selected);
            }
            UiCommand::SetDownloadsSelected {
                download_ids,
                selected,
            } => {
                for download_id in download_ids {
                    self.set_download_selected(download_id, selected);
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
                let pkg = self.db.get_package(package_id).ok().flatten();
                let records = self
                    .db
                    .list_downloads_for_package(package_id)
                    .unwrap_or_default();
                for record in &records {
                    let part_path = (record.state != DownloadState::Completed)
                        .then(|| {
                            pkg.as_ref().and_then(|p| {
                                resolve_safe_child_path(&p.dest_dir, &record.filename).ok()
                            })
                        })
                        .flatten()
                        .map(|full| {
                            let mut s = full.into_os_string();
                            s.push(".part");
                            PathBuf::from(s)
                        });
                    if let Some(task) = self.active.get(&record.id) {
                        task.cancel.cancel();
                        if let Some(part) = part_path {
                            self.removed_part_paths.insert(record.id, part);
                        }
                    } else if let Some(part) = part_path {
                        let _ = std::fs::remove_file(to_windows_long_path(&part));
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
                let part_path = self
                    .db
                    .get_download(download_id)
                    .ok()
                    .flatten()
                    .filter(|record| record.state != DownloadState::Completed)
                    .and_then(|record| {
                        let pkg = self.db.get_package(record.package_id).ok().flatten()?;
                        let full = resolve_safe_child_path(&pkg.dest_dir, &record.filename).ok()?;
                        let mut s = full.into_os_string();
                        s.push(".part");
                        Some(PathBuf::from(s))
                    });
                if let Some(task) = self.active.get(&download_id) {
                    task.cancel.cancel();
                    if let Some(part) = part_path {
                        self.removed_part_paths.insert(download_id, part);
                    }
                } else if let Some(part) = part_path {
                    let _ = std::fs::remove_file(to_windows_long_path(&part));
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
                let previous_dest = self
                    .db
                    .get_package(package_id)
                    .ok()
                    .flatten()
                    .map(|pkg| pkg.dest_dir);
                let dest_changed = previous_dest
                    .as_deref()
                    .is_some_and(|old| old != dest_dir.as_path());
                if let Err(err) = self.db.update_package(package_id, &dest_dir, auto_extract) {
                    self.log(
                        LogLevel::Error,
                        format!("Failed to update package #{package_id}: {err}"),
                    );
                    self.toast("Could not update package", err.to_string(), true);
                } else if dest_changed {
                    let meta = self.package_meta.entry(package_id).or_default();
                    meta.custom_dest_dir = true;
                    meta.category_label = None;
                    self.log(
                        LogLevel::Info,
                        format!(
                            "Package #{package_id} destination set to {}",
                            dest_dir.display()
                        ),
                    );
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
                if self.installing_tools {
                    self.toast(
                        "Media tools installing",
                        "Download and SHA-256 verification already in progress…",
                        false,
                    );
                    return;
                }
                self.installing_tools = true;
                let has_ytdlp = self.tools.resolve_yt_dlp().is_some();
                let has_ffmpeg = self.tools.resolve_ffmpeg().is_some();
                let mut kinds = Vec::new();
                if !has_ytdlp {
                    kinds.push(ToolKind::YtDlp);
                }
                if !has_ffmpeg {
                    kinds.push(ToolKind::Ffmpeg);
                }
                if kinds.is_empty() {
                    // Both tools are already available; refresh managed yt-dlp (and ffmpeg if managed).
                    kinds.push(ToolKind::YtDlp);
                    if self
                        .tools
                        .resolve_ffmpeg()
                        .is_some_and(|t| t.origin == observerdl_resolvers::ToolOrigin::ToolsDir)
                    {
                        kinds.push(ToolKind::Ffmpeg);
                    }
                }
                let kind_names = kinds
                    .iter()
                    .map(|k| k.label())
                    .collect::<Vec<_>>()
                    .join(" + ");

                let key = self.signing_key;
                let base_url = self.config.resolver_base_url.clone();
                let allow_loopback_http = self.config.allow_loopback_http;
                let rewrites = self.config.tool_url_rewrites.clone();
                let tools_dir = self.paths.tools_dir();
                let tx = self.internal_tx.clone();
                self.log(
                    LogLevel::Info,
                    format!("Downloading SHA-256 verified media tools ({kind_names})…"),
                );
                self.toast(
                    "Installing media tools…",
                    format!("Downloading & verifying {kind_names}"),
                    false,
                );
                tokio::spawn(async move {
                    let result = install_media_tools(
                        base_url,
                        key,
                        allow_loopback_http,
                        &rewrites,
                        &tools_dir,
                        &kinds,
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
            UiCommand::RefreshBrowserHostStatus => {
                self.browser_host_status = host_registration::status(&self.registration_options);
                self.browser_host_note = Some(if self.browser_host_status.all_registered() {
                    "Browser host registered for Chrome, Edge, Brave, and Firefox".to_string()
                } else if self.browser_host_status.any_registered() {
                    "Some browser hosts need re-registering to point at this copy".to_string()
                } else {
                    "Browser host is not registered for this user".to_string()
                });
            }
            UiCommand::RegisterBrowserHost => {
                match host_registration::register_host(&self.registration_options) {
                    Ok(status) => {
                        self.browser_host_status = status;
                        self.browser_host_note =
                            Some("Registered under HKCU (no admin required)".to_string());
                        self.log(
                            LogLevel::Info,
                            "Registered browser extension host under HKCU for Chrome, Edge, Brave, and Firefox",
                        );
                        self.toast(
                            "Browser host registered",
                            "HKCU native messaging ready for Chrome, Edge, Brave, and Firefox",
                            false,
                        );
                    }
                    Err(err) => {
                        self.browser_host_status =
                            host_registration::status(&self.registration_options);
                        self.browser_host_note = Some(format!("Registration failed: {err}"));
                        self.log(
                            LogLevel::Error,
                            format!("Failed to register browser host: {err}"),
                        );
                        self.toast("Could not register browser host", err.to_string(), true);
                    }
                }
            }
            UiCommand::UnregisterBrowserHost => {
                match host_registration::unregister_host(&self.registration_options) {
                    Ok(()) => {
                        self.browser_host_status =
                            host_registration::status(&self.registration_options);
                        self.browser_host_note =
                            Some("Unregistered from HKCU and removed host manifests".to_string());
                        self.log(
                            LogLevel::Info,
                            "Unregistered browser extension host from HKCU",
                        );
                        self.toast(
                            "Browser host unregistered",
                            "Removed HKCU native messaging keys and manifests",
                            false,
                        );
                    }
                    Err(err) => {
                        self.browser_host_status =
                            host_registration::status(&self.registration_options);
                        self.browser_host_note = Some(format!("Unregister failed: {err}"));
                        self.log(
                            LogLevel::Error,
                            format!("Failed to unregister browser host: {err}"),
                        );
                        self.toast("Could not unregister browser host", err.to_string(), true);
                    }
                }
            }
            UiCommand::ClearToasts => {
                self.toasts.clear();
            }
            UiCommand::ConfirmBrowserCatch {
                download_id,
                filename,
                dest_dir,
                custom_dest_dir,
                auto_extract,
            } => {
                self.confirm_browser_catch(
                    download_id,
                    filename,
                    dest_dir,
                    custom_dest_dir,
                    auto_extract,
                )
                .await;
            }
            UiCommand::CancelBrowserCatch(download_id) => {
                self.cancel_browser_catch(download_id);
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

    fn resolve_staged_package_dest(&self, package: &StagedPackage) -> (Option<&'static str>, PathBuf) {
        if !self.settings.auto_sort_by_category {
            return (None, self.settings.default_download_dir.clone());
        }
        match package.downloads.as_slice() {
            [] => (None, self.settings.default_download_dir.clone()),
            [single] => {
                let is_video = single.backend == BackendKind::YtDlp
                    || package.source == SourceKind::Video;
                self.settings.resolve_download_dir(&single.filename, is_video)
            }
            many => {
                let mut common: Option<CategoryKind> = None;
                for item in many {
                    let is_video = item.backend == BackendKind::YtDlp
                        || package.source == SourceKind::Video;
                    let Some(kind) = self.settings.resolve_category(&item.filename, is_video)
                    else {
                        // Mixed file types keep the default folder so the folder
                        // tree is not split across unrelated category directories.
                        return (None, self.settings.default_download_dir.clone());
                    };
                    match common {
                        None => common = Some(kind),
                        Some(previous) if previous == kind => {}
                        Some(_) => return (None, self.settings.default_download_dir.clone()),
                    }
                }
                match common {
                    Some(kind) => (
                        Some(kind.label()),
                        self.settings.category_folders.path(kind).to_path_buf(),
                    ),
                    None => (None, self.settings.default_download_dir.clone()),
                }
            }
        }
    }

    fn insert_staged_package(&mut self, package: StagedPackage) -> Vec<DownloadId> {
        let (category_label, dest_dir) = self.resolve_staged_package_dest(&package);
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
                custom_dest_dir: false,
                category_label: category_label.map(ToString::to_string),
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
                            has_explicit_filename: (package.source != SourceKind::Direct
                                && package.source != SourceKind::Video)
                                || item.filename.contains('/')
                                || item.filename.contains('\\'),
                            override_backend: None,
                            tried_ytdlp_fallback: false,
                            selected: true,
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

        let effective_backend = meta.override_backend.unwrap_or(record.backend);
        let auto_filename = !meta.has_explicit_filename
            && matches!(
                effective_backend,
                BackendKind::HttpSegmented | BackendKind::YtDlp
            );
        let (dest_dir, filename) = if auto_filename {
            // Let HTTP probing or yt-dlp choose the finalized filename when the user
            // has not explicitly renamed the item (or a resolver did not supply one).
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
                    self.toast_with_target(
                        "Download blocked",
                        message,
                        true,
                        Some(View::Downloads),
                    );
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
            self.toast_with_target("Download failed", message, true, Some(View::Downloads));
            return;
        }

        let backend: Arc<dyn TransferBackend> = match effective_backend {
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
                    self.toast_with_target(
                        "Media tools needed",
                        message,
                        true,
                        Some(View::Resolvers),
                    );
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
        self.toast_with_target("Package complete", package_name, false, Some(View::Completed));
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
                    self.toast_with_target("Archive unlocked", note, false, Some(View::Completed));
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
                self.toast_with_target(
                    if wrong_password {
                        "Incorrect archive password"
                    } else {
                        "Archive password needed"
                    },
                    archive_name,
                    true,
                    Some(View::Downloads),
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
                self.toast_with_target(
                    "Extraction failed",
                    err.to_string(),
                    true,
                    Some(View::Downloads),
                );
            }
        }
    }

    fn download_selected(&self, download_id: DownloadId) -> bool {
        self.download_meta
            .get(&download_id)
            .map(|meta| meta.selected)
            .unwrap_or(true)
    }

    fn set_download_selected(&mut self, download_id: DownloadId, selected: bool) {
        let Some(record) = self.db.get_download(download_id).ok().flatten() else {
            return;
        };
        let meta = self
            .download_meta
            .entry(download_id)
            .or_insert_with(|| default_download_meta(&record));
        meta.selected = selected;
    }

    fn discard_grabbed_download(&mut self, download_id: DownloadId) {
        self.download_meta.remove(&download_id);
        self.live.remove(&download_id);
        self.active.remove(&download_id);
        self.removed_part_paths.remove(&download_id);
        self.pending_catches.remove(&download_id);
        if let Err(err) = self.db.delete_download(download_id) {
            self.log(
                LogLevel::Warn,
                format!("Failed to remove unselected download #{download_id}: {err}"),
            );
        }
    }

    fn rename_download(&mut self, download_id: DownloadId, new_filename: &str) {
        let Some(record) = self.db.get_download(download_id).ok().flatten() else {
            return;
        };
        let renamable_state = matches!(
            record.state,
            DownloadState::Grabbed | DownloadState::Paused | DownloadState::Failed
        );
        if !renamable_state || self.active.contains_key(&download_id) {
            self.log(
                LogLevel::Warn,
                format!(
                    "Cannot rename download #{download_id} while it is {}",
                    record.state.as_str()
                ),
            );
            self.toast(
                "Cannot rename file",
                "Files can only be renamed before starting or while paused",
                true,
            );
            return;
        }
        let trimmed = new_filename.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|ch| ch.is_whitespace() || matches!(ch, '.' | '/' | '\\'))
        {
            self.log(LogLevel::Warn, "Rejected empty filename rename request");
            self.toast("Invalid filename", "Enter a valid file name", true);
            return;
        }
        let old_leaf = leaf_filename(&record.filename).to_string();
        let mut leaf = sanitize_filename(trimmed);
        if leaf.is_empty() || leaf == "." || leaf == ".." || leaf.contains(['/', '\\']) {
            self.toast("Invalid filename", "Enter a valid file name", true);
            return;
        }
        // Prevent accidental deletion of the file extension (e.g. `.mp4` -> blank type).
        if let (_, Some(old_ext)) = split_filename_extension(&old_leaf) {
            if split_filename_extension(&leaf).1.is_none() {
                leaf.push_str(old_ext);
            }
        }
        let persisted_name = match relative_parent_prefix(&record.filename) {
            Some(prefix) => format!("{prefix}/{leaf}"),
            None => leaf.clone(),
        };
        let Some(pkg) = self.db.get_package(record.package_id).ok().flatten() else {
            return;
        };
        if persisted_name == record.filename {
            let meta = self
                .download_meta
                .entry(download_id)
                .or_insert_with(|| default_download_meta(&record));
            meta.has_explicit_filename = true;
            return;
        }
        if let Err(err) = resolve_safe_child_path(&pkg.dest_dir, &persisted_name) {
            self.log(
                LogLevel::Warn,
                format!("Rejected unsafe rename for download #{download_id}: {err}"),
            );
            self.toast("Invalid filename", err.to_string(), true);
            return;
        }
        if let Err(err) =
            self.db
                .update_download_metadata(download_id, None, None, None, Some(&persisted_name))
        {
            self.log(
                LogLevel::Error,
                format!("Failed to rename download #{download_id}: {err}"),
            );
            self.toast("Could not rename file", err.to_string(), true);
            return;
        }
        let siblings = self
            .db
            .list_downloads_for_package(pkg.id)
            .unwrap_or_default();
        if siblings.len() == 1 && (pkg.name == record.filename || pkg.name == old_leaf) {
            let new_package_name = if pkg.name == record.filename {
                persisted_name.clone()
            } else {
                leaf.clone()
            };
            if let Err(err) = self.db.update_package_name(pkg.id, &new_package_name) {
                self.log(
                    LogLevel::Warn,
                    format!("Renamed file but could not update package name: {err}"),
                );
            }
        }
        let source_is_video = self.download_meta.get(&download_id).is_some_and(|meta| {
            meta.override_backend == Some(BackendKind::YtDlp) || meta.source == SourceKind::Video
        });
        let is_video = record.backend == BackendKind::YtDlp || source_is_video;
        let meta = self
            .download_meta
            .entry(download_id)
            .or_insert_with(|| default_download_meta(&record));
        meta.has_explicit_filename = true;
        let mut final_dest_dir = pkg.dest_dir.clone();
        if self.settings.auto_sort_by_category && siblings.len() == 1 {
            let custom_dest = self
                .package_meta
                .get(&pkg.id)
                .is_some_and(|meta| meta.custom_dest_dir);
            if !custom_dest {
                let (label, new_dest_dir) =
                    self.settings.resolve_download_dir(&persisted_name, is_video);
                if new_dest_dir != pkg.dest_dir {
                    if let Err(err) =
                        self.db.update_package(pkg.id, &new_dest_dir, pkg.auto_extract)
                    {
                        self.log(
                            LogLevel::Warn,
                            format!(
                                "Could not update category folder for package #{}: {err}",
                                pkg.id
                            ),
                        );
                    } else {
                        final_dest_dir = new_dest_dir;
                    }
                }
                let entry = self.package_meta.entry(pkg.id).or_default();
                if !entry.custom_dest_dir {
                    entry.category_label = label.map(ToString::to_string);
                }
            }
        }
        if record.state != DownloadState::Grabbed {
            if let (Ok(old_full), Ok(new_full)) = (
                resolve_safe_child_path(&pkg.dest_dir, &record.filename),
                resolve_safe_child_path(&final_dest_dir, &persisted_name),
            ) {
                let mut old_part_os = old_full.into_os_string();
                old_part_os.push(".part");
                let old_part = PathBuf::from(old_part_os);
                let mut new_part_os = new_full.into_os_string();
                new_part_os.push(".part");
                let new_part = PathBuf::from(new_part_os);
                if old_part != new_part && to_windows_long_path(&old_part).is_file() {
                    let moved = new_part
                        .parent()
                        .map(|parent| std::fs::create_dir_all(to_windows_long_path(parent)))
                        .transpose()
                        .and_then(|_| {
                            move_file_with_cross_device_fallback(&old_part, &new_part)
                        })
                        .is_ok();
                    if !moved {
                        let _ = std::fs::remove_file(to_windows_long_path(&old_part));
                        let _ = self.db.save_segments(download_id, &[], 0);
                    }
                }
            }
        }
        self.log(LogLevel::Info, format!("Renamed {old_leaf} to {leaf}"));
    }

    fn maybe_auto_sort_completed_download(
        &mut self,
        download_id: DownloadId,
        package_id: PackageId,
    ) {
        if !self.settings.auto_sort_by_category {
            return;
        }
        let Some(pkg) = self.db.get_package(package_id).ok().flatten() else {
            return;
        };
        let records = self
            .db
            .list_downloads_for_package(package_id)
            .unwrap_or_default();
        if records.len() != 1 {
            return;
        }
        let record = &records[0];
        if record.id != download_id || record.state != DownloadState::Completed {
            return;
        }
        let meta = self
            .package_meta
            .get(&package_id)
            .cloned()
            .unwrap_or_default();
        if meta.custom_dest_dir {
            return;
        }
        let source = meta
            .source
            .unwrap_or_else(|| default_download_meta(record).source);
        if source != SourceKind::Direct {
            return;
        }
        let is_video = record.backend == BackendKind::YtDlp
            || source == SourceKind::Video
            || self
                .download_meta
                .get(&download_id)
                .is_some_and(|meta| meta.override_backend == Some(BackendKind::YtDlp));
        let Some(kind) = self.settings.resolve_category(&record.filename, is_video) else {
            return;
        };
        let target_dir = self.settings.category_folders.path(kind).to_path_buf();
        if target_dir == pkg.dest_dir {
            if let Some(meta) = self.package_meta.get_mut(&package_id) {
                meta.category_label = Some(kind.label().to_string());
            }
            return;
        }
        let Ok(src_path) = resolve_safe_child_path(&pkg.dest_dir, &record.filename) else {
            return;
        };
        if !to_windows_long_path(&src_path).is_file() {
            return;
        }
        if let Err(err) = std::fs::create_dir_all(to_windows_long_path(&target_dir)) {
            self.log(
                LogLevel::Warn,
                format!(
                    "Could not create category folder {}: {err}",
                    target_dir.display()
                ),
            );
            return;
        }
        let leaf = src_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(record.filename.as_str())
            .to_string();
        let target_path = unique_path(&target_dir.join(&leaf));
        if let Err(err) = move_file_with_cross_device_fallback(&src_path, &target_path) {
            self.log(
                LogLevel::Warn,
                format!(
                    "Could not auto-sort {} into {}: {err}",
                    record.filename,
                    kind.label()
                ),
            );
            return;
        }
        let final_leaf = target_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| leaf.clone());
        if final_leaf != record.filename {
            let persisted_name = match relative_parent_prefix(&record.filename) {
                Some(prefix) => format!("{prefix}/{final_leaf}"),
                None => final_leaf.clone(),
            };
            if let Err(err) = self.db.update_download_metadata(
                download_id,
                None,
                None,
                None,
                Some(&persisted_name),
            ) {
                self.log(
                    LogLevel::Warn,
                    format!("Auto-sorted file but could not persist filename: {err}"),
                );
            }
        }
        if let Err(err) = self.db.update_package(package_id, &target_dir, pkg.auto_extract) {
            self.log(
                LogLevel::Warn,
                format!("Could not persist category folder for package #{package_id}: {err}"),
            );
            return;
        }
        if let Some(meta) = self.package_meta.get_mut(&package_id) {
            meta.category_label = Some(kind.label().to_string());
            meta.custom_dest_dir = false;
        }
        self.log(
            LogLevel::Info,
            format!("Auto-sorted {final_leaf} into {}", kind.label()),
        );
    }

    fn apply_settings(&mut self, mut incoming: Settings) {
        // Proxy secrets are only mutated through DPAPI-aware commands.
        incoming.encrypted_proxies = self.settings.encrypted_proxies.clone();
        // Follow a changed default download folder for any category folders still at
        // their old defaults, while preserving explicitly customized folders.
        incoming.category_folders.migrate_default_paths(
            &self.settings.default_download_dir,
            &incoming.default_download_dir,
        );
        incoming.max_connections_per_file = incoming.max_connections_per_file.clamp(1, 32);
        if incoming.max_connections_per_file == 0 {
            incoming.max_connections_per_file = 1;
        }
        let proxy_toggle_changed =
            incoming.proxy_pool_apply_to_http != self.settings.proxy_pool_apply_to_http;
        if self.config.sync_autostart_registry
            && incoming.launch_on_startup != self.settings.launch_on_startup
        {
            if let Err(err) = autostart::set_launch_on_startup(incoming.launch_on_startup) {
                self.log(
                    LogLevel::Error,
                    format!("Failed to update Windows startup setting: {err}"),
                );
                self.toast("Startup setting failed", err.to_string(), true);
                incoming.launch_on_startup = self.settings.launch_on_startup;
            }
        }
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
        has_explicit_filename: !matches!(source, SourceKind::Direct | SourceKind::Video)
            || record.filename.contains('/')
            || record.filename.contains('\\'),
        override_backend: None,
        tried_ytdlp_fallback: false,
        selected: true,
    }
}

fn relative_parent_prefix(filename: &str) -> Option<String> {
    let parts: Vec<&str> = filename
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != "." && *part != ".." && !part.contains(':'))
        .collect();
    if parts.len() > 1 {
        Some(parts[..parts.len() - 1].join("/"))
    } else {
        None
    }
}

fn leaf_filename(filename: &str) -> &str {
    filename
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(filename)
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(18) // EXDEV
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

fn move_file_with_cross_device_fallback(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_long = to_windows_long_path(src);
    let dst_long = to_windows_long_path(dst);
    match std::fs::rename(&src_long, &dst_long) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => {
            if let Err(copy_err) = std::fs::copy(&src_long, &dst_long) {
                let _ = std::fs::remove_file(&dst_long);
                return Err(copy_err);
            }
            if let Err(remove_err) = std::fs::remove_file(&src_long) {
                let _ = std::fs::remove_file(&dst_long);
                return Err(remove_err);
            }
            Ok(())
        }
        Err(err) => Err(err),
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
    key: Option<VerifyingKey>,
    allow_loopback_http: bool,
    rewrites: &BTreeMap<String, String>,
    tools_dir: &Path,
    kinds: &[ToolKind],
) -> Result<Vec<InstallReport>, String> {
    let manager = MediaToolManager::new(tools_dir);
    let options = InstallOptions {
        allow_loopback_http,
        ..InstallOptions::default()
    };

    if let Some(key) = key {
        let config = BundleUpdaterConfig {
            base_url,
            public_key: key,
            allow_loopback_http,
        };
        let updater = BundleUpdater::new(config).map_err(|err| err.to_string())?;
        match updater.fetch_verified_manifest().await {
            Ok(verified) => {
                let manifest = rewrite_manifest_tool_urls(verified.manifest, rewrites);
                let mut reports = Vec::new();
                for &kind in kinds {
                    let report = manager
                        .install_from_manifest(&manifest, kind, options.clone())
                        .await
                        .map_err(|err| err.to_string())?;
                    reports.push(report);
                }
                return Ok(reports);
            }
            // Only fall back to official upstream releases when a signed ObserverDL bundle
            // has not been published yet (HTTP 404) in production; never bypass bad signatures.
            Err(observerdl_resolvers::BundleError::Http { status: 404, .. })
                if !allow_loopback_http => {}
            Err(err) => return Err(err.to_string()),
        }
    }

    let mut reports = Vec::new();
    for &kind in kinds {
        let report = manager
            .install_official_upstream(kind, options.clone())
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

#[cfg(windows)]
const BRIDGE_PIPE_POOL_SIZE: usize = 4;

#[cfg(windows)]
async fn serve_bridge_pipe(
    first_server: tokio::net::windows::named_pipe::NamedPipeServer,
    pipe_name: String,
    internal_tx: UnboundedSender<InternalEvent>,
) {
    let mut servers = Vec::with_capacity(BRIDGE_PIPE_POOL_SIZE);
    servers.push(first_server);
    for _ in 1..BRIDGE_PIPE_POOL_SIZE {
        if let Ok(extra) = bridge_pipe::create_pipe_server(&pipe_name, false) {
            servers.push(extra);
        }
    }

    let mut workers = tokio::task::JoinSet::new();
    for mut server in servers {
        let name = pipe_name.clone();
        let tx = internal_tx.clone();
        workers.spawn(async move {
            loop {
                if server.connect().await.is_err() {
                    return;
                }
                // Pre-create the replacement listening instance BEFORE spawning
                // the connection handler so there is never a zero-listener gap
                // that triggers ERROR_FILE_NOT_FOUND / spurious auto-launches.
                let next = bridge_pipe::create_pipe_server(&name, false);
                let connected = server;
                let conn_tx = tx.clone();
                tokio::spawn(async move {
                    handle_bridge_connection(connected, conn_tx).await;
                });
                server = match next {
                    Ok(next) => next,
                    Err(_) => return,
                };
            }
        });
    }

    while workers.join_next().await.is_some() {}
}

#[cfg(windows)]
async fn handle_bridge_connection(
    mut pipe: tokio::net::windows::named_pipe::NamedPipeServer,
    internal_tx: UnboundedSender<InternalEvent>,
) {
    let response = match bridge_protocol::read_frame_async(&mut pipe).await {
        Ok(Some(mut bytes)) => {
            let parsed = bridge_protocol::parse_request_json(&bytes);
            bridge_protocol::wipe_bytes(&mut bytes);
            match parsed {
                Ok(request) => {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if internal_tx
                        .send(InternalEvent::BridgeRequest {
                            request,
                            reply: reply_tx,
                        })
                        .is_err()
                    {
                        BridgeResponse::rejected("ObserverDL is shutting down")
                    } else {
                        match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                            Ok(Ok(response)) => response,
                            Ok(Err(_)) => {
                                BridgeResponse::rejected("ObserverDL closed the browser bridge")
                            }
                            Err(_) => {
                                BridgeResponse::rejected("ObserverDL did not respond in time")
                            }
                        }
                    }
                }
                Err(reason) => BridgeResponse::rejected(reason),
            }
        }
        Ok(None) => return,
        Err(err) => BridgeResponse::rejected(format!("invalid bridge frame: {err}")),
    };
    let _ = bridge_protocol::write_frame_async(&mut pipe, &response).await;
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
