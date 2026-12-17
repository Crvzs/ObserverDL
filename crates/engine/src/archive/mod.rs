//! Archive detection, multi-part volume grouping, and safe extraction for `.zip`, `.7z`, and `.rar`.

pub mod detect;
pub mod extract;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use observerdl_core::db::Database;
use observerdl_core::model::{DownloadId, DownloadRecord, DownloadState, PackageId};
use observerdl_core::sanitize::to_windows_long_path;

use crate::backend::TransferError;
use detect::{ArchiveSet, detect_archive_sets};
use extract::{ArchiveError, ExtractOptions, ExtractResult, extract_archive_set};

/// Outcome of running package-level archive post-processing.
#[derive(Debug, Clone)]
pub enum PackageExtractOutcome {
    /// `auto_extract` is disabled and no explicit password retry was requested.
    SkippedNotEnabled,
    /// One or more downloads in the package have not reached `Completed` or `PasswordNeeded`.
    WaitingForIncompleteDownloads { remaining: usize },
    /// No supported archive files were found among existing downloaded files.
    NoArchivesFound,
    /// All detected archive sets were extracted successfully.
    Extracted(Vec<ExtractResult>),
    /// Extraction paused because an archive requires a password or the provided password was wrong.
    PasswordNeeded {
        archive_name: String,
        wrong_password: bool,
    },
    /// One or more detected multi-part archive sets are missing volumes.
    IncompleteVolumes(Vec<String>),
}

fn normalize_for_match(path: &Path) -> PathBuf {
    fs::canonicalize(to_windows_long_path(path)).unwrap_or_else(|_| path.to_path_buf())
}

fn match_volume_downloads(
    set: &ArchiveSet,
    dest_dir: &Path,
    downloads: &[DownloadRecord],
) -> Vec<DownloadId> {
    let normalized_downloads: Vec<(DownloadId, PathBuf, PathBuf)> = downloads
        .iter()
        .map(|dl| {
            let joined = dest_dir.join(&dl.filename);
            let norm = normalize_for_match(&joined);
            (dl.id, joined, norm)
        })
        .collect();

    let mut seen = HashSet::new();
    let mut matched = Vec::new();
    for vol in &set.all_volumes {
        let vol_norm = normalize_for_match(vol);
        for (id, joined, dl_norm) in &normalized_downloads {
            if (joined == vol || *dl_norm == vol_norm) && seen.insert(*id) {
                matched.push(*id);
            }
        }
    }
    matched
}

fn archive_display_name(set: &ArchiveSet) -> String {
    set.entry_volume
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&set.stem)
        .to_string()
}

fn update_downloads_state(
    db: &Database,
    ids: &[DownloadId],
    state: DownloadState,
    error: Option<&str>,
) -> Result<(), TransferError> {
    for &id in ids {
        db.update_download_state(id, state, error).map_err(|e| {
            TransferError::Io(format!("failed to update download {id} to {state}: {e}"))
        })?;
    }
    Ok(())
}

/// Inspects a package's downloads and extracts any complete archive sets if enabled or retried with a password.
pub async fn process_completed_package(
    db: &Database,
    package_id: PackageId,
    delete_archives: bool,
    password: Option<&str>,
) -> Result<PackageExtractOutcome, TransferError> {
    process_completed_package_inner(db, package_id, delete_archives, password, false).await
}

/// Inspects a package's downloads and extracts any complete archive sets regardless of the
/// package's `auto_extract` flag (used by explicit user-triggered extraction).
pub async fn extract_package_force(
    db: &Database,
    package_id: PackageId,
    delete_archives: bool,
    password: Option<&str>,
) -> Result<PackageExtractOutcome, TransferError> {
    process_completed_package_inner(db, package_id, delete_archives, password, true).await
}

async fn process_completed_package_inner(
    db: &Database,
    package_id: PackageId,
    delete_archives: bool,
    password: Option<&str>,
    ignore_auto_extract_flag: bool,
) -> Result<PackageExtractOutcome, TransferError> {
    let pkg = db
        .get_package(package_id)
        .map_err(|e| TransferError::Io(format!("failed to load package {package_id}: {e}")))?
        .ok_or_else(|| TransferError::Io(format!("package {package_id} not found")))?;

    if !ignore_auto_extract_flag && password.is_none() && !pkg.auto_extract {
        return Ok(PackageExtractOutcome::SkippedNotEnabled);
    }

    let downloads = db.list_downloads_for_package(package_id).map_err(|e| {
        TransferError::Io(format!(
            "failed to list downloads for package {package_id}: {e}"
        ))
    })?;

    let remaining = downloads
        .iter()
        .filter(|dl| {
            !matches!(
                dl.state,
                DownloadState::Completed | DownloadState::PasswordNeeded
            )
        })
        .count();
    if remaining > 0 {
        return Ok(PackageExtractOutcome::WaitingForIncompleteDownloads { remaining });
    }

    let candidate_paths: Vec<PathBuf> = downloads
        .iter()
        .filter(|dl| !dl.filename.is_empty())
        .map(|dl| pkg.dest_dir.join(&dl.filename))
        .filter(|path| to_windows_long_path(path).is_file())
        .collect();

    let sets = detect_archive_sets(&candidate_paths);
    if sets.is_empty() {
        return Ok(PackageExtractOutcome::NoArchivesFound);
    }

    let missing: Vec<String> = sets
        .iter()
        .flat_map(|s| s.missing_volumes.iter().cloned())
        .collect();
    if !missing.is_empty() {
        return Ok(PackageExtractOutcome::IncompleteVolumes(missing));
    }

    let mut results = Vec::with_capacity(sets.len());
    for set in sets {
        let matched_ids = match_volume_downloads(&set, &pkg.dest_dir, &downloads);
        update_downloads_state(db, &matched_ids, DownloadState::Extracting, None)?;

        let set_owned = set.clone();
        let set_dest_dir = set
            .entry_volume
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&pkg.dest_dir)
            .to_path_buf();
        let opts = ExtractOptions {
            dest_dir: set_dest_dir,
            password: password.map(str::to_string),
            delete_archives_after_extract: delete_archives,
        };

        let outcome = tokio::task::spawn_blocking(move || extract_archive_set(&set_owned, &opts))
            .await
            .map_err(|e| TransferError::Io(format!("archive extraction task panicked: {e}")))?;

        match outcome {
            Ok(extract_res) => {
                update_downloads_state(db, &matched_ids, DownloadState::Completed, None)?;
                results.push(extract_res);
            }
            Err(ArchiveError::PasswordRequired) => {
                update_downloads_state(
                    db,
                    &matched_ids,
                    DownloadState::PasswordNeeded,
                    Some("Password required"),
                )?;
                return Ok(PackageExtractOutcome::PasswordNeeded {
                    archive_name: archive_display_name(&set),
                    wrong_password: false,
                });
            }
            Err(ArchiveError::WrongPassword) => {
                update_downloads_state(
                    db,
                    &matched_ids,
                    DownloadState::PasswordNeeded,
                    Some("Incorrect archive password"),
                )?;
                return Ok(PackageExtractOutcome::PasswordNeeded {
                    archive_name: archive_display_name(&set),
                    wrong_password: true,
                });
            }
            Err(ArchiveError::IncompleteVolumes(missing)) => {
                update_downloads_state(db, &matched_ids, DownloadState::Completed, None)?;
                return Ok(PackageExtractOutcome::IncompleteVolumes(missing));
            }
            Err(
                err @ (ArchiveError::PathTraversal(_)
                | ArchiveError::Corrupt(_)
                | ArchiveError::Io(_)),
            ) => {
                let msg = err.to_string();
                update_downloads_state(db, &matched_ids, DownloadState::Failed, Some(&msg))?;
                return Err(TransferError::Io(msg));
            }
        }
    }

    Ok(PackageExtractOutcome::Extracted(results))
}
