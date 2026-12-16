use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context};
use clap::{CommandFactory, Parser, Subcommand};
use observerdl_core::branding;
use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadId, DownloadState, NewDownload, NewPackage, PackageId,
};
use observerdl_core::paths::AppPaths;
use observerdl_core::sanitize::sanitize_filename;
use observerdl_core::settings::Settings;
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferEvent, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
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
    /// Download a URL using the segmented HTTP backend.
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

    let (settings, settings_warning) = Settings::load(&paths.settings_path);
    if let Some(warning) = settings_warning {
        eprintln!("warning: {warning}");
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
        } => {
            let dest_dir = output_dir.unwrap_or_else(|| settings.default_download_dir.clone());
            std::fs::create_dir_all(&dest_dir).with_context(|| {
                format!("failed to create output directory {}", dest_dir.display())
            })?;

            let backend = HttpSegmentedBackend::new();
            if !backend.can_handle(&url) {
                bail!("unsupported URL scheme (expected http:// or https://): {url}");
            }

            let initial_filename = derive_initial_filename(&url);
            let pkg_id = db.create_package(&NewPackage {
                name: initial_filename.clone(),
                dest_dir: dest_dir.clone(),
                auto_extract: settings.auto_extract_archives,
            })?;
            let dl_id = db.add_download(&NewDownload {
                package_id: pkg_id,
                url: url.clone(),
                filename: initial_filename,
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })?;

            let max_connections = resolve_connections(connections, &settings);
            let speed_limit_bps = resolve_speed_limit_bps(speed_limit_kbps, &settings);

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

            execute_transfer(db, &backend, req, speed_limit_bps).await?;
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
            if dl.backend != BackendKind::HttpSegmented {
                bail!(
                    "download #{} uses unsupported backend '{}' in M1 CLI",
                    dl.id,
                    dl.backend
                );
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

            let backend = HttpSegmentedBackend::new();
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

            execute_transfer(db, &backend, req, speed_limit_bps).await?;
        }
    }

    Ok(())
}

async fn execute_transfer(
    db: Arc<Database>,
    backend: &HttpSegmentedBackend,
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
