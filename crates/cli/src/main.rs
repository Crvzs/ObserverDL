use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use clap::{CommandFactory, Parser, Subcommand};
use ed25519_dalek::VerifyingKey;
use observerdl_core::branding;
use observerdl_core::db::Database;
use observerdl_core::dpapi;
use observerdl_core::model::{
    BackendKind, DownloadId, DownloadState, EphemeralRequestHeaders, NewDownload, NewPackage,
    PackageId,
};
use observerdl_core::paths::AppPaths;
use observerdl_core::sanitize::{resolve_safe_child_path, sanitize_filename};
use observerdl_core::settings::Settings;
use observerdl_engine::archive::{
    extract_package_force, process_completed_package, PackageExtractOutcome,
};
use observerdl_engine::backend::{
    TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest,
};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::mega::{link::MegaLink, MegaBackend};
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::{ProxyEntry, ProxyPool};
use observerdl_engine::throttle::SpeedLimiter;
use observerdl_resolvers::{
    compiled_public_key, is_video_url, parse_verifying_key, BundleUpdater, BundleUpdaterConfig,
    InstallOptions, ManifestError, MediaToolManager, ResolverOutput, ResolverRegistry,
    SandboxConfig, SignedManifest, ToolKind, UpdateOutcome, YtDlpBackend, YtDlpPreset,
    DEFAULT_BUNDLE_BASE_URL,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(
    name = "observerdl-cli",
    version,
    about = "ObserverDL headless CLI smoke runner"
)]
struct Cli {
    /// Override the application data/config directory instead of OS AppData.
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Print application branding, version, portable mode, and resolved paths, then exit.
    #[arg(long)]
    check: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Download an HTTP/HTTPS URL or public Mega file/folder link.
    Download {
        /// Source URL to download.
        url: String,
        /// Destination directory (defaults to settings.default_download_dir).
        #[arg(long, value_name = "DIR")]
        output_dir: Option<PathBuf>,
        /// Maximum concurrent range connections (defaults to settings).
        #[arg(long, value_name = "N")]
        connections: Option<usize>,
        /// Speed limit in KiB/s (1024 bytes/s); 0 disables throttling.
        #[arg(long, value_name = "KBPS")]
        speed_limit_kbps: Option<u64>,
        /// Automatically extract supported archives after the package finishes.
        #[arg(long)]
        auto_extract: bool,
        /// Delete archive volume files after successful extraction.
        #[arg(long)]
        delete_archives: bool,
        /// Force the yt-dlp video/audio backend, optionally overriding the executable path.
        #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = "")]
        ytdlp: Option<String>,
        /// yt-dlp quality/format preset (best, 1080p, 720p, audio).
        #[arg(long, value_name = "PRESET", default_value = "best")]
        format: String,
    },
    /// Show persisted packages and downloads from SQLite.
    Status,
    /// Resume an existing download by its SQLite ID.
    Resume {
        /// Download ID from SQLite (`observerdl-cli status`).
        download_id: i64,
        /// Maximum concurrent range connections (defaults to settings).
        #[arg(long, value_name = "N")]
        connections: Option<usize>,
        /// Speed limit in KiB/s (1024 bytes/s); 0 disables throttling.
        #[arg(long, value_name = "KBPS")]
        speed_limit_kbps: Option<u64>,
    },
    /// Manage DPAPI-encrypted BYO HTTP/SOCKS5 proxies.
    Proxies {
        #[command(subcommand)]
        action: ProxyCommands,
    },
    /// Extract archives in a completed package or unlock a PasswordNeeded package.
    Extract {
        /// Package ID from SQLite (`observerdl-cli status`).
        package_id: i64,
        /// Optional archive password.
        #[arg(long, value_name = "PASSWORD")]
        password: Option<String>,
        /// Delete archive volume files after successful extraction.
        #[arg(long)]
        delete_archives: bool,
    },
    /// List or update sandboxed Lua hoster resolvers.
    Resolvers {
        #[command(subcommand)]
        action: ResolverCommands,
    },
    /// Resolve a hoster URL to direct download item(s) without downloading.
    Resolve {
        /// Hoster URL to resolve.
        url: String,
    },
    /// Inspect or install on-demand yt-dlp and LGPL ffmpeg helper tools.
    Tools {
        #[command(subcommand)]
        action: ToolCommands,
    },
}

#[derive(Debug, Subcommand)]
enum ResolverCommands {
    /// List the active resolver bundle and loaded scripts.
    List,
    /// Check for and install a newer Ed25519-signed resolver bundle.
    Update {
        /// Override the bundle base URL hosting manifest.json, .sig, and tarball.
        #[arg(long, value_name = "URL")]
        source_url: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ToolCommands {
    /// Show whether yt-dlp and ffmpeg resolve from PATH or the managed tools directory.
    Status,
    /// Download and install checksum-verified yt-dlp and LGPL ffmpeg from the signed manifest.
    Install {
        /// Override the manifest base URL hosting manifest.json and .sig.
        #[arg(long, value_name = "URL")]
        source_url: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ProxyCommands {
    /// List configured proxies with passwords redacted.
    List,
    /// Validate and DPAPI-encrypt a proxy URL into settings.json.
    Add {
        /// Proxy URL (http://, https://, socks5://, or socks5h://).
        url: String,
    },
    /// Remove all configured proxies from settings.json.
    Clear,
}

struct ResolvedPaths {
    is_portable: bool,
    settings_path: PathBuf,
    db_path: PathBuf,
    resolvers_dir: PathBuf,
    tools_dir: PathBuf,
}

impl ResolvedPaths {
    fn resolve(data_dir: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(root) = data_dir {
            return Ok(Self {
                is_portable: root.join("portable.flag").exists(),
                settings_path: root.join("settings.json"),
                db_path: root.join("state.db"),
                resolvers_dir: root.join("resolvers"),
                tools_dir: root.join("tools"),
            });
        }

        let paths = AppPaths::resolve_default()?;
        Ok(Self {
            is_portable: paths.is_portable,
            settings_path: paths.settings_path(),
            db_path: paths.db_path(),
            resolvers_dir: paths.resolvers_dir(),
            tools_dir: paths.tools_dir(),
        })
    }
}

/// Debug-build-only test overrides read from environment variables.
///
/// Release builds ignore these variables entirely and always use the compiled
/// Ed25519 public key with HTTPS-only transport.
#[derive(Debug, Clone, Default)]
struct TestOverrides {
    public_key_hex: Option<String>,
    host_rewrites: BTreeMap<String, String>,
}

impl TestOverrides {
    fn load() -> anyhow::Result<Self> {
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut overrides = Self::default();
        #[cfg(debug_assertions)]
        {
            if let Ok(key) = std::env::var("OBSERVERDL_TEST_RESOLVER_PUBKEY") {
                let trimmed = key.trim();
                if !trimmed.is_empty() {
                    // Validate eagerly so malformed keys fail clearly.
                    parse_verifying_key(trimmed)
                        .map_err(|err| anyhow::anyhow!("invalid OBSERVERDL_TEST_RESOLVER_PUBKEY: {err}"))?;
                    overrides.public_key_hex = Some(trimmed.to_string());
                }
            }
            if let Ok(raw) = std::env::var("OBSERVERDL_TEST_HTTP_REWRITE") {
                if !raw.trim().is_empty() {
                    overrides.host_rewrites = parse_host_rewrites(&raw)?;
                }
            }
        }
        Ok(overrides)
    }

    fn verifying_key(&self) -> anyhow::Result<VerifyingKey> {
        match &self.public_key_hex {
            Some(hex) => parse_verifying_key(hex)
                .map_err(|err| anyhow::anyhow!("invalid test resolver public key: {err}")),
            None => compiled_public_key().map_err(Into::into),
        }
    }

    fn optional_verifying_key(&self) -> anyhow::Result<Option<VerifyingKey>> {
        match &self.public_key_hex {
            Some(hex) => parse_verifying_key(hex)
                .map(Some)
                .map_err(|err| anyhow::anyhow!("invalid test resolver public key: {err}")),
            None => match compiled_public_key() {
                Ok(key) => Ok(Some(key)),
                Err(ManifestError::UnprovisionedPublicKey) => Ok(None),
                Err(err) => Err(err.into()),
            },
        }
    }

    fn loopback_allowed(&self) -> bool {
        self.public_key_hex.is_some() || !self.host_rewrites.is_empty()
    }

    fn sandbox_config(&self) -> SandboxConfig {
        let mut config = SandboxConfig::default();
        if self.loopback_allowed() {
            config.allow_loopback_http = true;
            config.host_rewrites = self.host_rewrites.clone();
        }
        config
    }
}

#[cfg(debug_assertions)]
fn parse_host_rewrites(raw: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let mut rewrites = BTreeMap::new();
    for part in raw.split([';', ',']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (from, to) = part
            .split_once('=')
            .with_context(|| format!("invalid OBSERVERDL_TEST_HTTP_REWRITE entry '{part}'"))?;
        let from = from.trim().trim_end_matches('/');
        let to = to.trim().trim_end_matches('/');
        if from.is_empty() || to.is_empty() {
            bail!("invalid OBSERVERDL_TEST_HTTP_REWRITE entry '{part}'");
        }
        rewrites.insert(from.to_string(), to.to_string());
    }
    Ok(rewrites)
}

fn rewrite_with_map(url: &str, rewrites: &BTreeMap<String, String>) -> String {
    for (from, to) in rewrites {
        let prefix = from.trim_end_matches('/');
        if url == prefix {
            return to.trim_end_matches('/').to_string();
        }
        if let Some(rest) = url.strip_prefix(prefix) {
            if rest.starts_with('/') || rest.starts_with('?') {
                return format!("{}{}", to.trim_end_matches('/'), rest);
            }
        }
    }
    url.to_string()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let paths = ResolvedPaths::resolve(cli.data_dir.as_deref())?;

    if cli.check {
        println!("App: {} ({})", branding::APP_NAME, branding::APP_SLUG);
        println!("Version: {}", env!("CARGO_PKG_VERSION"));
        println!("Portable: {}", paths.is_portable);
        println!("Settings: {}", paths.settings_path.display());
        println!("Database: {}", paths.db_path.display());
        println!("Resolvers: {}", paths.resolvers_dir.display());
        println!("Tools: {}", paths.tools_dir.display());
        return Ok(());
    }

    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        println!();
        bail!("missing subcommand or --check");
    };

    let (mut settings, settings_warning) = Settings::load(&paths.settings_path);
    if let Some(warning) = settings_warning {
        eprintln!("warning: {warning}");
    }

    if let Commands::Proxies { action } = command {
        handle_proxies_command(action, &mut settings, &paths.settings_path)?;
        return Ok(());
    }

    let overrides = TestOverrides::load()?;

    if let Commands::Resolvers { action } = command {
        handle_resolvers_command(action, &paths, &overrides).await?;
        return Ok(());
    }
    if let Commands::Resolve { url } = command {
        handle_resolve_command(&url, &paths, &overrides).await?;
        return Ok(());
    }
    if let Commands::Tools { action } = command {
        handle_tools_command(action, &paths, &overrides).await?;
        return Ok(());
    }

    let db = Arc::new(Database::open(&paths.db_path)?);
    let recovered = db.recover_interrupted_downloads()?;
    if recovered > 0 {
        eprintln!("Recovered {recovered} interrupted download(s) to paused state.");
    }

    match command {
        Commands::Download {
            url,
            output_dir,
            connections,
            speed_limit_kbps,
            auto_extract,
            delete_archives,
            ytdlp,
            format,
        } => {
            let dest_dir = output_dir.unwrap_or_else(|| settings.default_download_dir.clone());
            std::fs::create_dir_all(&dest_dir).with_context(|| {
                format!("failed to create output directory {}", dest_dir.display())
            })?;

            let max_connections = resolve_connections(connections, &settings);
            let speed_limit_bps = resolve_speed_limit_bps(speed_limit_kbps, &settings);
            let proxy_pool = load_proxy_pool(&settings)?;
            let effective_delete_archives =
                delete_archives || settings.delete_archives_after_extract;
            let video_route_requested = ytdlp.is_some() || is_video_url(&url);

            let (pkg_id, run_status) = match MegaLink::parse(&url) {
                Ok(MegaLink::Folder { .. }) => {
                    let net_watcher = NetworkChangeWatcher::start()?;
                    let backend = MegaBackend::new(proxy_pool, net_watcher);
                    let folder = backend.resolve_folder_links(&url).await?;

                    let pkg_id = db.create_package(&NewPackage {
                        name: folder.root_name.clone(),
                        dest_dir: dest_dir.clone(),
                        auto_extract,
                    })?;

                    if folder.files.is_empty() {
                        println!("Mega folder \"{}\" contains no files.", folder.root_name);
                        return Ok(());
                    }

                    let mut planned = Vec::with_capacity(folder.files.len());
                    for entry in folder.files {
                        let rel_display = entry.relative_path.to_string_lossy().into_owned();
                        let dl_id = db.add_download(&NewDownload {
                            package_id: pkg_id,
                            url: entry.internal_url.clone(),
                            filename: rel_display.clone(),
                            backend: BackendKind::Mega,
                            state: DownloadState::Queued,
                            total_bytes: Some(entry.size),
                        })?;
                        planned.push((dl_id, rel_display, entry));
                    }

                    println!(
                        "Resolved Mega folder \"{}\" ({} file(s)) -> package #{pkg_id}",
                        folder.root_name,
                        planned.len()
                    );

                    let cancel = CancellationToken::new();
                    let sig_task = spawn_ctrl_c_listener(cancel.clone());
                    let mut requests = Vec::with_capacity(planned.len());

                    for (dl_id, rel_display, entry) in planned {
                        let (entry_dest_dir, leaf_name) =
                            resolve_resume_target(&dest_dir, &rel_display, true)?;
                        std::fs::create_dir_all(&entry_dest_dir).with_context(|| {
                            format!(
                                "failed to create destination directory {}",
                                entry_dest_dir.display()
                            )
                        })?;

                        println!(
                            "Queued download #{dl_id} ({}) -> {}",
                            entry.relative_path.display(),
                            entry_dest_dir.display()
                        );
                        requests.push(TransferRequest {
                            id: dl_id,
                            url: entry.internal_url,
                            dest_dir: entry_dest_dir,
                            filename: leaf_name,
                            max_connections,
                            min_split_bytes: settings.min_split_bytes,
                            ephemeral_headers: None,
                        });
                    }

                    let folder_status = run_transfer_batch(
                        Arc::clone(&db),
                        &backend,
                        requests,
                        speed_limit_bps,
                        cancel,
                    )
                    .await?;

                    sig_task.abort();
                    (pkg_id, folder_status)
                }
                Ok(MegaLink::File { .. } | MegaLink::FolderChild { .. }) => {
                    let net_watcher = NetworkChangeWatcher::start()?;
                    let backend = MegaBackend::new(proxy_pool, net_watcher);
                    let initial_filename = derive_initial_filename(&url);
                    let pkg_id = db.create_package(&NewPackage {
                        name: initial_filename.clone(),
                        dest_dir: dest_dir.clone(),
                        auto_extract,
                    })?;
                    let dl_id = db.add_download(&NewDownload {
                        package_id: pkg_id,
                        url: url.clone(),
                        filename: initial_filename,
                        backend: BackendKind::Mega,
                        state: DownloadState::Queued,
                        total_bytes: None,
                    })?;

                    println!("Queued Mega download #{dl_id} -> {}", dest_dir.display());
                    let req = TransferRequest {
                        id: dl_id,
                        url,
                        dest_dir,
                        filename: None,
                        max_connections,
                        min_split_bytes: settings.min_split_bytes,
                        ephemeral_headers: None,
                    };
                    let status =
                        execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;

                    (pkg_id, status)
                }
                Err(_) => {
                    if video_route_requested {
                        let preset = YtDlpPreset::parse(&format).ok_or_else(|| {
                            anyhow::anyhow!(
                                "unsupported format preset '{format}' (expected best, 1080p, 720p, or audio)"
                            )
                        })?;
                        let manager = MediaToolManager::new(&paths.tools_dir);
                        let executable =
                            resolve_ytdlp_executable(ytdlp.as_deref(), &paths.tools_dir)?;
                        let ffmpeg_dir = manager
                            .resolve_ffmpeg()
                            .and_then(|tool| tool.path.parent().map(Path::to_path_buf));
                        let backend = build_ytdlp_backend(&executable, preset, ffmpeg_dir);

                        let initial_filename = derive_initial_filename(&url);
                        let pkg_id = db.create_package(&NewPackage {
                            name: initial_filename.clone(),
                            dest_dir: dest_dir.clone(),
                            auto_extract,
                        })?;
                        let dl_id = db.add_download(&NewDownload {
                            package_id: pkg_id,
                            url: url.clone(),
                            filename: initial_filename,
                            backend: BackendKind::YtDlp,
                            state: DownloadState::Queued,
                            total_bytes: None,
                        })?;

                        println!(
                            "Queued yt-dlp download #{dl_id} (preset={}) -> {}",
                            preset.as_str(),
                            dest_dir.display()
                        );
                        let req = TransferRequest {
                            id: dl_id,
                            url,
                            dest_dir,
                            filename: None,
                            max_connections,
                            min_split_bytes: settings.min_split_bytes,
                            ephemeral_headers: None,
                        };
                        let status =
                            execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps)
                                .await?;
                        (pkg_id, status)
                    } else {
                        let registry = load_registry(&paths, &overrides)?;
                        if registry.find_for_url(&url).is_some() {
                            let backend = HttpSegmentedBackend::with_proxy_pool(
                                settings.proxy_pool_apply_to_http.then_some(proxy_pool),
                            );
                            run_hoster_download(
                                Arc::clone(&db),
                                &backend,
                                registry,
                                &url,
                                HosterDownloadParams {
                                    dest_dir: &dest_dir,
                                    auto_extract,
                                    min_split_bytes: settings.min_split_bytes,
                                    max_connections,
                                    speed_limit_bps,
                                },
                            )
                            .await?
                        } else {
                            let http_pool =
                                settings.proxy_pool_apply_to_http.then_some(proxy_pool);
                            let backend = HttpSegmentedBackend::with_proxy_pool(http_pool);
                            if !backend.can_handle(&url) {
                                bail!(
                                    "unsupported URL scheme (expected http://, https://, or mega.nz link): {url}"
                                );
                            }

                            let initial_filename = derive_initial_filename(&url);
                            let pkg_id = db.create_package(&NewPackage {
                                name: initial_filename.clone(),
                                dest_dir: dest_dir.clone(),
                                auto_extract,
                            })?;
                            let dl_id = db.add_download(&NewDownload {
                                package_id: pkg_id,
                                url: url.clone(),
                                filename: initial_filename,
                                backend: BackendKind::HttpSegmented,
                                state: DownloadState::Queued,
                                total_bytes: None,
                            })?;

                            println!("Queued download #{dl_id} -> {}", dest_dir.display());
                            let req = TransferRequest {
                                id: dl_id,
                                url,
                                dest_dir,
                                filename: None,
                                max_connections,
                                min_split_bytes: settings.min_split_bytes,
                                ephemeral_headers: None,
                            };
                            let status = execute_transfer(
                                Arc::clone(&db),
                                &backend,
                                req,
                                speed_limit_bps,
                            )
                            .await?;

                            (pkg_id, status)
                        }
                    }
                }
            };

            if auto_extract && run_status == TransferRunStatus::Completed {
                let outcome =
                    process_completed_package(&db, pkg_id, effective_delete_archives, None).await?;
                print_extract_outcome(pkg_id, outcome);
            }
        }
        Commands::Status => {
            print_status(&db)?;
        }
        Commands::Resume {
            download_id,
            connections,
            speed_limit_kbps,
        } => {
            let dl = db
                .get_download(DownloadId(download_id))?
                .with_context(|| format!("download #{download_id} not found"))?;
            if dl.state == DownloadState::Completed {
                println!(
                    "Download #{} ({}) is already completed.",
                    dl.id, dl.filename
                );
                return Ok(());
            }
            if dl.state == DownloadState::PasswordNeeded {
                println!(
                    "Download #{} ({}) is waiting for an archive password. Run: observerdl-cli extract {} --password <PASSWORD>",
                    dl.id, dl.filename, dl.package_id
                );
                return Ok(());
            }

            let pkg = db.get_package(dl.package_id)?.with_context(|| {
                format!(
                    "package #{} for download #{} not found",
                    dl.package_id, dl.id
                )
            })?;
            let (target_dest_dir, filename) =
                resolve_resume_target(&pkg.dest_dir, &dl.filename, dl.total_bytes.is_some())?;
            std::fs::create_dir_all(&target_dest_dir).with_context(|| {
                format!(
                    "failed to create destination directory {}",
                    target_dest_dir.display()
                )
            })?;

            let proxy_pool = load_proxy_pool(&settings)?;
            let max_connections = resolve_connections(connections, &settings);
            let speed_limit_bps = resolve_speed_limit_bps(speed_limit_kbps, &settings);

            println!("Resuming download #{} ({})...", dl.id, dl.filename);
            let req = TransferRequest {
                id: dl.id,
                url: dl.url,
                dest_dir: target_dest_dir,
                filename,
                max_connections,
                min_split_bytes: settings.min_split_bytes,
                ephemeral_headers: None,
            };

            let run_status = match dl.backend {
                BackendKind::HttpSegmented => {
                    let http_pool = settings.proxy_pool_apply_to_http.then_some(proxy_pool);
                    let backend = HttpSegmentedBackend::with_proxy_pool(http_pool);
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?
                }
                BackendKind::Mega => {
                    let net_watcher = NetworkChangeWatcher::start()?;
                    let backend = MegaBackend::new(proxy_pool, net_watcher);
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?
                }
                BackendKind::YtDlp => {
                    let manager = MediaToolManager::new(&paths.tools_dir);
                    let executable = manager
                        .resolve_yt_dlp()
                        .map(|tool| tool.path)
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "yt-dlp is not installed; run: observerdl-cli tools install"
                            )
                        })?;
                    let ffmpeg_dir = manager
                        .resolve_ffmpeg()
                        .and_then(|tool| tool.path.parent().map(Path::to_path_buf));
                    let backend = build_ytdlp_backend(&executable, YtDlpPreset::Best, ffmpeg_dir);
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?
                }
                BackendKind::Torrent => {
                    bail!(
                        "download #{} uses unsupported backend '{}' in CLI",
                        dl.id,
                        dl.backend
                    );
                }
            };

            if pkg.auto_extract && run_status == TransferRunStatus::Completed {
                let outcome = process_completed_package(
                    &db,
                    pkg.id,
                    settings.delete_archives_after_extract,
                    None,
                )
                .await?;
                print_extract_outcome(pkg.id, outcome);
            }
        }
        Commands::Extract {
            package_id,
            password,
            delete_archives,
        } => {
            let pkg_id = PackageId(package_id);
            let effective_delete_archives =
                delete_archives || settings.delete_archives_after_extract;
            let outcome = extract_package_force(
                &db,
                pkg_id,
                effective_delete_archives,
                password.as_deref(),
            )
            .await?;
            print_extract_outcome(pkg_id, outcome);
        }
        Commands::Proxies { .. }
        | Commands::Resolvers { .. }
        | Commands::Resolve { .. }
        | Commands::Tools { .. } => {
            unreachable!("handled prior to database initialization")
        }
    }

    Ok(())
}

fn load_registry(
    paths: &ResolvedPaths,
    overrides: &TestOverrides,
) -> anyhow::Result<ResolverRegistry> {
    let key = overrides.optional_verifying_key()?;
    let config = overrides.sandbox_config();
    ResolverRegistry::load_for_dir(&paths.resolvers_dir, key.as_ref(), config)
        .map_err(|err| anyhow::anyhow!("failed to load resolver registry: {err}"))
}

async fn handle_resolvers_command(
    action: ResolverCommands,
    paths: &ResolvedPaths,
    overrides: &TestOverrides,
) -> anyhow::Result<()> {
    match action {
        ResolverCommands::List => {
            let registry = load_registry(paths, overrides)?;
            println!("Resolver bundle: {}", registry.bundle_version());
            println!("Resolvers ({}):", registry.entries().len());
            for entry in registry.entries() {
                println!(
                    "  - {} {} [{}] domains={} path={}",
                    entry.meta.id,
                    entry.meta.version,
                    entry.source.as_str(),
                    entry.meta.domains.join(","),
                    entry.path
                );
            }
        }
        ResolverCommands::Update { source_url } => {
            let registry = load_registry(paths, overrides)?;
            let current_version = registry.bundle_version().to_string();
            let base_url = source_url.unwrap_or_else(|| DEFAULT_BUNDLE_BASE_URL.to_string());
            let config = BundleUpdaterConfig {
                base_url,
                public_key: overrides.verifying_key()?,
                allow_loopback_http: overrides.loopback_allowed(),
            };
            let updater = BundleUpdater::new(config)?;
            match updater
                .update_into(&paths.resolvers_dir, &current_version)
                .await?
            {
                UpdateOutcome::UpToDate { version } => {
                    println!("Resolver bundle is up to date (version {version}).");
                }
                UpdateOutcome::Installed { version, scripts } => {
                    println!(
                        "Installed resolver bundle {version} (scripts: {}).",
                        scripts.join(", ")
                    );
                }
            }
        }
    }
    Ok(())
}

async fn handle_resolve_command(
    url: &str,
    paths: &ResolvedPaths,
    overrides: &TestOverrides,
) -> anyhow::Result<()> {
    let registry = load_registry(paths, overrides)?;
    let url_owned = url.to_string();
    let output = tokio::task::spawn_blocking(move || registry.resolve(&url_owned))
        .await
        .context("resolver task failed")?
        .map_err(|err| anyhow::anyhow!("resolver error: {err}"))?;
    match output {
        ResolverOutput::Items(items) => {
            println!("Resolved {} item(s):", items.len());
            for item in &items {
                let size = item
                    .size
                    .map(format_bytes)
                    .unwrap_or_else(|| "unknown".to_string());
                println!(
                    "  - {} | size={} | group={} | url={}",
                    item.filename,
                    size,
                    item.group.as_deref().unwrap_or("-"),
                    item.url
                );
                for (name, value) in &item.headers {
                    let lower = name.to_ascii_lowercase();
                    if lower == "cookie" || lower == "authorization" {
                        println!("    header {name}: <redacted>");
                    } else {
                        println!("    header {name}: {value}");
                    }
                }
            }
        }
        ResolverOutput::Failure(failure) => {
            bail!("resolver failed ({}): {}", failure.kind, failure.message);
        }
    }
    Ok(())
}

async fn handle_tools_command(
    action: ToolCommands,
    paths: &ResolvedPaths,
    overrides: &TestOverrides,
) -> anyhow::Result<()> {
    match action {
        ToolCommands::Status => {
            let manager = MediaToolManager::new(&paths.tools_dir);
            println!("Tools directory: {}", manager.tools_dir().display());
            match manager.resolve_yt_dlp() {
                Some(tool) => println!(
                    "yt-dlp: {} [{}]",
                    tool.path.display(),
                    tool.origin.as_str()
                ),
                None => println!("yt-dlp: not installed"),
            }
            match manager.resolve_ffmpeg() {
                Some(tool) => println!(
                    "ffmpeg: {} [{}]",
                    tool.path.display(),
                    tool.origin.as_str()
                ),
                None => println!("ffmpeg: not installed"),
            }
        }
        ToolCommands::Install { source_url } => {
            let base_url = source_url.unwrap_or_else(|| DEFAULT_BUNDLE_BASE_URL.to_string());
            let config = BundleUpdaterConfig {
                base_url,
                public_key: overrides.verifying_key()?,
                allow_loopback_http: overrides.loopback_allowed(),
            };
            let updater = BundleUpdater::new(config)?;
            let verified = updater.fetch_verified_manifest().await?;
            let manifest = rewrite_manifest_tool_urls(verified.manifest, &overrides.host_rewrites);
            let manager = MediaToolManager::new(&paths.tools_dir);
            let options = InstallOptions {
                allow_loopback_http: overrides.loopback_allowed(),
                ..InstallOptions::default()
            };
            for kind in [ToolKind::YtDlp, ToolKind::Ffmpeg] {
                let report = manager
                    .install_from_manifest(&manifest, kind, options.clone())
                    .await?;
                println!(
                    "Installed {} {} -> {} (license={}, {} bytes)",
                    report.kind.label(),
                    report.version,
                    report.path.display(),
                    report.license,
                    report.downloaded_bytes
                );
            }
        }
    }
    Ok(())
}

fn rewrite_manifest_tool_urls(
    mut manifest: SignedManifest,
    rewrites: &BTreeMap<String, String>,
) -> SignedManifest {
    if rewrites.is_empty() {
        return manifest;
    }
    if let Some(tool) = &mut manifest.yt_dlp {
        tool.url = rewrite_with_map(&tool.url, rewrites);
    }
    if let Some(tool) = &mut manifest.ffmpeg_lgpl {
        tool.url = rewrite_with_map(&tool.url, rewrites);
    }
    manifest
}

struct HosterDownloadParams<'a> {
    dest_dir: &'a Path,
    auto_extract: bool,
    min_split_bytes: u64,
    max_connections: usize,
    speed_limit_bps: Option<u64>,
}

async fn run_hoster_download(
    db: Arc<Database>,
    backend: &HttpSegmentedBackend,
    registry: ResolverRegistry,
    url: &str,
    params: HosterDownloadParams<'_>,
) -> anyhow::Result<(PackageId, TransferRunStatus)> {
    let HosterDownloadParams {
        dest_dir,
        auto_extract,
        min_split_bytes,
        max_connections,
        speed_limit_bps,
    } = params;
    let url_owned = url.to_string();
    let output = tokio::task::spawn_blocking(move || registry.resolve(&url_owned))
        .await
        .context("resolver task failed")?
        .map_err(|err| anyhow::anyhow!("resolver error: {err}"))?;
    let items = match output {
        ResolverOutput::Items(items) => items,
        ResolverOutput::Failure(failure) => {
            bail!(
                "resolver failed ({}): {}",
                failure.kind,
                failure.message
            );
        }
    };
    if items.is_empty() {
        bail!("resolver returned no downloadable items for {url}");
    }

    let package_name = if items.len() == 1 {
        items[0].filename.clone()
    } else {
        items
            .iter()
            .find_map(|item| item.group.clone())
            .unwrap_or_else(|| derive_initial_filename(url))
    };
    let pkg_id = db.create_package(&NewPackage {
        name: package_name.clone(),
        dest_dir: dest_dir.to_path_buf(),
        auto_extract,
    })?;
    println!(
        "Resolved {url} via Lua resolver -> package #{pkg_id} \"{package_name}\" ({} item(s))",
        items.len()
    );

    let mut requests = Vec::with_capacity(items.len());
    for item in items {
        let filename = item.filename.clone();
        let dl_id = db.add_download(&NewDownload {
            package_id: pkg_id,
            url: item.url.clone(),
            filename: filename.clone(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: item.size,
        })?;
        println!(
            "Queued download #{dl_id} ({filename}) -> {}",
            dest_dir.display()
        );
        requests.push(TransferRequest {
            id: dl_id,
            url: item.url,
            dest_dir: dest_dir.to_path_buf(),
            filename: Some(filename),
            max_connections,
            min_split_bytes,
            ephemeral_headers: ephemeral_headers_from_item(&item.headers),
        });
    }

    let cancel = CancellationToken::new();
    let sig_task = spawn_ctrl_c_listener(cancel.clone());
    let status = run_transfer_batch(
        Arc::clone(&db),
        backend,
        requests,
        speed_limit_bps,
        cancel,
    )
    .await?;
    sig_task.abort();
    Ok((pkg_id, status))
}

fn ephemeral_headers_from_item(headers: &BTreeMap<String, String>) -> Option<EphemeralRequestHeaders> {
    let mut result = EphemeralRequestHeaders::default();
    for (name, value) in headers {
        match name.trim().to_ascii_lowercase().as_str() {
            "referer" | "referrer" => result.referer = Some(value.clone()),
            "user-agent" => result.user_agent = Some(value.clone()),
            "cookie" => result.cookie = Some(value.clone()),
            _ => {}
        }
    }
    if result.referer.is_none() && result.user_agent.is_none() && result.cookie.is_none() {
        None
    } else {
        Some(result)
    }
}

fn resolve_ytdlp_executable(explicit: Option<&str>, tools_dir: &Path) -> anyhow::Result<PathBuf> {
    if let Some(path) = explicit {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let manager = MediaToolManager::new(tools_dir);
    manager
        .resolve_yt_dlp()
        .map(|tool| tool.path)
        .ok_or_else(|| {
            anyhow::anyhow!("yt-dlp is not installed; run: observerdl-cli tools install (or pass --ytdlp=PATH)")
        })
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
    YtDlpBackend::with_preset(executable.to_path_buf(), preset)
        .with_ffmpeg_location(ffmpeg_dir)
}

fn handle_proxies_command(
    action: ProxyCommands,
    settings: &mut Settings,
    settings_path: &Path,
) -> anyhow::Result<()> {
    match action {
        ProxyCommands::List => {
            if settings.encrypted_proxies.is_empty() {
                println!("No proxies configured.");
                return Ok(());
            }
            let pool = ProxyPool::from_dpapi_encrypted(
                &settings.encrypted_proxies,
                Duration::from_secs(60),
            )?;
            println!("Proxies ({}):", pool.len());
            for idx in 0..pool.len() {
                if let Some(lease) = pool.acquire() {
                    println!("  [{}] {}", idx + 1, lease.redacted_url());
                }
            }
        }
        ProxyCommands::Add { url } => {
            let trimmed = url.trim();
            let entry = ProxyEntry::parse(trimmed)?;
            let ciphertext = dpapi::protect_string(trimmed)?;
            settings.encrypted_proxies.push(ciphertext);
            settings.save_atomic(settings_path)?;
            println!("Added proxy: {}", entry.redacted_url());
        }
        ProxyCommands::Clear => {
            let count = settings.encrypted_proxies.len();
            settings.encrypted_proxies.clear();
            settings.save_atomic(settings_path)?;
            println!("Cleared {count} proxy entry/entries.");
        }
    }
    Ok(())
}

fn load_proxy_pool(settings: &Settings) -> anyhow::Result<Arc<ProxyPool>> {
    if settings.encrypted_proxies.is_empty() {
        Ok(ProxyPool::empty())
    } else {
        ProxyPool::from_dpapi_encrypted(&settings.encrypted_proxies, Duration::from_secs(60))
    }
}

fn print_extract_outcome(package_id: PackageId, outcome: PackageExtractOutcome) {
    match outcome {
        PackageExtractOutcome::SkippedNotEnabled => {
            println!("Extraction skipped for package #{package_id} (auto-extract disabled).");
        }
        PackageExtractOutcome::WaitingForIncompleteDownloads { remaining } => {
            println!(
                "Package #{package_id} is waiting for {remaining} incomplete download(s) before extracting."
            );
        }
        PackageExtractOutcome::NoArchivesFound => {
            println!("No supported archives found in package #{package_id}.");
        }
        PackageExtractOutcome::Extracted(results) => {
            let total_files: usize = results.iter().map(|r| r.extracted_files.len()).sum();
            let deleted_vols: usize = results.iter().map(|r| r.deleted_volumes.len()).sum();
            println!(
                "Extracted {} archive set(s) ({total_files} file(s), {deleted_vols} archive volume(s) deleted) for package #{package_id}.",
                results.len()
            );
        }
        PackageExtractOutcome::PasswordNeeded {
            archive_name,
            wrong_password,
        } => {
            if wrong_password {
                println!(
                    "Incorrect password for archive \"{archive_name}\" in package #{package_id}; state remains password_needed."
                );
            } else {
                println!(
                    "Password required for archive \"{archive_name}\" in package #{package_id}; state set to password_needed. Run: observerdl-cli extract {package_id} --password <PASSWORD>"
                );
            }
        }
        PackageExtractOutcome::IncompleteVolumes(missing) => {
            println!(
                "Incomplete multi-part archive in package #{package_id}; missing volume(s): {}",
                missing.join(", ")
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferRunStatus {
    Completed,
    Paused,
}

fn spawn_ctrl_c_listener(cancel: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("Ctrl+C received, pausing download cleanly...");
            cancel.cancel();
        }
    })
}

async fn run_transfer_batch(
    db: Arc<Database>,
    backend: &dyn TransferBackend,
    requests: Vec<TransferRequest>,
    speed_limit_bps: Option<u64>,
    cancel: CancellationToken,
) -> anyhow::Result<TransferRunStatus> {
    for req in requests {
        if cancel.is_cancelled() {
            return Ok(TransferRunStatus::Paused);
        }
        let status = execute_transfer_with_cancel(
            Arc::clone(&db),
            backend,
            req,
            speed_limit_bps,
            cancel.clone(),
        )
        .await?;
        if status == TransferRunStatus::Paused {
            return Ok(TransferRunStatus::Paused);
        }
    }
    Ok(TransferRunStatus::Completed)
}

async fn execute_transfer(
    db: Arc<Database>,
    backend: &dyn TransferBackend,
    req: TransferRequest,
    speed_limit_bps: Option<u64>,
) -> anyhow::Result<TransferRunStatus> {
    let cancel = CancellationToken::new();
    let sig_task = spawn_ctrl_c_listener(cancel.clone());
    let status =
        execute_transfer_with_cancel(db, backend, req, speed_limit_bps, cancel).await;
    sig_task.abort();
    status
}

async fn execute_transfer_with_cancel(
    db: Arc<Database>,
    backend: &dyn TransferBackend,
    req: TransferRequest,
    speed_limit_bps: Option<u64>,
    cancel: CancellationToken,
) -> anyhow::Result<TransferRunStatus> {
    let limiter = SpeedLimiter::new(speed_limit_bps);
    let (tx, mut rx) = mpsc::unbounded_channel();

    let event_task = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            match event {
                TransferEvent::Probed {
                    filename,
                    total_bytes,
                    supports_ranges,
                    ..
                } => {
                    println!(
                        "Probed: {filename} ({}, ranges={supports_ranges})",
                        format_opt_bytes(total_bytes)
                    );
                }
                TransferEvent::Progress {
                    downloaded_bytes,
                    total_bytes,
                    bytes_per_sec,
                    segments,
                } => {
                    println!(
                        "Progress: {} | {}/s | {} seg(s)",
                        format_progress(downloaded_bytes, total_bytes),
                        format_bytes(bytes_per_sec),
                        segments.len()
                    );
                }
                TransferEvent::Completed {
                    final_path,
                    total_bytes,
                } => {
                    println!(
                        "Completed: {} ({})",
                        final_path.display(),
                        format_bytes(total_bytes)
                    );
                }
                TransferEvent::Paused => {
                    println!("Paused cleanly.");
                }
                TransferEvent::PausedQuota => {
                    println!("Paused due to host quota (509); waiting for IP change or proxy.");
                }
                TransferEvent::Failed(err) => {
                    eprintln!("Failed: {err}");
                }
            }
        }
    });

    let ctx = TransferContext::new(db, limiter, cancel.clone(), tx);
    let result = backend.run(req, ctx).await;
    let _ = event_task.await;

    match result {
        Ok(_) => {
            if cancel.is_cancelled() {
                Ok(TransferRunStatus::Paused)
            } else {
                Ok(TransferRunStatus::Completed)
            }
        }
        Err(TransferError::Cancelled | TransferError::QuotaExceeded) => {
            Ok(TransferRunStatus::Paused)
        }
        Err(err) => Err(err.into()),
    }
}

/// Resolves `(dest_dir, leaf_filename)` from a package's root directory and persisted `dl.filename`.
///
/// When `dl_filename` contains relative parent segments (e.g. a nested Mega folder entry),
/// validates and sanitizes every path component via [`resolve_safe_child_path`] so traversal
/// cannot escape `pkg_dest_dir`, returning `(pkg_dest_dir/<parents>, Some(<leaf>))`.
fn resolve_resume_target(
    pkg_dest_dir: &Path,
    dl_filename: &str,
    has_known_size: bool,
) -> anyhow::Result<(PathBuf, Option<String>)> {
    if dl_filename.is_empty() {
        return Ok((pkg_dest_dir.to_path_buf(), None));
    }

    let safe_full = resolve_safe_child_path(pkg_dest_dir, dl_filename)?;
    let target_dir = safe_full
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| pkg_dest_dir.to_path_buf());
    let leaf = safe_full
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string);

    if target_dir != pkg_dest_dir {
        Ok((target_dir, leaf))
    } else if has_known_size {
        Ok((pkg_dest_dir.to_path_buf(), leaf))
    } else {
        Ok((pkg_dest_dir.to_path_buf(), None))
    }
}

fn print_status(db: &Database) -> anyhow::Result<()> {
    let packages = db.list_packages()?;
    let downloads = db.list_downloads()?;

    if packages.is_empty() && downloads.is_empty() {
        println!("No packages or downloads found.");
        return Ok(());
    }

    println!("Packages ({}):", packages.len());
    let mut pkg_map: HashMap<PackageId, (String, PathBuf)> = HashMap::with_capacity(packages.len());
    for pkg in packages {
        println!(
            "  pkg #{} \"{}\" -> {} (auto_extract={})",
            pkg.id,
            pkg.name,
            pkg.dest_dir.display(),
            pkg.auto_extract
        );
        pkg_map.insert(pkg.id, (pkg.name, pkg.dest_dir));
    }

    println!("Downloads ({}):", downloads.len());
    for dl in downloads {
        let dest = pkg_map
            .get(&dl.package_id)
            .map(|(_, dir)| dir.display().to_string())
            .unwrap_or_else(|| "<unknown>".to_string());
        let progress = format_progress(dl.downloaded_bytes, dl.total_bytes);
        println!(
            "  #{} (pkg #{}) [{}] {} | {} | {} | dest={} | url={}",
            dl.id, dl.package_id, dl.state, dl.filename, dl.backend, progress, dest, dl.url
        );
        if let Some(err) = dl.error {
            println!("    error: {err}");
        }
    }

    Ok(())
}

fn resolve_connections(override_conns: Option<usize>, settings: &Settings) -> usize {
    override_conns
        .unwrap_or(settings.max_connections_per_file as usize)
        .max(1)
}

fn resolve_speed_limit_bps(override_kbps: Option<u64>, settings: &Settings) -> Option<u64> {
    match override_kbps {
        Some(0) => None,
        Some(kbps) => Some(kbps.saturating_mul(1024)),
        None => settings.global_speed_limit_bps,
    }
}

fn derive_initial_filename(url: &str) -> String {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let leaf = path_part
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .unwrap_or("download");
    sanitize_filename(leaf)
}

fn format_progress(downloaded: u64, total: Option<u64>) -> String {
    match total {
        Some(t) if t > 0 => {
            let pct = (downloaded as f64 / t as f64) * 100.0;
            format!(
                "{} / {} ({pct:.1}%)",
                format_bytes(downloaded),
                format_bytes(t)
            )
        }
        Some(0) => format!("{} / 0 B (100.0%)", format_bytes(downloaded)),
        _ => format_bytes(downloaded),
    }
}

fn format_opt_bytes(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) => format_bytes(b),
        None => "unknown size".to_string(),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_resolve_resume_target_nested_flat_and_traversal() {
        let base = Path::new(r"C:\downloads\pkg");

        let (dir, leaf) = resolve_resume_target(base, "sample.bin", true).unwrap();
        assert_eq!(dir, base);
        assert_eq!(leaf.as_deref(), Some("sample.bin"));

        let (dir, leaf) = resolve_resume_target(base, "sample.bin", false).unwrap();
        assert_eq!(dir, base);
        assert_eq!(leaf, None);

        let (dir, leaf) = resolve_resume_target(base, "season1/ep01/video.mkv", false).unwrap();
        assert_eq!(dir, base.join("season1").join("ep01"));
        assert_eq!(leaf.as_deref(), Some("video.mkv"));

        let (dir, leaf) = resolve_resume_target(base, r"season1\ep01\video.mkv", true).unwrap();
        assert_eq!(dir, base.join("season1").join("ep01"));
        assert_eq!(leaf.as_deref(), Some("video.mkv"));

        let (dir, leaf) = resolve_resume_target(base, "CON/NUL.txt", true).unwrap();
        assert_eq!(dir, base.join("_CON"));
        assert_eq!(leaf.as_deref(), Some("_NUL.txt"));

        assert!(resolve_resume_target(base, "../escape.bin", true).is_err());
        assert!(resolve_resume_target(base, "sub/../../escape.bin", true).is_err());
        assert!(resolve_resume_target(base, "/abs/path.bin", true).is_err());
    }

    #[tokio::test]
    async fn test_run_transfer_batch_stops_subsequent_files_on_pause() {
        use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};

        let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();
        let server = MockHttpServer::start(MockServerConfig {
            body: payload,
            support_ranges: true,
            per_chunk_delay_ms: 25,
            ..Default::default()
        })
        .await;

        let tmp = tempdir().unwrap();
        let sub_dir = tmp.path().join("sub");
        std::fs::create_dir_all(&sub_dir).unwrap();

        let db = Arc::new(Database::open(&tmp.path().join("state.db")).unwrap());
        let pkg_id = db
            .create_package(&NewPackage {
                name: "folder".into(),
                dest_dir: tmp.path().to_path_buf(),
                auto_extract: true,
            })
            .unwrap();
        let dl1 = db
            .add_download(&NewDownload {
                package_id: pkg_id,
                url: server.url("/a.bin"),
                filename: "sub/a.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();
        let dl2 = db
            .add_download(&NewDownload {
                package_id: pkg_id,
                url: server.url("/b.bin"),
                filename: "sub/b.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let backend = HttpSegmentedBackend::new();
        let cancel = CancellationToken::new();
        let cancel_soon = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_soon.cancel();
        });

        let requests = vec![
            TransferRequest {
                id: dl1,
                url: server.url("/a.bin"),
                dest_dir: sub_dir.clone(),
                filename: Some("a.bin".into()),
                max_connections: 2,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            TransferRequest {
                id: dl2,
                url: server.url("/b.bin"),
                dest_dir: sub_dir,
                filename: Some("b.bin".into()),
                max_connections: 2,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
        ];

        let status = run_transfer_batch(Arc::clone(&db), &backend, requests, None, cancel)
            .await
            .unwrap();
        assert_eq!(status, TransferRunStatus::Paused);
        assert_eq!(
            db.get_download(dl1).unwrap().unwrap().state,
            DownloadState::Paused
        );
        assert_eq!(
            db.get_download(dl2).unwrap().unwrap().state,
            DownloadState::Queued
        );
    }
}
