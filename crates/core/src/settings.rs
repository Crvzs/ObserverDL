//! User settings schema, privacy-preserving defaults, and atomic persistence.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

const DEFAULT_MAX_CONNECTIONS_PER_FILE: u32 = 8;
const DEFAULT_MIN_SPLIT_BYTES: u64 = 1_048_576;

fn default_max_connections_per_file() -> u32 {
    DEFAULT_MAX_CONNECTIONS_PER_FILE
}

fn default_min_split_bytes() -> u64 {
    DEFAULT_MIN_SPLIT_BYTES
}

fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("downloads"))
}

fn default_true() -> bool {
    true
}

/// Application settings persisted as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Maximum concurrent range connections per download task.
    #[serde(default = "default_max_connections_per_file")]
    pub max_connections_per_file: u32,
    /// Minimum byte size required before splitting a download into multiple ranges.
    #[serde(default = "default_min_split_bytes")]
    pub min_split_bytes: u64,
    /// Optional global download bandwidth cap in bytes per second.
    #[serde(default)]
    pub global_speed_limit_bps: Option<u64>,
    /// Default target directory for completed downloads.
    #[serde(default = "default_download_dir")]
    pub default_download_dir: PathBuf,
    /// Whether to automatically check for updates on startup (disabled by default for privacy).
    #[serde(default)]
    pub auto_check_updates: bool,
    /// Whether to watch the system clipboard for URLs (disabled by default for privacy).
    #[serde(default)]
    pub clipboard_watch: bool,
    /// Whether to automatically extract supported archive downloads.
    #[serde(default = "default_true")]
    pub auto_extract_archives: bool,
    /// Whether to remove archive files after successful extraction.
    #[serde(default)]
    pub delete_archives_after_extract: bool,
    /// Whether to route direct HTTP downloads through the configured proxy pool.
    #[serde(default)]
    pub proxy_pool_apply_to_http: bool,
    /// DPAPI-protected Base64 proxy URIs.
    #[serde(default)]
    pub encrypted_proxies: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_connections_per_file: DEFAULT_MAX_CONNECTIONS_PER_FILE,
            min_split_bytes: DEFAULT_MIN_SPLIT_BYTES,
            global_speed_limit_bps: None,
            default_download_dir: default_download_dir(),
            auto_check_updates: false,
            clipboard_watch: false,
            auto_extract_archives: true,
            delete_archives_after_extract: false,
            proxy_pool_apply_to_http: false,
            encrypted_proxies: Vec::new(),
        }
    }
}

impl Settings {
    /// Loads settings from `path`, falling back to defaults with a warning if unreadable or corrupt.
    ///
    /// Never deletes or overwrites a damaged settings file.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let raw = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == ErrorKind::NotFound => return (Self::default(), None),
            Err(err) => {
                return (
                    Self::default(),
                    Some(format!(
                        "Failed to read settings at {}: {err}",
                        path.display()
                    )),
                );
            }
        };

        match serde_json::from_str::<Self>(&raw) {
            Ok(settings) => (settings, None),
            Err(err) => (
                Self::default(),
                Some(format!(
                    "Settings file at {} is invalid JSON and was left untouched: {err}",
                    path.display()
                )),
            ),
        }
    }

    /// Writes settings to a sibling temporary file, flushes to disk, and atomically replaces `path`.
    pub fn save_atomic(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create settings directory {}", parent.display())
                })?;
            }
        }

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings.json");
        let tmp_path = path.with_file_name(format!("{file_name}.tmp"));

        let json =
            serde_json::to_string_pretty(self).context("failed to serialize settings to JSON")?;

        {
            let mut file = File::create(&tmp_path).with_context(|| {
                format!("failed to create temp settings file {}", tmp_path.display())
            })?;
            file.write_all(json.as_bytes()).with_context(|| {
                format!("failed to write temp settings file {}", tmp_path.display())
            })?;
            file.flush()?;
            file.sync_all().with_context(|| {
                format!("failed to sync temp settings file {}", tmp_path.display())
            })?;
        }

        if let Err(err) = replace_file_atomically(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }

        Ok(())
    }
}

fn replace_file_atomically(tmp_path: &Path, dst_path: &Path) -> anyhow::Result<()> {
    match std::fs::rename(tmp_path, dst_path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            {
                if dst_path.exists() {
                    let bak_path = dst_path.with_file_name(format!(
                        "{}.bak",
                        dst_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("settings.json")
                    ));
                    let _ = std::fs::remove_file(&bak_path);
                    std::fs::rename(dst_path, &bak_path).with_context(|| {
                        format!(
                            "failed to replace {} (initial rename error: {rename_err})",
                            dst_path.display()
                        )
                    })?;
                    if let Err(install_err) = std::fs::rename(tmp_path, dst_path) {
                        let _ = std::fs::rename(&bak_path, dst_path);
                        return Err(install_err).with_context(|| {
                            format!("failed to install temp settings to {}", dst_path.display())
                        });
                    }
                    let _ = std::fs::remove_file(&bak_path);
                    return Ok(());
                }
            }
            Err(rename_err).with_context(|| {
                format!(
                    "failed to move {} to {}",
                    tmp_path.display(),
                    dst_path.display()
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_save_atomic_overwrites_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let first = Settings::default();
        first.save_atomic(&path).unwrap();

        let second = Settings {
            max_connections_per_file: 4,
            clipboard_watch: true,
            ..Settings::default()
        };
        second.save_atomic(&path).unwrap();

        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, second);
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn test_partial_json_preserves_custom_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"clipboard_watch": true}"#).unwrap();

        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(loaded.clipboard_watch);
        assert_eq!(loaded.max_connections_per_file, 8);
        assert_eq!(loaded.min_split_bytes, 1_048_576);
        assert!(loaded.auto_extract_archives);
    }
}
