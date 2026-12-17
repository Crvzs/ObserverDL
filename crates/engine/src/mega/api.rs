//! Mega.nz public JSON RPC API client for file and folder metadata resolution.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use observerdl_core::sanitize::{resolve_safe_child_path, sanitize_filename};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::backend::TransferError;
use crate::mega::crypto::{
    decrypt_attributes, decrypt_node_key, unfold_file_key, UnfoldedFileKey,
};

/// Default Mega.nz public API gateway endpoint.
pub const DEFAULT_MEGA_API_URL: &str = "https://g.api.mega.co.nz/cs";

/// Resolved metadata and temporary CDN URL for a Mega file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaResolvedFile {
    /// Sanitized filename extracted from encrypted Mega attributes.
    pub filename: String,
    /// File length in bytes.
    pub size: u64,
    /// Direct Mega CDN download URL (`g`).
    pub download_url: String,
    /// Unfolded AES-128 key, CTR nonce, and expected meta-MAC.
    pub key: UnfoldedFileKey,
}

/// Single file entry discovered inside a resolved Mega folder tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaFolderEntry {
    /// Mega node handle inside the shared folder.
    pub node_handle: String,
    /// Sanitized path relative to the folder root (never contains `..` or rooted prefixes).
    pub relative_path: PathBuf,
    /// File length in bytes.
    pub size: u64,
    /// Decrypted 32-byte raw file key.
    pub raw_key: [u8; 32],
    /// Synthetic internal URL (`mega-node://<folder>/<node>#<b64url_key32>`).
    pub internal_url: String,
}

/// Resolved Mega folder root and flattened list of contained files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaResolvedFolder {
    /// Sanitized root folder name.
    pub root_name: String,
    /// All resolved file entries (filtered by `target_node` if requested).
    pub files: Vec<MegaFolderEntry>,
}

/// Client for Mega.nz's public JSON RPC API (`/cs`).
#[derive(Debug)]
pub struct MegaApiClient {
    http: reqwest::Client,
    base_url: String,
    seq: AtomicU64,
}

impl Default for MegaApiClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MegaApiClient {
    /// Creates a [`MegaApiClient`] targeting [`DEFAULT_MEGA_API_URL`].
    pub fn new() -> Self {
        Self::with_base_url(DEFAULT_MEGA_API_URL.to_string())
    }

    /// Creates a [`MegaApiClient`] targeting a custom API base URL (e.g., local test server).
    pub fn with_base_url(base_url: String) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url,
            seq: AtomicU64::new(1),
        }
    }

    /// Resolves a public standalone Mega file handle and raw 32-byte key.
    pub async fn resolve_file(
        &self,
        handle: &str,
        key_bytes: &[u8; 32],
    ) -> Result<MegaResolvedFile, TransferError> {
        let unfolded = unfold_file_key(key_bytes);
        let payload = json!([{ "a": "g", "g": 1, "ssl": 2, "p": handle }]);
        let resp = self.post_rpc(None, &payload).await?;
        parse_file_response(&resp, unfolded)
    }

    /// Resolves a single child node inside a public Mega folder using its decrypted 32-byte file key.
    pub async fn resolve_folder_child(
        &self,
        folder_handle: &str,
        node_handle: &str,
        key_bytes: &[u8; 32],
    ) -> Result<MegaResolvedFile, TransferError> {
        let unfolded = unfold_file_key(key_bytes);
        let payload = json!([{ "a": "g", "g": 1, "ssl": 2, "n": node_handle }]);
        let resp = self.post_rpc(Some(folder_handle), &payload).await?;
        parse_file_response(&resp, unfolded)
    }

    /// Resolves a public Mega folder tree, sanitizing all node names and neutralizing traversal.
    pub async fn resolve_folder(
        &self,
        folder_handle: &str,
        master_key: &[u8; 16],
        target_node: Option<&str>,
    ) -> Result<MegaResolvedFolder, TransferError> {
        let payload = json!([{ "a": "f", "c": 1, "r": 1 }]);
        let resp = self.post_rpc(Some(folder_handle), &payload).await?;
        let folder_resp: RawFolderResponse = serde_json::from_value(resp)
            .map_err(|e| TransferError::Network(format!("invalid Mega folder response: {e}")))?;

        let node_handles: HashSet<&str> = folder_resp.f.iter().map(|n| n.h.as_str()).collect();
        let root_node_handle = folder_resp
            .f
            .iter()
            .find(|n| {
                n.t == 1
                    && n.p
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .is_none_or(|p| !node_handles.contains(p))
            })
            .or_else(|| folder_resp.f.iter().find(|n| n.t == 1))
            .map(|n| n.h.clone());

        let mut decoded_nodes = Vec::with_capacity(folder_resp.f.len());
        for raw in folder_resp.f {
            if raw.t != 0 && raw.t != 1 {
                continue;
            }
            let raw_k = raw.k.as_deref().ok_or_else(|| {
                TransferError::Network(format!("Mega node {} missing key field", raw.h))
            })?;
            let raw_a = raw.a.as_deref().ok_or_else(|| {
                TransferError::Network(format!("Mega node {} missing attributes field", raw.h))
            })?;

            let (decrypted_name, raw_file_key) = decrypt_folder_node(
                master_key,
                &raw.h,
                raw.t,
                raw_k,
                raw_a,
                root_node_handle.as_deref(),
                folder_handle,
            )?;
            let sanitized_name = sanitize_filename(&decrypted_name);

            decoded_nodes.push(DecodedNode {
                handle: raw.h,
                parent: raw.p.filter(|p| !p.is_empty()),
                node_type: raw.t,
                sanitized_name,
                size: raw.s.unwrap_or(0),
                raw_file_key,
            });
        }

        build_resolved_folder(folder_handle, &decoded_nodes, target_node)
    }

    async fn post_rpc(
        &self,
        folder_handle: Option<&str>,
        payload: &Value,
    ) -> Result<Value, TransferError> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let seq_str = seq.to_string();
        let mut params = vec![("id", seq_str.as_str())];
        if let Some(folder) = folder_handle {
            params.push(("n", folder));
        }

        let body = serde_json::to_vec(payload)
            .map_err(|e| TransferError::Network(format!("failed to encode Mega RPC: {e}")))?;

        let response = self
            .http
            .post(&self.base_url)
            .query(&params)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| TransferError::Network(format!("Mega API request failed: {e}")))?;

        let status = response.status();
        if !status.is_success() {
            return match status.as_u16() {
                401 | 403 => Err(TransferError::AuthRequired {
                    status: status.as_u16(),
                }),
                429 | 509 => Err(TransferError::QuotaExceeded),
                code => Err(TransferError::Network(format!(
                    "Mega API returned HTTP {code}"
                ))),
            };
        }

        let bytes = response
            .bytes()
            .await
            .map_err(|e| TransferError::Network(format!("failed reading Mega API body: {e}")))?;
        let parsed: Value = serde_json::from_slice(&bytes)
            .map_err(|e| TransferError::Network(format!("invalid Mega API JSON: {e}")))?;

        if let Some(code) = parsed.as_i64() {
            if code < 0 {
                return Err(map_mega_error(code));
            }
        }

        let arr = parsed
            .as_array()
            .ok_or_else(|| TransferError::Network("Mega API response was not a JSON array".into()))?;
        let first = arr
            .first()
            .cloned()
            .ok_or_else(|| TransferError::Network("Mega API returned an empty array".into()))?;

        if let Some(code) = first.as_i64() {
            if code < 0 {
                return Err(map_mega_error(code));
            }
        }
        if let Some(code) = first.get("e").and_then(|v| v.as_i64()) {
            if code < 0 {
                return Err(map_mega_error(code));
            }
        }

        Ok(first)
    }
}

#[derive(Deserialize)]
struct RawFileResponse {
    g: Option<String>,
    s: u64,
    at: String,
    #[serde(default)]
    e: Option<i64>,
}

#[derive(Deserialize)]
struct RawFolderResponse {
    f: Vec<RawFolderNode>,
}

#[derive(Deserialize)]
struct RawFolderNode {
    h: String,
    #[serde(default)]
    p: Option<String>,
    t: u8,
    #[serde(default)]
    a: Option<String>,
    #[serde(default)]
    k: Option<String>,
    #[serde(default)]
    s: Option<u64>,
}

struct DecodedNode {
    handle: String,
    parent: Option<String>,
    node_type: u8,
    sanitized_name: String,
    size: u64,
    raw_file_key: Option<[u8; 32]>,
}

fn parse_file_response(
    resp: &Value,
    key: UnfoldedFileKey,
) -> Result<MegaResolvedFile, TransferError> {
    let parsed: RawFileResponse = serde_json::from_value(resp.clone())
        .map_err(|e| TransferError::Network(format!("invalid Mega file response: {e}")))?;
    if let Some(code) = parsed.e {
        if code < 0 {
            return Err(map_mega_error(code));
        }
    }
    let download_url = parsed
        .g
        .filter(|u| !u.is_empty())
        .ok_or_else(|| TransferError::Network("Mega file response missing download URL".into()))?;
    let raw_name = decrypt_attributes(&key.aes_key, &parsed.at).map_err(|e| {
        TransferError::Network(format!("failed to decrypt Mega file attributes: {e}"))
    })?;

    Ok(MegaResolvedFile {
        filename: sanitize_filename(&raw_name),
        size: parsed.s,
        download_url,
        key,
    })
}

fn candidate_node_keys<'a>(
    k_field: &'a str,
    root_handle: Option<&str>,
    folder_handle: &str,
) -> Result<Vec<&'a str>, TransferError> {
    let entries: Vec<&str> = k_field
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if entries.is_empty() {
        return Err(TransferError::Network("empty Mega node key field".into()));
    }

    let mut ordered: Vec<&'a str> = Vec::with_capacity(entries.len());
    let mut push_unique = |b64: &'a str| {
        if !b64.is_empty() && !ordered.contains(&b64) {
            ordered.push(b64);
        }
    };

    // Priority 1: key tagged with the shared root folder node's handle (Mega's standard format).
    if let Some(root) = root_handle {
        let prefix = format!("{root}:");
        for &entry in &entries {
            if let Some(rest) = entry.strip_prefix(&prefix) {
                push_unique(rest);
            }
        }
    }

    // Priority 2: key tagged with the public folder share handle from the URL.
    let share_prefix = format!("{folder_handle}:");
    for &entry in &entries {
        if let Some(rest) = entry.strip_prefix(&share_prefix) {
            push_unique(rest);
        }
    }

    // Priority 3: try any remaining `/`-separated key entries as fallback.
    for &entry in &entries {
        let b64 = entry.split_once(':').map_or(entry, |(_, rest)| rest);
        push_unique(b64);
    }

    if ordered.is_empty() {
        return Err(TransferError::Network("empty Mega node key field".into()));
    }
    Ok(ordered)
}

fn decrypt_folder_node(
    master_key: &[u8; 16],
    node_handle: &str,
    node_type: u8,
    raw_k: &str,
    raw_a: &str,
    root_handle: Option<&str>,
    folder_handle: &str,
) -> Result<(String, Option<[u8; 32]>), TransferError> {
    let candidates = candidate_node_keys(raw_k, root_handle, folder_handle)?;
    let mut last_err: Option<TransferError> = None;

    for enc_key_b64 in candidates {
        let plain_key = match decrypt_node_key(master_key, enc_key_b64) {
            Ok(k) => k,
            Err(e) => {
                last_err = Some(TransferError::Network(format!(
                    "failed to decrypt Mega node key {node_handle}: {e}"
                )));
                continue;
            }
        };

        let (aes_key, raw_file_key) = match node_type {
            0 => {
                let Ok(key32): Result<[u8; 32], _> = plain_key.try_into() else {
                    last_err = Some(TransferError::Network(format!(
                        "expected 32-byte Mega file key for node {node_handle}"
                    )));
                    continue;
                };
                (unfold_file_key(&key32).aes_key, Some(key32))
            }
            1 => match plain_key.len() {
                16 => {
                    let mut arr = [0u8; 16];
                    arr.copy_from_slice(&plain_key);
                    (arr, None)
                }
                32 => {
                    let key32: [u8; 32] = plain_key.try_into().expect("length checked");
                    (unfold_file_key(&key32).aes_key, None)
                }
                len => {
                    last_err = Some(TransferError::Network(format!(
                        "unexpected folder key length {len} for node {node_handle}"
                    )));
                    continue;
                }
            },
            _ => continue,
        };

        match decrypt_attributes(&aes_key, raw_a) {
            Ok(name) => return Ok((name, raw_file_key)),
            Err(e) => {
                last_err = Some(TransferError::Network(format!(
                    "failed to decrypt Mega attributes for {node_handle}: {e}"
                )));
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        TransferError::Network(format!(
            "failed to decrypt Mega attributes for {node_handle}"
        ))
    }))
}

fn build_resolved_folder(
    folder_handle: &str,
    nodes: &[DecodedNode],
    target_node: Option<&str>,
) -> Result<MegaResolvedFolder, TransferError> {
    let by_handle: HashMap<&str, &DecodedNode> =
        nodes.iter().map(|n| (n.handle.as_str(), n)).collect();

    if let Some(target) = target_node {
        if !by_handle.contains_key(target) {
            return Err(TransferError::Network(format!(
                "target node {target} not found in Mega folder {folder_handle}"
            )));
        }
    }

    let root_node = nodes
        .iter()
        .find(|n| {
            n.node_type == 1
                && n.parent
                    .as_deref()
                    .is_none_or(|p| !by_handle.contains_key(p))
        })
        .or_else(|| nodes.iter().find(|n| n.node_type == 1));

    let root_handle = root_node.map(|n| n.handle.as_str());
    let root_name = root_node
        .map(|n| n.sanitized_name.clone())
        .unwrap_or_else(|| sanitize_filename(folder_handle));

    let safe_anchor = Path::new("safe_anchor");
    let mut files = Vec::new();

    for node in nodes {
        let mut chain_handles = Vec::new();
        let mut visited = HashSet::new();
        let mut cursor = Some(node.handle.as_str());

        while let Some(curr_handle) = cursor {
            if !visited.insert(curr_handle) {
                return Err(TransferError::Network(format!(
                    "cycle detected in Mega folder parent links at node {curr_handle}"
                )));
            }
            chain_handles.push(curr_handle);
            let Some(curr) = by_handle.get(curr_handle) else {
                break;
            };
            cursor = curr
                .parent
                .as_deref()
                .filter(|p| by_handle.contains_key(p));
        }

        if node.node_type != 0 {
            continue;
        }
        if let Some(target) = target_node {
            if !chain_handles.contains(&target) {
                continue;
            }
        }

        let mut segments: Vec<&str> = Vec::new();
        for h in chain_handles.iter().rev() {
            if Some(*h) == root_handle {
                continue;
            }
            if let Some(n) = by_handle.get(h) {
                segments.push(n.sanitized_name.as_str());
            }
        }

        let rel_str = segments.join("/");
        let checked = resolve_safe_child_path(safe_anchor, &rel_str).map_err(|e| {
            TransferError::Network(format!(
                "unsafe relative path for Mega node {}: {e}",
                node.handle
            ))
        })?;
        let relative_path = checked
            .strip_prefix(safe_anchor)
            .map(Path::to_path_buf)
            .map_err(|e| TransferError::Network(format!("path prefix strip failed: {e}")))?;

        let raw_key = node.raw_file_key.ok_or_else(|| {
            TransferError::Network(format!("missing file key for Mega node {}", node.handle))
        })?;
        let internal_url = format!(
            "mega-node://{folder_handle}/{}#{}",
            node.handle,
            URL_SAFE_NO_PAD.encode(raw_key)
        );

        files.push(MegaFolderEntry {
            node_handle: node.handle.clone(),
            relative_path,
            size: node.size,
            raw_key,
            internal_url,
        });
    }

    Ok(MegaResolvedFolder { root_name, files })
}

fn map_mega_error(code: i64) -> TransferError {
    match code {
        -4 | -6 | -17 => TransferError::QuotaExceeded,
        -11 | -16 => TransferError::AuthRequired { status: 403 },
        -9 => TransferError::Network("Mega API error -9 (ENOENT: resource not found)".into()),
        other => TransferError::Network(format!("Mega API error {other}")),
    }
}
