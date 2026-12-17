//! Ed25519-signed resolver bundle updater with safe tar.gz staging and atomic swap.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::VerifyingKey;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures_util::StreamExt;
use observerdl_core::branding;
use observerdl_core::sanitize::{resolve_safe_child_path, to_windows_long_path};
use reqwest::header::LOCATION;
use url::Url;

use crate::manifest::{
    is_known_insecure_public_key, sha256_hex, validate_script_path, validate_tool_url,
    verify_manifest_bytes, ManifestError, ManifestPolicy, ScriptEntry, SignedManifest,
};
use crate::sandbox::{LuaSandbox, SandboxConfig};

/// Default GitHub Releases base URL for latest signed resolver bundle assets.
pub const DEFAULT_BUNDLE_BASE_URL: &str =
    "https://github.com/Crvzs/ObserverDL/releases/latest/download";

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 8 * 1024;
const MAX_TARBALL_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECOMPRESSED_TAR_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 256;
const MAX_SCRIPT_BYTES: usize = 512 * 1024;
const MAX_REDIRECTS: usize = 5;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Configuration for [`BundleUpdater`].
#[derive(Debug, Clone)]
pub struct BundleUpdaterConfig {
    /// Base URL hosting `manifest.json`, `manifest.json.sig`, and `resolvers-bundle.tar.gz`.
    pub base_url: String,
    /// Ed25519 public key used to verify the detached manifest signature.
    pub public_key: VerifyingKey,
    /// Test-only opt-in allowing plain `http://` loopback URLs.
    pub allow_loopback_http: bool,
}

impl BundleUpdaterConfig {
    /// Builds a production config (HTTPS-only) using the compiled-in release public key.
    pub fn production(base_url: impl Into<String>) -> Result<Self, ManifestError> {
        Ok(Self {
            base_url: base_url.into(),
            public_key: crate::manifest::compiled_public_key()?,
            allow_loopback_http: false,
        })
    }

    /// Builds a test config allowing loopback `http://` mock servers.
    pub fn loopback_test(base_url: impl Into<String>, public_key: VerifyingKey) -> Self {
        Self {
            base_url: base_url.into(),
            public_key,
            allow_loopback_http: true,
        }
    }

    fn policy(&self) -> ManifestPolicy {
        ManifestPolicy {
            allow_loopback_http: self.allow_loopback_http,
        }
    }
}

/// Verified manifest plus raw signed bytes and detached signature bytes.
#[derive(Debug, Clone)]
pub struct VerifiedManifest {
    /// Parsed and validated manifest.
    pub manifest: SignedManifest,
    /// Exact raw bytes covered by the Ed25519 signature.
    pub manifest_bytes: Vec<u8>,
    /// Detached signature bytes as fetched from `manifest.json.sig`.
    pub signature_bytes: Vec<u8>,
}

/// Result of a manual or opt-in resolver bundle update check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Remote bundle is not newer than the active version; nothing was installed.
    UpToDate { version: String },
    /// Newer verified bundle was installed into `resolvers_dir()`.
    Installed { version: String, scripts: Vec<String> },
}

/// Errors produced by the signed bundle updater.
#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    /// URL or base URL failed policy validation.
    #[error("invalid bundle URL: {0}")]
    Url(String),
    /// Network or transport failure.
    #[error("network error: {0}")]
    Network(String),
    /// Non-success HTTP status.
    #[error("HTTP {status} while fetching {url}")]
    Http { status: u16, url: String },
    /// Response body exceeded the configured cap.
    #[error("response body from {url} exceeds {cap} byte cap")]
    ResponseTooLarge { url: String, cap: usize },
    /// Redirect limit exceeded while fetching an asset.
    #[error("redirect limit exceeded while fetching {url}")]
    RedirectLimit { url: String },
    /// Manifest schema, validation, or signature error.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Bundle archive contained an unsafe or unexpected entry.
    #[error("unsafe bundle archive: {0}")]
    UnsafeArchive(String),
    /// Extracted script SHA-256 did not match the signed manifest.
    #[error("bundle checksum mismatch for script '{0}'")]
    ChecksumMismatch(String),
    /// Bundle archive omitted a script declared in the signed manifest.
    #[error("bundle archive is missing script '{0}'")]
    MissingScript(String),
    /// Extracted Lua script failed sandbox validation or declared a mismatched `meta.id`.
    #[error("invalid resolver script in bundle: {0}")]
    InvalidScript(String),
    /// Version string was not valid semver.
    #[error("invalid bundle version: {0}")]
    Version(String),
    /// Filesystem failure while staging/installing the bundle.
    #[error("I/O error: {0}")]
    Io(String),
}

/// Verifies and installs signed resolver bundles fetched over HTTP(S).
#[derive(Debug, Clone)]
pub struct BundleUpdater {
    config: BundleUpdaterConfig,
    client: reqwest::Client,
}

impl BundleUpdater {
    /// Creates a new updater after validating the base URL scheme and signing key.
    pub fn new(config: BundleUpdaterConfig) -> Result<Self, BundleError> {
        if is_known_insecure_public_key(&config.public_key) {
            return Err(BundleError::Manifest(ManifestError::InsecurePublicKey));
        }
        let base = config.base_url.trim_end_matches('/').to_string();
        validate_tool_url(&base, config.policy()).map_err(BundleError::Url)?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(branding::DEFAULT_USER_AGENT)
            .build()
            .map_err(|err| BundleError::Network(err.to_string()))?;
        Ok(Self {
            config: BundleUpdaterConfig { base_url: base, ..config },
            client,
        })
    }

    /// Fetches `manifest.json` + `manifest.json.sig`, verifies Ed25519 and validates schema.
    pub async fn fetch_verified_manifest(&self) -> Result<VerifiedManifest, BundleError> {
        let manifest_bytes = self.fetch_asset("manifest.json", MAX_MANIFEST_BYTES).await?;
        let signature_bytes = self
            .fetch_asset("manifest.json.sig", MAX_SIGNATURE_BYTES)
            .await?;
        verify_manifest_bytes(
            &self.config.public_key,
            &manifest_bytes,
            &signature_bytes,
        )?;
        let manifest_text = std::str::from_utf8(&manifest_bytes)
            .map_err(|err| ManifestError::Invalid(format!("manifest is not UTF-8: {err}")))?;
        let manifest = SignedManifest::from_json_str(manifest_text, self.config.policy())?;
        Ok(VerifiedManifest {
            manifest,
            manifest_bytes,
            signature_bytes,
        })
    }

    /// Checks the remote bundle and atomically installs it into `resolvers_dir` when newer.
    pub async fn update_into(
        &self,
        resolvers_dir: &Path,
        current_version: &str,
    ) -> Result<UpdateOutcome, BundleError> {
        let current = semver::Version::parse(current_version)
            .map_err(|err| BundleError::Version(format!("{current_version}: {err}")))?;
        let verified = self.fetch_verified_manifest().await?;
        let remote = semver::Version::parse(&verified.manifest.bundle_version).map_err(|err| {
            BundleError::Version(format!(
                "{}: {err}",
                verified.manifest.bundle_version
            ))
        })?;
        if remote <= current {
            return Ok(UpdateOutcome::UpToDate {
                version: current_version.to_string(),
            });
        }
        let tarball = self
            .fetch_asset("resolvers-bundle.tar.gz", MAX_TARBALL_BYTES)
            .await?;
        let scripts = install_verified_bundle(resolvers_dir, &verified, &tarball)?;
        Ok(UpdateOutcome::Installed {
            version: verified.manifest.bundle_version.clone(),
            scripts,
        })
    }

    async fn fetch_asset(&self, relative: &str, cap: usize) -> Result<Vec<u8>, BundleError> {
        let mut url = format!(
            "{}/{}",
            self.config.base_url,
            relative.trim_start_matches('/')
        );
        for hop in 0..=MAX_REDIRECTS {
            validate_tool_url(&url, self.config.policy()).map_err(BundleError::Url)?;
            let response = self
                .client
                .get(&url)
                .send()
                .await
                .map_err(|err| BundleError::Network(err.to_string()))?;
            let status = response.status();
            if status.is_redirection() {
                if hop >= MAX_REDIRECTS {
                    return Err(BundleError::RedirectLimit { url });
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        BundleError::Http {
                            status: status.as_u16(),
                            url: url.clone(),
                        }
                    })?;
                let base = Url::parse(&url).map_err(|err| BundleError::Url(err.to_string()))?;
                let next = base
                    .join(location)
                    .map_err(|err| BundleError::Url(format!("invalid redirect: {err}")))?;
                url = next.to_string();
                continue;
            }
            if !status.is_success() {
                return Err(BundleError::Http {
                    status: status.as_u16(),
                    url,
                });
            }
            if let Some(len) = response.content_length() {
                if len > cap as u64 {
                    return Err(BundleError::ResponseTooLarge { url, cap });
                }
            }
            let mut out = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|err| BundleError::Network(err.to_string()))?;
                if out.len().saturating_add(chunk.len()) > cap {
                    return Err(BundleError::ResponseTooLarge { url, cap });
                }
                out.extend_from_slice(&chunk);
            }
            return Ok(out);
        }
        Err(BundleError::RedirectLimit { url })
    }
}

/// Extracts and validates script contents from a `.tar.gz` bundle entirely in memory.
///
/// Rejects non-regular entries, path traversal/absolute paths, unexpected entries,
/// oversized files, duplicate entries, missing manifest scripts, and SHA-256 mismatches.
pub fn extract_bundle_scripts(
    manifest: &SignedManifest,
    tarball: &[u8],
) -> Result<BTreeMap<String, Vec<u8>>, BundleError> {
    let expected: BTreeMap<&str, &ScriptEntry> = manifest
        .scripts
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();

    let decoder = LimitedReader::new(
        GzDecoder::new(Cursor::new(tarball)),
        MAX_DECOMPRESSED_TAR_BYTES,
    );
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| BundleError::UnsafeArchive(format!("failed to read tar archive: {err}")))?;

    let mut extracted: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut entry_count: usize = 0;
    for entry_result in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(BundleError::UnsafeArchive(format!(
                "archive exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})"
            )));
        }
        let mut entry = entry_result
            .map_err(|err| BundleError::UnsafeArchive(format!("invalid tar entry: {err}")))?;
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() {
            return Err(BundleError::UnsafeArchive(format!(
                "archive contains non-regular entry (type {:?})",
                entry_type
            )));
        }

        let path_buf = entry
            .path()
            .map_err(|err| BundleError::UnsafeArchive(format!("invalid archive path: {err}")))?
            .into_owned();
        let path_str = path_buf.to_str().ok_or_else(|| {
            BundleError::UnsafeArchive("archive entry path is not valid UTF-8".to_string())
        })?;
        validate_script_path(path_str).map_err(|err| {
            BundleError::UnsafeArchive(format!("unsafe archive entry '{path_str}': {err}"))
        })?;

        let Some(expected_entry) = expected.get(path_str) else {
            return Err(BundleError::UnsafeArchive(format!(
                "unexpected archive entry '{path_str}'"
            )));
        };
        if extracted.contains_key(path_str) {
            return Err(BundleError::UnsafeArchive(format!(
                "duplicate archive entry '{path_str}'"
            )));
        }

        let mut content = Vec::new();
        let mut limited = (&mut entry).take(MAX_SCRIPT_BYTES as u64 + 1);
        limited
            .read_to_end(&mut content)
            .map_err(|err| BundleError::UnsafeArchive(format!("failed to read '{path_str}': {err}")))?;
        if content.len() > MAX_SCRIPT_BYTES {
            return Err(BundleError::UnsafeArchive(format!(
                "archive entry '{path_str}' exceeds {MAX_SCRIPT_BYTES} byte cap"
            )));
        }
        let actual = sha256_hex(&content);
        if !actual.eq_ignore_ascii_case(&expected_entry.sha256) {
            return Err(BundleError::ChecksumMismatch(path_str.to_string()));
        }
        extracted.insert(path_str.to_string(), content);
    }

    for entry in &manifest.scripts {
        if !extracted.contains_key(&entry.path) {
            return Err(BundleError::MissingScript(entry.path.clone()));
        }
    }
    Ok(extracted)
}

/// Extracts a verified bundle to a sibling staging directory and atomically swaps it in.
pub fn install_verified_bundle(
    resolvers_dir: &Path,
    verified: &VerifiedManifest,
    tarball: &[u8],
) -> Result<Vec<String>, BundleError> {
    // Validate the entire archive, checksums, and Lua script compilation BEFORE touching disk.
    let scripts = extract_bundle_scripts(&verified.manifest, tarball)?;
    validate_bundle_scripts(&verified.manifest, &scripts)?;

    let parent = resolvers_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(to_windows_long_path(parent))
        .map_err(|err| BundleError::Io(format!("create {}: {err}", parent.display())))?;

    let suffix = unique_suffix();
    let staging = parent.join(format!(".resolvers-staging-{suffix}"));
    let staging_fs = to_windows_long_path(&staging);
    let install_result = (|| -> Result<(), BundleError> {
        std::fs::create_dir_all(&staging_fs).map_err(|err| {
            BundleError::Io(format!("create staging {}: {err}", staging.display()))
        })?;
        std::fs::write(
            to_windows_long_path(&staging.join("manifest.json")),
            &verified.manifest_bytes,
        )
        .map_err(|err| BundleError::Io(format!("write manifest.json: {err}")))?;
        std::fs::write(
            to_windows_long_path(&staging.join("manifest.json.sig")),
            &verified.signature_bytes,
        )
        .map_err(|err| BundleError::Io(format!("write manifest.json.sig: {err}")))?;

        for entry in &verified.manifest.scripts {
            let content = scripts
                .get(&entry.path)
                .ok_or_else(|| BundleError::MissingScript(entry.path.clone()))?;
            let dest = resolve_safe_child_path(&staging, &entry.path).map_err(|err| {
                BundleError::UnsafeArchive(format!("unsafe script path '{}': {err}", entry.path))
            })?;
            if let Some(dir) = dest.parent() {
                std::fs::create_dir_all(to_windows_long_path(dir))
                    .map_err(|err| BundleError::Io(format!("create {}: {err}", dir.display())))?;
            }
            std::fs::write(to_windows_long_path(&dest), content)
                .map_err(|err| BundleError::Io(format!("write {}: {err}", dest.display())))?;
        }

        atomic_swap_dir(&staging, resolvers_dir, parent, suffix)?;
        Ok(())
    })();

    if install_result.is_err() {
        let _ = std::fs::remove_dir_all(&staging_fs);
    }
    install_result?;
    Ok(verified
        .manifest
        .scripts
        .iter()
        .map(|entry| entry.id.clone())
        .collect())
}

fn validate_bundle_scripts(
    manifest: &SignedManifest,
    scripts: &BTreeMap<String, Vec<u8>>,
) -> Result<(), BundleError> {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    for entry in &manifest.scripts {
        let bytes = scripts
            .get(&entry.path)
            .ok_or_else(|| BundleError::MissingScript(entry.path.clone()))?;
        let source = std::str::from_utf8(bytes).map_err(|err| {
            BundleError::InvalidScript(format!("'{}' is not valid UTF-8: {err}", entry.path))
        })?;
        let script = sandbox.load_script(source).map_err(|err| {
            BundleError::InvalidScript(format!("'{}' failed to load: {err}", entry.path))
        })?;
        let meta = script.meta().map_err(|err| {
            BundleError::InvalidScript(format!("'{}' has invalid metadata: {err}", entry.path))
        })?;
        if meta.id != entry.id {
            return Err(BundleError::InvalidScript(format!(
                "'{}' declares meta.id='{}' but manifest expects '{}'",
                entry.path, meta.id, entry.id
            )));
        }
    }
    Ok(())
}

struct LimitedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R> LimitedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
        }
    }
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let max_to_read = (self.remaining.saturating_add(1)).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..max_to_read])?;
        if n as u64 > self.remaining {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("decompressed bundle exceeds {MAX_DECOMPRESSED_TAR_BYTES} byte cap"),
            ));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn atomic_swap_dir(
    staging: &Path,
    target: &Path,
    parent: &Path,
    suffix: u64,
) -> Result<(), BundleError> {
    let staging_fs = to_windows_long_path(staging);
    let target_fs = to_windows_long_path(target);
    if target_fs.exists() {
        let backup = parent.join(format!(".resolvers-backup-{suffix}"));
        let backup_fs = to_windows_long_path(&backup);
        std::fs::rename(&target_fs, &backup_fs).map_err(|err| {
            BundleError::Io(format!(
                "failed to move existing {} aside: {err}",
                target.display()
            ))
        })?;
        match std::fs::rename(&staging_fs, &target_fs) {
            Ok(()) => {
                let _ = std::fs::remove_dir_all(&backup_fs);
                Ok(())
            }
            Err(err) => {
                let _ = std::fs::rename(&backup_fs, &target_fs);
                Err(BundleError::Io(format!(
                    "failed to install staging bundle to {}: {err}",
                    target.display()
                )))
            }
        }
    } else {
        std::fs::rename(&staging_fs, &target_fs).map_err(|err| {
            BundleError::Io(format!(
                "failed to move staging bundle to {}: {err}",
                target.display()
            ))
        })
    }
}

fn unique_suffix() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    (u64::from(std::process::id()) << 32) ^ (nanos & 0xffff_ffff) ^ counter
}

/// Builds a deterministic `.tar.gz` bundle containing the given script files at archive root.
pub fn build_bundle_tarball(scripts: &[(String, Vec<u8>)]) -> Result<Vec<u8>, BundleError> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut gz);
        for (path, content) in scripts {
            validate_script_path(path)
                .map_err(|err| BundleError::UnsafeArchive(format!("invalid path '{path}': {err}")))?;
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder
                .append_data(&mut header, path, content.as_slice())
                .map_err(|err| BundleError::Io(format!("failed to append '{path}': {err}")))?;
        }
        builder
            .finish()
            .map_err(|err| BundleError::Io(format!("failed to finish tar: {err}")))?;
    }
    gz.finish()
        .map_err(|err| BundleError::Io(format!("failed to finish gzip: {err}")))
}

/// Returns the conventional resolver directory child path helper for tests and callers.
pub fn resolve_resolver_child(base: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    resolve_safe_child_path(base, relative)
}
