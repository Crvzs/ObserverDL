//! Resolver registry: embedded offline baseline plus verified user-installed bundle override.

use std::path::Path;

use ed25519_dalek::VerifyingKey;
use observerdl_core::sanitize::{resolve_safe_child_path, to_windows_long_path};
use url::Url;

use crate::embedded::{embedded_manifest, embedded_script_source};
use crate::host_http::rewrite_url_with_map;
use crate::manifest::{
    sha256_hex, verify_manifest_bytes, ManifestError, ManifestPolicy, SignedManifest,
};
use crate::sandbox::{LuaSandbox, LuaScript, SandboxConfig, SandboxError};
use crate::types::{ResolverFailure, ResolverFailureKind, ResolverMeta, ResolverOutput};

/// Origin of a loaded resolver script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptSource {
    /// Compiled into the binary for offline baseline operation.
    Embedded,
    /// Loaded from a verified, newer signed user bundle in `resolvers_dir()`.
    Updated,
}

impl ScriptSource {
    /// Stable lowercase label for CLI output.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Updated => "updated",
        }
    }
}

/// A loaded, compiled resolver entry in the registry.
#[derive(Debug, Clone)]
pub struct ResolverEntry {
    /// Resolver metadata declared by the Lua script.
    pub meta: ResolverMeta,
    /// Whether the script came from the embedded baseline or a user update bundle.
    pub source: ScriptSource,
    /// Manifest-relative script path.
    pub path: String,
    /// Hex SHA-256 of the script source bytes.
    pub sha256: String,
    script: LuaScript,
}

impl ResolverEntry {
    /// Returns the compiled script handle.
    pub fn script(&self) -> &LuaScript {
        &self.script
    }
}

/// Errors produced while loading or running resolver entries.
#[derive(Debug, thiserror::Error)]
pub enum ResolverError {
    /// Manifest validation or signature error.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Lua sandbox error.
    #[error(transparent)]
    Sandbox(#[from] SandboxError),
    /// Filesystem error.
    #[error("I/O error: {0}")]
    Io(String),
    /// Embedded baseline failed integrity checks.
    #[error("embedded resolver baseline is invalid: {0}")]
    Embedded(String),
}

/// Registry of loaded hoster resolvers.
#[derive(Debug, Clone)]
pub struct ResolverRegistry {
    entries: Vec<ResolverEntry>,
    bundle_version: String,
    sandbox_config: SandboxConfig,
}

impl ResolverRegistry {
    /// Loads the compile-time embedded baseline using production sandbox defaults.
    pub fn load_embedded() -> Result<Self, ResolverError> {
        Self::load_embedded_with_config(SandboxConfig::default())
    }

    /// Loads the compile-time embedded baseline with a custom sandbox configuration.
    pub fn load_embedded_with_config(config: SandboxConfig) -> Result<Self, ResolverError> {
        let manifest = embedded_manifest().map_err(|err| ResolverError::Embedded(err.to_string()))?;
        let entries = load_embedded_entries(&manifest, &config)?;
        Ok(Self {
            entries,
            bundle_version: manifest.bundle_version,
            sandbox_config: config,
        })
    }

    /// Loads the embedded baseline and applies a newer verified user bundle from `resolvers_dir`.
    pub fn load_with_config(
        resolvers_dir: &Path,
        public_key: &VerifyingKey,
        config: SandboxConfig,
    ) -> Result<Self, ResolverError> {
        Self::load_for_dir(resolvers_dir, Some(public_key), config)
    }

    /// Loads the embedded baseline and, when a verification key is provisioned, applies a newer
    /// verified user bundle from `resolvers_dir`.
    pub fn load_for_dir(
        resolvers_dir: &Path,
        public_key: Option<&VerifyingKey>,
        config: SandboxConfig,
    ) -> Result<Self, ResolverError> {
        let baseline = Self::load_embedded_with_config(config.clone())?;
        if let Some(key) = public_key {
            if let Some(updated) =
                try_load_user_bundle(resolvers_dir, key, &config, &baseline.bundle_version)
            {
                return Ok(updated);
            }
        }
        Ok(baseline)
    }

    /// Active bundle version (embedded baseline or newer verified user bundle).
    pub fn bundle_version(&self) -> &str {
        &self.bundle_version
    }

    /// Loaded resolver entries in manifest order.
    pub fn entries(&self) -> &[ResolverEntry] {
        &self.entries
    }

    /// Active sandbox configuration used for resolver calls.
    pub fn sandbox_config(&self) -> &SandboxConfig {
        &self.sandbox_config
    }

    /// Returns the first resolver entry whose domain list and `can_handle(url)` match `url`.
    pub fn find_for_url(&self, url: &str) -> Option<&ResolverEntry> {
        let host = Url::parse(url).ok()?.host_str()?.to_ascii_lowercase();
        self.entries.iter().find(|entry| {
            let domain_matches = entry.meta.domains.iter().any(|domain| {
                let domain = domain.to_ascii_lowercase();
                host == domain || host.ends_with(&format!(".{domain}"))
            });
            if !domain_matches {
                return false;
            }
            matches!(entry.script.can_handle(url), Ok(true))
        })
    }

    /// Resolves `url` through the matching hoster script, or returns an `Unsupported` failure.
    pub fn resolve(&self, url: &str) -> Result<ResolverOutput, ResolverError> {
        let Some(entry) = self.find_for_url(url) else {
            return Ok(ResolverOutput::Failure(ResolverFailure {
                kind: ResolverFailureKind::Unsupported,
                message: format!("no resolver handles URL: {url}"),
            }));
        };
        let mut output = entry.script.resolve(url)?;
        if !self.sandbox_config.host_rewrites.is_empty() {
            if let ResolverOutput::Items(items) = &mut output {
                for item in items {
                    item.url = rewrite_url_with_map(&item.url, &self.sandbox_config.host_rewrites);
                }
            }
        }
        Ok(output)
    }
}

fn load_embedded_entries(
    manifest: &SignedManifest,
    config: &SandboxConfig,
) -> Result<Vec<ResolverEntry>, ResolverError> {
    if manifest.bundle_version.trim().is_empty() {
        return Err(ResolverError::Embedded("missing bundle version".into()));
    }
    let sandbox = LuaSandbox::new(config.clone());
    let mut entries = Vec::with_capacity(manifest.scripts.len());
    for script_entry in &manifest.scripts {
        let source = embedded_script_source(&script_entry.path).ok_or_else(|| {
            ResolverError::Embedded(format!(
                "embedded script '{}' is missing for manifest entry '{}'",
                script_entry.path, script_entry.id
            ))
        })?;
        let actual_hash = sha256_hex(source.as_bytes());
        if !actual_hash.eq_ignore_ascii_case(&script_entry.sha256) {
            return Err(ResolverError::Embedded(format!(
                "embedded script '{}' sha256 mismatch (manifest {}, actual {})",
                script_entry.path, script_entry.sha256, actual_hash
            )));
        }
        let script = sandbox.load_script(source)?;
        let meta = script.meta()?;
        if meta.id != script_entry.id {
            return Err(ResolverError::Embedded(format!(
                "embedded script '{}' meta.id '{}' does not match manifest id '{}'",
                script_entry.path, meta.id, script_entry.id
            )));
        }
        entries.push(ResolverEntry {
            meta,
            source: ScriptSource::Embedded,
            path: script_entry.path.clone(),
            sha256: actual_hash,
            script,
        });
    }
    Ok(entries)
}

fn try_load_user_bundle(
    resolvers_dir: &Path,
    public_key: &VerifyingKey,
    config: &SandboxConfig,
    embedded_version: &str,
) -> Option<ResolverRegistry> {
    let manifest_path = to_windows_long_path(&resolvers_dir.join("manifest.json"));
    let sig_path = to_windows_long_path(&resolvers_dir.join("manifest.json.sig"));
    let manifest_bytes = std::fs::read(&manifest_path).ok()?;
    let sig_bytes = std::fs::read(&sig_path).ok()?;
    verify_manifest_bytes(public_key, &manifest_bytes, &sig_bytes).ok()?;
    let manifest_raw = std::str::from_utf8(&manifest_bytes).ok()?;
    let policy = ManifestPolicy {
        allow_loopback_http: config.allow_loopback_http,
    };
    let manifest = SignedManifest::from_json_str(manifest_raw, policy).ok()?;

    let embedded_semver = semver::Version::parse(embedded_version).ok()?;
    let user_semver = semver::Version::parse(&manifest.bundle_version).ok()?;
    if user_semver <= embedded_semver {
        return None;
    }

    let sandbox = LuaSandbox::new(config.clone());
    let mut entries = Vec::with_capacity(manifest.scripts.len());
    for script_entry in &manifest.scripts {
        let safe_path = resolve_safe_child_path(resolvers_dir, &script_entry.path).ok()?;
        let source = std::fs::read_to_string(to_windows_long_path(&safe_path)).ok()?;
        let actual_hash = sha256_hex(source.as_bytes());
        if !actual_hash.eq_ignore_ascii_case(&script_entry.sha256) {
            return None;
        }
        let script = sandbox.load_script(&source).ok()?;
        let meta = script.meta().ok()?;
        if meta.id != script_entry.id {
            return None;
        }
        entries.push(ResolverEntry {
            meta,
            source: ScriptSource::Updated,
            path: script_entry.path.clone(),
            sha256: actual_hash,
            script,
        });
    }

    if entries.is_empty() {
        return None;
    }

    Some(ResolverRegistry {
        entries,
        bundle_version: manifest.bundle_version,
        sandbox_config: config.clone(),
    })
}
