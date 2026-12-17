//! Signed resolver bundle manifest schema, validation, and Ed25519 signatures.

use std::path::Path;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use observerdl_core::sanitize::resolve_safe_child_path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::host_http::{is_loopback_url, validate_url_scheme};

/// Compiled-in Ed25519 public key (hex) used to verify signed resolver bundles.
///
/// Release builds verify updates strictly against this key. Tests and the CLI
/// helper may pass an explicit key override instead.
pub const EMBEDDED_PUBLIC_KEY_HEX: &str =
    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

/// Manifest schema shared by the embedded baseline and signed GitHub Releases bundles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedManifest {
    /// Semantic bundle version used to decide whether a user bundle overrides the baseline.
    pub bundle_version: String,
    /// First-party Lua resolver script entries and expected SHA-256 checksums.
    pub scripts: Vec<ScriptEntry>,
    /// Pinned on-demand `yt-dlp.exe` release metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yt_dlp: Option<ToolEntry>,
    /// Pinned LGPL-only `ffmpeg` release metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffmpeg_lgpl: Option<ToolEntry>,
}

/// Single Lua resolver script entry inside a bundle manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptEntry {
    /// Stable resolver identifier (matches Lua `meta.id`).
    pub id: String,
    /// Relative path inside the bundle (`mediafire.lua`).
    pub path: String,
    /// Optional script version metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Expected lowercase/uppercase hex SHA-256 of the script bytes.
    pub sha256: String,
}

/// Tool release entry pinned in the signed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEntry {
    /// Pinned tool version/tag.
    pub version: String,
    /// HTTPS release download URL.
    pub url: String,
    /// Expected SHA-256 hex digest of the downloaded artifact.
    pub sha256: String,
    /// License tag (e.g., `Unlicense`, `LGPL-3.0-or-later`).
    pub license: String,
}

/// Policy controlling whether loopback `http://` URLs are accepted (tests only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ManifestPolicy {
    /// Test-only opt-in allowing plain `http://` to loopback hosts.
    pub allow_loopback_http: bool,
}

/// Errors from manifest parsing, validation, and signature verification.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// Manifest JSON could not be parsed.
    #[error("invalid manifest JSON: {0}")]
    Json(String),
    /// Manifest field failed structural or policy validation.
    #[error("invalid manifest: {0}")]
    Invalid(String),
    /// `ffmpeg` tool entry carries a non-LGPL license (e.g., GPL build).
    #[error("ffmpeg build rejected: license '{0}' is not LGPL")]
    NonLgplFfmpeg(String),
    /// Signature bytes were malformed.
    #[error("invalid signature encoding: {0}")]
    SignatureEncoding(String),
    /// Ed25519 signature verification failed.
    #[error("bundle signature verification failed")]
    SignatureInvalid,
    /// Public/private key hex was malformed.
    #[error("invalid key: {0}")]
    Key(String),
}

impl SignedManifest {
    /// Parses and validates a manifest JSON payload.
    pub fn from_json_str(raw: &str, policy: ManifestPolicy) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_str(raw).map_err(|err| ManifestError::Json(err.to_string()))?;
        manifest.validate(policy)?;
        Ok(manifest)
    }

    /// Serializes the manifest into deterministic pretty JSON bytes.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, ManifestError> {
        serde_json::to_vec_pretty(self).map_err(|err| ManifestError::Json(err.to_string()))
    }

    /// Validates versions, script paths, checksums, tool URLs, and LGPL policy.
    pub fn validate(&self, policy: ManifestPolicy) -> Result<(), ManifestError> {
        semver::Version::parse(&self.bundle_version).map_err(|err| {
            ManifestError::Invalid(format!(
                "bundle_version '{}' is not valid semver: {err}",
                self.bundle_version
            ))
        })?;

        if self.scripts.is_empty() {
            return Err(ManifestError::Invalid(
                "manifest must list at least one script".to_string(),
            ));
        }

        let mut ids = std::collections::BTreeSet::new();
        let mut paths = std::collections::BTreeSet::new();
        for entry in &self.scripts {
            if entry.id.trim().is_empty()
                || !entry
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err(ManifestError::Invalid(format!(
                    "invalid script id '{}'",
                    entry.id
                )));
            }
            if !ids.insert(entry.id.as_str()) {
                return Err(ManifestError::Invalid(format!(
                    "duplicate script id '{}'",
                    entry.id
                )));
            }
            validate_script_path(&entry.path)?;
            if !paths.insert(entry.path.as_str()) {
                return Err(ManifestError::Invalid(format!(
                    "duplicate script path '{}'",
                    entry.path
                )));
            }
            if !entry.path.to_ascii_lowercase().ends_with(".lua") {
                return Err(ManifestError::Invalid(format!(
                    "script path '{}' must end with .lua",
                    entry.path
                )));
            }
            validate_sha256_hex(&entry.sha256, &format!("script '{}'", entry.id))?;
            if let Some(version) = &entry.version {
                if version.trim().is_empty() {
                    return Err(ManifestError::Invalid(format!(
                        "script '{}' has an empty version",
                        entry.id
                    )));
                }
            }
        }

        if let Some(tool) = &self.yt_dlp {
            validate_tool_entry(tool, "yt_dlp", policy)?;
        }
        if let Some(tool) = &self.ffmpeg_lgpl {
            validate_tool_entry(tool, "ffmpeg_lgpl", policy)?;
            if !is_lgpl_license(&tool.license) {
                return Err(ManifestError::NonLgplFfmpeg(tool.license.clone()));
            }
        }

        Ok(())
    }
}

/// Validates a relative script path inside a resolver bundle.
pub fn validate_script_path(path: &str) -> Result<(), ManifestError> {
    if path.is_empty()
        || path.len() > 256
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return Err(ManifestError::Invalid(format!(
            "unsafe script path '{path}'"
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(':')
            || observerdl_core::sanitize::sanitize_filename(segment) != segment
        {
            return Err(ManifestError::Invalid(format!(
                "unsafe script path segment in '{path}'"
            )));
        }
    }
    resolve_safe_child_path(Path::new("bundle-root"), path)
        .map_err(|err| ManifestError::Invalid(format!("unsafe script path '{path}': {err}")))?;
    Ok(())
}

fn validate_tool_entry(
    tool: &ToolEntry,
    label: &str,
    policy: ManifestPolicy,
) -> Result<(), ManifestError> {
    if tool.version.trim().is_empty() {
        return Err(ManifestError::Invalid(format!(
            "{label}.version is empty"
        )));
    }
    validate_sha256_hex(&tool.sha256, label)?;
    if tool.license.trim().is_empty() {
        return Err(ManifestError::Invalid(format!("{label}.license is empty")));
    }
    validate_tool_url(&tool.url, policy).map_err(|err| {
        ManifestError::Invalid(format!("{label}.url is invalid: {err}"))
    })?;
    Ok(())
}

/// Validates a tool download URL under the HTTPS-by-default policy.
pub fn validate_tool_url(url: &str, policy: ManifestPolicy) -> Result<(), String> {
    validate_url_scheme(url, policy.allow_loopback_http)?;
    let parsed = Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL must not contain embedded credentials".to_string());
    }
    if policy.allow_loopback_http && parsed.scheme() == "http" && !is_loopback_url(&parsed) {
        return Err("plain http:// is only allowed for loopback test hosts".to_string());
    }
    Ok(())
}

fn validate_sha256_hex(value: &str, label: &str) -> Result<(), ManifestError> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ManifestError::Invalid(format!(
            "{label} sha256 must be 64 hex characters"
        )));
    }
    Ok(())
}

/// Returns `true` only for LGPL licenses and `false` for GPL or mixed GPL+LGPL tags.
pub fn is_lgpl_license(license: &str) -> bool {
    let upper: String = license
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if !upper.contains("LGPL") {
        return false;
    }
    let bytes = upper.as_bytes();
    let mut idx = 0;
    while let Some(pos) = upper[idx..].find("GPL") {
        let at = idx + pos;
        if at == 0 || bytes[at - 1] != b'L' {
            return false;
        }
        idx = at + 3;
    }
    true
}

/// Computes lowercase hex SHA-256 for `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Parses a verifying key from 64-character hex.
pub fn parse_verifying_key(hex_str: &str) -> Result<VerifyingKey, ManifestError> {
    let bytes = hex::decode(hex_str.trim())
        .map_err(|err| ManifestError::Key(format!("invalid public key hex: {err}")))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ManifestError::Key("public key must be 32 bytes".to_string()))?;
    VerifyingKey::from_bytes(&arr).map_err(|err| ManifestError::Key(err.to_string()))
}

/// Formats a verifying key as lowercase hex.
pub fn verifying_key_hex(key: &VerifyingKey) -> String {
    hex::encode(key.to_bytes())
}

/// Parses a signing key from a 32-byte seed encoded as hex.
pub fn parse_signing_key(seed_hex: &str) -> Result<SigningKey, ManifestError> {
    let bytes = hex::decode(seed_hex.trim())
        .map_err(|err| ManifestError::Key(format!("invalid signing seed hex: {err}")))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ManifestError::Key("signing seed must be 32 bytes".to_string()))?;
    Ok(SigningKey::from_bytes(&arr))
}

/// Signs raw manifest bytes with Ed25519.
pub fn sign_manifest_bytes(key: &SigningKey, manifest_bytes: &[u8]) -> [u8; 64] {
    key.sign(manifest_bytes).to_bytes()
}

/// Verifies a detached Ed25519 signature over raw manifest bytes.
pub fn verify_manifest_bytes(
    key: &VerifyingKey,
    manifest_bytes: &[u8],
    signature_bytes: &[u8],
) -> Result<(), ManifestError> {
    let sig_bytes = decode_signature_bytes(signature_bytes)?;
    let signature = Signature::from_bytes(&sig_bytes);
    key.verify_strict(manifest_bytes, &signature)
        .map_err(|_| ManifestError::SignatureInvalid)
}

/// Accepts either raw 64-byte signatures or 128-character hex text (optional whitespace).
pub fn decode_signature_bytes(raw: &[u8]) -> Result<[u8; 64], ManifestError> {
    if raw.len() == 64 {
        let mut arr = [0u8; 64];
        arr.copy_from_slice(raw);
        return Ok(arr);
    }
    let text = std::str::from_utf8(raw)
        .map_err(|_| ManifestError::SignatureEncoding("signature is not valid UTF-8 hex".into()))?
        .trim();
    let decoded = hex::decode(text)
        .map_err(|err| ManifestError::SignatureEncoding(format!("invalid hex signature: {err}")))?;
    decoded
        .try_into()
        .map_err(|_| ManifestError::SignatureEncoding("signature must be 64 bytes".into()))
}

/// Encodes a signature as lowercase hex text.
pub fn encode_signature_hex(sig: &[u8; 64]) -> String {
    hex::encode(sig)
}

/// Resolves the compiled-in bundle verification key.
pub fn compiled_public_key() -> VerifyingKey {
    parse_verifying_key(EMBEDDED_PUBLIC_KEY_HEX)
        .expect("compiled-in resolver bundle public key must be valid Ed25519 hex")
}
