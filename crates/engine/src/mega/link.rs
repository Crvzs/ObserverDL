//! Mega.nz public URL and internal folder-child URL parser.

use anyhow::{anyhow, bail, Context};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use url::Url;

/// Parsed Mega.nz resource reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MegaLink {
    /// Public single-file link (`https://mega.nz/file/<handle>#<key32>` or legacy `#!<handle>!<key32>`).
    File {
        handle: String,
        key_bytes: [u8; 32],
    },
    /// Public folder link (`https://mega.nz/folder/<handle>#<key16>[/file|folder/<node>]` or legacy `#F!<handle>!<key16>`).
    Folder {
        handle: String,
        master_key: [u8; 16],
        target_node: Option<String>,
    },
    /// Internal synthetic URL representing a single file inside a resolved Mega folder.
    FolderChild {
        folder_handle: String,
        node_handle: String,
        key_bytes: [u8; 32],
    },
}

impl MegaLink {
    /// Parses any supported Mega.nz public file/folder link or internal `mega-node://` child URL.
    pub fn parse(raw_url: &str) -> anyhow::Result<Self> {
        let trimmed = raw_url.trim();
        if let Some(rest) = strip_scheme_ci(trimmed, "mega-node://") {
            return parse_internal_child(rest);
        }

        let parsed = Url::parse(trimmed).context("invalid Mega URL")?;
        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow!("Mega URL missing host"))?
            .to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "mega.nz" | "www.mega.nz" | "mega.co.nz" | "www.mega.co.nz"
        ) {
            bail!("unsupported Mega host: {host}");
        }

        let fragment = parsed
            .fragment()
            .ok_or_else(|| anyhow!("Mega URL missing key fragment"))?;
        if parsed.query().is_some() {
            bail!("unexpected query string in Mega URL");
        }
        let path = parsed.path().trim_matches('/');

        if let Some(handle) = path.strip_prefix("file/") {
            let handle = validate_handle(handle, "file")?;
            let key_bytes = decode_key_32(fragment)?;
            return Ok(Self::File { handle, key_bytes });
        }

        if let Some(handle) = path.strip_prefix("folder/") {
            let handle = validate_handle(handle, "folder")?;
            let (key_part, target_node) = parse_modern_folder_fragment(fragment)?;
            let master_key = decode_key_16(key_part)?;
            return Ok(Self::Folder {
                handle,
                master_key,
                target_node,
            });
        }

        if path.is_empty() {
            if let Some(legacy_folder) = fragment.strip_prefix("F!") {
                let mut parts = legacy_folder.split('!');
                let handle = parts
                    .next()
                    .ok_or_else(|| anyhow!("legacy Mega folder URL missing handle"))?;
                let key_part = parts
                    .next()
                    .ok_or_else(|| anyhow!("legacy Mega folder URL missing key"))?;
                let target_node = match parts.next() {
                    Some(n) if !n.is_empty() => Some(validate_handle(n, "target node")?),
                    _ => None,
                };
                if parts.next().is_some() {
                    bail!("unexpected trailing segments in legacy Mega folder URL");
                }
                let handle = validate_handle(handle, "folder")?;
                let master_key = decode_key_16(key_part)?;
                return Ok(Self::Folder {
                    handle,
                    master_key,
                    target_node,
                });
            }

            if let Some(legacy_file) = fragment.strip_prefix('!') {
                let mut parts = legacy_file.split('!');
                let handle = parts
                    .next()
                    .ok_or_else(|| anyhow!("legacy Mega file URL missing handle"))?;
                let key_part = parts
                    .next()
                    .ok_or_else(|| anyhow!("legacy Mega file URL missing key"))?;
                if parts.next().is_some() {
                    bail!("unexpected trailing segments in legacy Mega file URL");
                }
                let handle = validate_handle(handle, "file")?;
                let key_bytes = decode_key_32(key_part)?;
                return Ok(Self::File { handle, key_bytes });
            }
        }

        bail!("unrecognized Mega URL format: {trimmed}")
    }

    /// Formats a [`MegaLink::FolderChild`] as `mega-node://<folder>/<node>#<b64url_key32>`.
    pub fn to_internal_child_url(&self) -> Option<String> {
        match self {
            Self::FolderChild {
                folder_handle,
                node_handle,
                key_bytes,
            } => Some(format!(
                "mega-node://{folder_handle}/{node_handle}#{}",
                URL_SAFE_NO_PAD.encode(key_bytes)
            )),
            Self::File { .. } | Self::Folder { .. } => None,
        }
    }
}

fn strip_scheme_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    input
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &input[prefix.len()..])
}

fn parse_internal_child(rest: &str) -> anyhow::Result<MegaLink> {
    let (path_part, key_part) = rest
        .split_once('#')
        .ok_or_else(|| anyhow!("mega-node URL missing key fragment"))?;
    let (folder_raw, node_raw) = path_part
        .split_once('/')
        .ok_or_else(|| anyhow!("mega-node URL must have <folder>/<node>"))?;
    let folder_handle = validate_handle(folder_raw, "folder")?;
    let node_handle = validate_handle(node_raw, "node")?;
    let key_bytes = decode_key_32(key_part)?;
    Ok(MegaLink::FolderChild {
        folder_handle,
        node_handle,
        key_bytes,
    })
}

fn parse_modern_folder_fragment(fragment: &str) -> anyhow::Result<(&str, Option<String>)> {
    let mut parts = fragment.split('/');
    let key_part = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Mega folder URL missing key"))?;

    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => Ok((key_part, None)),
        (Some("file" | "folder"), Some(node), None) => {
            Ok((key_part, Some(validate_handle(node, "target node")?)))
        }
        _ => bail!("invalid Mega folder fragment: {fragment}"),
    }
}

fn validate_handle(raw: &str, kind: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid Mega {kind} handle: {raw}");
    }
    Ok(trimmed.to_string())
}

fn decode_b64_key(raw: &str) -> anyhow::Result<Vec<u8>> {
    let unpadded = raw.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(unpadded)
        .context("invalid base64 Mega key")
}

fn decode_key_32(raw: &str) -> anyhow::Result<[u8; 32]> {
    let bytes = decode_b64_key(raw)?;
    bytes
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("expected 32-byte Mega file key, got {} bytes", v.len()))
}

fn decode_key_16(raw: &str) -> anyhow::Result<[u8; 16]> {
    let bytes = decode_b64_key(raw)?;
    bytes
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("expected 16-byte Mega folder key, got {} bytes", v.len()))
}
