use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use clap::{CommandFactory, Parser, Subcommand};
use observerdl_core::branding;
use observerdl_core::db::Database;
use observerdl_core::dpapi;
use observerdl_core::model::{
    BackendKind, DownloadId, DownloadState, NewDownload, NewPackage, PackageId,
};
use observerdl_core::paths::AppPaths;
use observerdl_core::sanitize::sanitize_filename;
use observerdl_core::settings::Settings;
use observerdl_engine::archive::{process_completed_package, PackageExtractOutcome};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferEvent, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::mega::{link::MegaLink, MegaBackend};
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::{ProxyEntry, ProxyPool};
use observerdl_engine::throttle::SpeedLimiter;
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
}

impl ResolvedPaths {
    fn resolve(data_dir: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(root) = data_dir {
            return Ok(Self {
                is_portable: root.join("portable.flag").exists(),
                settings_path: root.join("settings.json"),
                db_path: root.join("state.db"),
            });
        }

        let paths = AppPaths::resolve_default()?;
        Ok(Self {
            is_portable: paths.is_portable,
            settings_path: paths.settings_path(),
            db_path: paths.db_path(),
        })
    }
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

            let pkg_id = match MegaLink::parse(&url) {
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
                            filename: rel_display,
                            backend: BackendKind::Mega,
                            state: DownloadState::Queued,
                            total_bytes: Some(entry.size),
                        })?;
                        planned.push((dl_id, entry));
                    }

                    println!(
                        "Resolved Mega folder \"{}\" ({} file(s)) -> package #{pkg_id}",
                        folder.root_name,
                        planned.len()
                    );

                    for (dl_id, entry) in planned {
                        let entry_dest_dir = match entry.relative_path.parent() {
                            Some(parent) if !parent.as_os_str().is_empty() => dest_dir.join(parent),
                            _ => dest_dir.clone(),
                        };
                        std::fs::create_dir_all(&entry_dest_dir).with_context(|| {
                            format!(
                                "failed to create destination directory {}",
                                entry_dest_dir.display()
                            )
                        })?;
                        let leaf_name = entry
                            .relative_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(ToString::to_string);

                        println!(
                            "Queued download #{dl_id} ({}) -> {}",
                            entry.relative_path.display(),
                            entry_dest_dir.display()
                        );
                        let req = TransferRequest {
                            id: dl_id,
                            url: entry.internal_url,
                            dest_dir: entry_dest_dir,
                            filename: leaf_name,
                            max_connections,
                            min_split_bytes: settings.min_split_bytes,
                            ephemeral_headers: None,
                        };
                        execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;
                    }

                    pkg_id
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
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;

                    pkg_id
                }
                Err(_) => {
                    let http_pool = settings.proxy_pool_apply_to_http.then_some(proxy_pool);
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
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;

                    pkg_id
                }
            };

            if auto_extract {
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
            std::fs::create_dir_all(&pkg.dest_dir).with_context(|| {
                format!(
                    "failed to create destination directory {}",
                    pkg.dest_dir.display()
                )
            })?;

            let proxy_pool = load_proxy_pool(&settings)?;
            let max_connections = resolve_connections(connections, &settings);
            let speed_limit_bps = resolve_speed_limit_bps(speed_limit_kbps, &settings);
            let filename = if dl.total_bytes.is_some() {
                Some(dl.filename.clone())
            } else {
                None
            };

            println!("Resuming download #{} ({})...", dl.id, dl.filename);
            let req = TransferRequest {
                id: dl.id,
                url: dl.url,
                dest_dir: pkg.dest_dir,
                filename,
                max_connections,
                min_split_bytes: settings.min_split_bytes,
                ephemeral_headers: None,
            };

            match dl.backend {
                BackendKind::HttpSegmented => {
                    let http_pool = settings.proxy_pool_apply_to_http.then_some(proxy_pool);
                    let backend = HttpSegmentedBackend::with_proxy_pool(http_pool);
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;
                }
                BackendKind::Mega => {
                    let net_watcher = NetworkChangeWatcher::start()?;
                    let backend = MegaBackend::new(proxy_pool, net_watcher);
                    execute_transfer(Arc::clone(&db), &backend, req, speed_limit_bps).await?;
                }
                BackendKind::YtDlp | BackendKind::Torrent => {
                    bail!(
                        "download #{} uses unsupported backend '{}' in M2 CLI",
                        dl.id,
                        dl.backend
                    );
                }
            }

            if pkg.auto_extract {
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
            let outcome = process_completed_package(
                &db,
                pkg_id,
                effective_delete_archives,
                password.as_deref(),
            )
            .await?;
            print_extract_outcome(pkg_id, outcome);
        }
        Commands::Proxies { .. } => unreachable!("handled prior to database initialization"),
    }

    Ok(())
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

async fn execute_transfer(
    db: Arc<Database>,
    backend: &dyn TransferBackend,
    req: TransferRequest,
    speed_limit_bps: Option<u64>,
) -> anyhow::Result<()> {
    let limiter = SpeedLimiter::new(speed_limit_bps);
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let cancel_on_sig = cancel.clone();
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("Ctrl+C received, pausing download cleanly...");
            cancel_on_sig.cancel();
        }
    });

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

    let ctx = TransferContext::new(db, limiter, cancel, tx);
    let result = backend.run(req, ctx).await;
    sig_task.abort();
    let _ = event_task.await;

    result?;
    Ok(())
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
