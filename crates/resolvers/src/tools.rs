//! On-demand checksum-verified manager for `yt-dlp` and LGPL `ffmpeg`.

use std::ffi::OsString;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use observerdl_core::branding;
use observerdl_core::sanitize::{sanitize_filename, to_windows_long_path};
use reqwest::header::LOCATION;
use sha2::{Digest, Sha256};
use url::Url;

use crate::manifest::{
    is_lgpl_license, validate_tool_url, ManifestPolicy, SignedManifest, ToolEntry, EMPTY_SHA256_HEX,
};

const MAX_REDIRECTS: usize = 5;

static TOOL_STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// External media helper tool managed by [`MediaToolManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    /// `yt-dlp.exe` video/audio extractor.
    YtDlp,
    /// LGPL-only `ffmpeg.exe` muxer/remuxer.
    Ffmpeg,
}

impl ToolKind {
    /// Manifest field name for this tool.
    pub fn manifest_key(&self) -> &'static str {
        match self {
            Self::YtDlp => "yt_dlp",
            Self::Ffmpeg => "ffmpeg_lgpl",
        }
    }

    /// Short human-readable label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "ffmpeg",
        }
    }

    /// Executable filename inside the tools directory or on `PATH`.
    pub fn binary_name(&self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp.exe",
            Self::Ffmpeg => "ffmpeg.exe",
        }
    }

    /// Alternate extensionless binary name used on non-Windows platforms.
    #[cfg(not(windows))]
    fn unix_binary_name(&self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "ffmpeg",
        }
    }

    /// Returns the pinned manifest entry for this tool, if present.
    pub fn entry<'a>(&self, manifest: &'a SignedManifest) -> Option<&'a ToolEntry> {
        match self {
            Self::YtDlp => manifest.yt_dlp.as_ref(),
            Self::Ffmpeg => manifest.ffmpeg_lgpl.as_ref(),
        }
    }
}

/// Where a resolved media tool binary was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOrigin {
    /// Found on the process/test `PATH`.
    Path,
    /// Found in ObserverDL's managed tools directory.
    ToolsDir,
}

impl ToolOrigin {
    /// Stable lowercase label for CLI output.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::ToolsDir => "tools_dir",
        }
    }
}

/// A resolved media tool binary and its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    pub kind: ToolKind,
    pub path: PathBuf,
    pub origin: ToolOrigin,
}

/// Options controlling a verified tool installation.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// Test-only opt-in allowing plain `http://` loopback URLs.
    pub allow_loopback_http: bool,
    /// Maximum artifact download size in bytes.
    pub max_bytes: usize,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            allow_loopback_http: false,
            max_bytes: 512 * 1024 * 1024,
        }
    }
}

/// Report returned after a successful verified tool install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub kind: ToolKind,
    pub path: PathBuf,
    pub version: String,
    pub license: String,
    pub downloaded_bytes: usize,
}

/// Errors produced while resolving or installing media tools.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    /// Manifest does not contain an entry for the requested tool.
    #[error("manifest does not contain an entry for {0}")]
    MissingEntry(&'static str),
    /// Manifest entry failed structural validation.
    #[error("invalid manifest entry: {0}")]
    InvalidEntry(String),
    /// URL rejected by HTTPS/loopback policy.
    #[error("invalid tool URL: {0}")]
    InvalidUrl(String),
    /// `ffmpeg` entry is not an LGPL build.
    #[error("ffmpeg build rejected: license '{0}' is not LGPL")]
    NonLgplFfmpeg(String),
    /// Transport/DNS/TLS failure.
    #[error("network error: {0}")]
    Network(String),
    /// Non-success HTTP response.
    #[error("HTTP {status} while fetching {url}")]
    Http { status: u16, url: String },
    /// Redirect limit exceeded.
    #[error("redirect limit exceeded while fetching {url}")]
    RedirectLimit { url: String },
    /// Download exceeded configured byte cap.
    #[error("download from {url} exceeds {cap} byte cap")]
    TooLarge { url: String, cap: usize },
    /// SHA-256 mismatch between downloaded bytes and signed manifest.
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    /// Archive was malformed or did not contain the expected executable.
    #[error("invalid tool archive: {0}")]
    UnsafeArchive(String),
    /// Filesystem failure.
    #[error("I/O error: {0}")]
    Io(String),
}

/// Resolves and installs `yt-dlp` and LGPL `ffmpeg` binaries.
#[derive(Debug, Clone)]
pub struct MediaToolManager {
    tools_dir: PathBuf,
    path_env: Option<OsString>,
}

impl MediaToolManager {
    /// Creates a manager using the current process `PATH` and the given tools directory.
    pub fn new(tools_dir: impl Into<PathBuf>) -> Self {
        Self {
            tools_dir: tools_dir.into(),
            path_env: std::env::var_os("PATH"),
        }
    }

    /// Creates a manager with an injected `PATH` environment value (for deterministic tests).
    pub fn with_path_env(tools_dir: impl Into<PathBuf>, path_env: Option<OsString>) -> Self {
        Self {
            tools_dir: tools_dir.into(),
            path_env,
        }
    }

    /// Managed tools directory.
    pub fn tools_dir(&self) -> &Path {
        &self.tools_dir
    }

    /// Resolves the `yt-dlp` executable (PATH first, then tools directory).
    pub fn resolve_yt_dlp(&self) -> Option<ResolvedTool> {
        self.resolve(ToolKind::YtDlp)
    }

    /// Resolves the `ffmpeg` executable (PATH first, then tools directory).
    pub fn resolve_ffmpeg(&self) -> Option<ResolvedTool> {
        self.resolve(ToolKind::Ffmpeg)
    }

    /// Resolves a tool executable, preferring `PATH` over the managed tools directory.
    pub fn resolve(&self, kind: ToolKind) -> Option<ResolvedTool> {
        if let Some(path_env) = &self.path_env {
            for dir in std::env::split_paths(path_env) {
                if dir.as_os_str().is_empty() {
                    continue;
                }
                if let Some(found) = find_binary_in_dir(&dir, kind) {
                    return Some(ResolvedTool {
                        kind,
                        path: found,
                        origin: ToolOrigin::Path,
                    });
                }
            }
        }
        if let Some(found) = find_binary_in_dir(&self.tools_dir, kind) {
            return Some(ResolvedTool {
                kind,
                path: found,
                origin: ToolOrigin::ToolsDir,
            });
        }
        None
    }

    /// Downloads, verifies, and atomically installs a tool pinned in the signed manifest.
    pub async fn install_from_manifest(
        &self,
        manifest: &SignedManifest,
        kind: ToolKind,
        options: InstallOptions,
    ) -> Result<InstallReport, ToolError> {
        let entry = kind
            .entry(manifest)
            .ok_or(ToolError::MissingEntry(kind.manifest_key()))?;
        let policy = ManifestPolicy {
            allow_loopback_http: options.allow_loopback_http,
        };
        if entry.version.trim().is_empty() {
            return Err(ToolError::InvalidEntry(format!(
                "{}.version is empty",
                kind.manifest_key()
            )));
        }
        if entry.sha256.len() != 64 || !entry.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ToolError::InvalidEntry(format!(
                "{}.sha256 must be 64 hex characters",
                kind.manifest_key()
            )));
        }
        if entry.sha256.trim().eq_ignore_ascii_case(EMPTY_SHA256_HEX) {
            return Err(ToolError::InvalidEntry(format!(
                "{}.sha256 is an unprovisioned empty-file placeholder; update the signed manifest before installing",
                kind.manifest_key()
            )));
        }
        validate_tool_url(&entry.url, policy).map_err(ToolError::InvalidUrl)?;
        if kind == ToolKind::Ffmpeg && !is_lgpl_license(&entry.license) {
            return Err(ToolError::NonLgplFfmpeg(entry.license.clone()));
        }

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(branding::DEFAULT_USER_AGENT)
            .build()
            .map_err(|err| ToolError::Network(err.to_string()))?;

        let bytes = fetch_bounded(
            &client,
            &entry.url,
            policy,
            options.max_bytes,
        )
        .await?;
        let downloaded_bytes = bytes.len();

        let actual = hex::encode(Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(entry.sha256.trim()) {
            return Err(ToolError::ChecksumMismatch {
                expected: entry.sha256.trim().to_ascii_lowercase(),
                actual,
            });
        }

        let executable_bytes = match kind {
            ToolKind::YtDlp => bytes,
            ToolKind::Ffmpeg => extract_ffmpeg_bytes(&bytes, options.max_bytes)?,
        };

        std::fs::create_dir_all(to_windows_long_path(&self.tools_dir)).map_err(|err| {
            ToolError::Io(format!(
                "failed to create tools directory {}: {err}",
                self.tools_dir.display()
            ))
        })?;
        let destination = self.tools_dir.join(kind.binary_name());
        write_atomic(&self.tools_dir, &destination, &executable_bytes)?;

        Ok(InstallReport {
            kind,
            path: destination,
            version: entry.version.clone(),
            license: entry.license.clone(),
            downloaded_bytes,
        })
    }
}

fn find_binary_in_dir(dir: &Path, kind: ToolKind) -> Option<PathBuf> {
    let primary = dir.join(kind.binary_name());
    if to_windows_long_path(&primary).is_file() {
        return Some(primary);
    }
    #[cfg(not(windows))]
    {
        let alt = dir.join(kind.unix_binary_name());
        if to_windows_long_path(&alt).is_file() {
            return Some(alt);
        }
    }
    None
}

fn extract_ffmpeg_bytes(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, ToolError> {
    // Raw executables start with "MZ" on Windows; zip archives start with "PK\x03\x04".
    if !bytes.starts_with(b"PK\x03\x04") {
        if bytes.len() > max_bytes {
            return Err(ToolError::TooLarge {
                url: "<ffmpeg artifact>".to_string(),
                cap: max_bytes,
            });
        }
        return Ok(bytes.to_vec());
    }

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| ToolError::UnsafeArchive(format!("invalid zip archive: {err}")))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| ToolError::UnsafeArchive(format!("failed to read zip entry: {err}")))?;
        if !entry.is_file() || entry.is_symlink() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|err| ToolError::UnsafeArchive(format!("invalid zip entry name: {err}")))?
            .replace('\\', "/");
        let basename = name.rsplit('/').next().unwrap_or("");
        if basename.eq_ignore_ascii_case("ffmpeg.exe") || basename.eq_ignore_ascii_case("ffmpeg") {
            if entry.size() > max_bytes as u64 {
                return Err(ToolError::UnsafeArchive(
                    "ffmpeg.exe entry exceeds size cap".to_string(),
                ));
            }
            let mut content = Vec::new();
            let mut limited = (&mut entry).take(max_bytes as u64 + 1);
            limited
                .read_to_end(&mut content)
                .map_err(|err| ToolError::UnsafeArchive(format!("failed to extract ffmpeg.exe: {err}")))?;
            if content.len() > max_bytes {
                return Err(ToolError::UnsafeArchive(
                    "ffmpeg.exe entry exceeds size cap".to_string(),
                ));
            }
            return Ok(content);
        }
    }
    Err(ToolError::UnsafeArchive(
        "archive does not contain ffmpeg.exe".to_string(),
    ))
}

fn write_atomic(dir: &Path, destination: &Path, bytes: &[u8]) -> Result<(), ToolError> {
    let suffix = unique_suffix();
    let leaf = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| sanitize_filename("tool.exe"));
    let staging = dir.join(format!(".{leaf}.staging-{suffix}"));
    let staging_fs = to_windows_long_path(&staging);
    let dest_fs = to_windows_long_path(destination);
    std::fs::write(&staging_fs, bytes)
        .map_err(|err| ToolError::Io(format!("failed to write {}: {err}", staging.display())))?;

    let result = if dest_fs.exists() {
        let backup = dir.join(format!(".{leaf}.backup-{suffix}"));
        let backup_fs = to_windows_long_path(&backup);
        match std::fs::rename(&dest_fs, &backup_fs) {
            Ok(()) => match std::fs::rename(&staging_fs, &dest_fs) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&backup_fs);
                    Ok(())
                }
                Err(err) => {
                    let _ = std::fs::rename(&backup_fs, &dest_fs);
                    Err(ToolError::Io(format!(
                        "failed to replace {}: {err}",
                        destination.display()
                    )))
                }
            },
            Err(err) => Err(ToolError::Io(format!(
                "failed to move existing {} aside: {err}",
                destination.display()
            ))),
        }
    } else {
        std::fs::rename(&staging_fs, &dest_fs).map_err(|err| {
            ToolError::Io(format!(
                "failed to move {} to {}: {err}",
                staging.display(),
                destination.display()
            ))
        })
    };

    if result.is_err() {
        let _ = std::fs::remove_file(&staging_fs);
    }
    result
}

fn unique_suffix() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = TOOL_STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    (u64::from(std::process::id()) << 32) ^ (nanos & 0xffff_ffff) ^ counter
}

async fn fetch_bounded(
    client: &reqwest::Client,
    url: &str,
    policy: ManifestPolicy,
    cap: usize,
) -> Result<Vec<u8>, ToolError> {
    let mut current = url.to_string();
    for hop in 0..=MAX_REDIRECTS {
        validate_tool_url(&current, policy).map_err(ToolError::InvalidUrl)?;
        let response = client
            .get(&current)
            .send()
            .await
            .map_err(|err| ToolError::Network(err.to_string()))?;
        let status = response.status();
        if status.is_redirection() {
            if hop >= MAX_REDIRECTS {
                return Err(ToolError::RedirectLimit { url: current });
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| ToolError::Http {
                    status: status.as_u16(),
                    url: current.clone(),
                })?;
            let base = Url::parse(&current).map_err(|err| ToolError::InvalidUrl(err.to_string()))?;
            let next = base
                .join(location)
                .map_err(|err| ToolError::InvalidUrl(format!("invalid redirect: {err}")))?;
            current = next.to_string();
            continue;
        }
        if !status.is_success() {
            return Err(ToolError::Http {
                status: status.as_u16(),
                url: current,
            });
        }
        if let Some(len) = response.content_length() {
            if len > cap as u64 {
                return Err(ToolError::TooLarge {
                    url: current,
                    cap,
                });
            }
        }
        let mut out = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| ToolError::Network(err.to_string()))?;
            if out.len().saturating_add(chunk.len()) > cap {
                return Err(ToolError::TooLarge {
                    url: current,
                    cap,
                });
            }
            out.extend_from_slice(&chunk);
        }
        return Ok(out);
    }
    Err(ToolError::RedirectLimit { url: url.to_string() })
}
