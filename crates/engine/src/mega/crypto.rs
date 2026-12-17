//! Mega.nz cryptographic primitives: key unfolding, AES-128-CTR/CBC/ECB, and chunk CBC-MAC.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use aes::cipher::block_padding::NoPadding;
use aes::cipher::{
    BlockDecryptMut, BlockEncrypt, BlockEncryptMut, KeyInit, KeyIvInit, StreamCipher,
    StreamCipherSeek,
};
use aes::Aes128;
use anyhow::{anyhow, bail, Context};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ctr::Ctr64BE;
use observerdl_core::sanitize::to_windows_long_path;
use serde_json::{json, Value};

const CHUNK_PREFIX_SIZES: [u64; 7] = [
    128 * 1024,
    256 * 1024,
    384 * 1024,
    512 * 1024,
    640 * 1024,
    768 * 1024,
    896 * 1024,
];
const STEADY_CHUNK_SIZE: u64 = 1024 * 1024;

/// Unfolded components of a 32-byte Mega file key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnfoldedFileKey {
    /// AES-128 key derived by XORing the first and second 16-byte halves.
    pub aes_key: [u8; 16],
    /// 64-bit CTR nonce / CBC-MAC initialization vector prefix.
    pub nonce: [u8; 8],
    /// Expected 64-bit folded file meta-MAC.
    pub meta_mac: [u8; 8],
}

/// Unfolds a 32-byte raw Mega file key into AES-128 key, 8-byte nonce, and 8-byte meta-MAC.
pub fn unfold_file_key(raw: &[u8; 32]) -> UnfoldedFileKey {
    let mut aes_key = [0u8; 16];
    for i in 0..16 {
        aes_key[i] = raw[i] ^ raw[i + 16];
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&raw[16..24]);
    let mut meta_mac = [0u8; 8];
    meta_mac.copy_from_slice(&raw[24..32]);
    UnfoldedFileKey {
        aes_key,
        nonce,
        meta_mac,
    }
}

/// Decrypts (or encrypts, symmetrically) `data` in-place using AES-128-CTR at `byte_offset`.
pub fn decrypt_ctr_at_offset(
    aes_key: &[u8; 16],
    nonce: &[u8; 8],
    byte_offset: u64,
    data: &mut [u8],
) {
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(nonce);
    let mut cipher = Ctr64BE::<Aes128>::new(aes_key.into(), &iv.into());
    cipher.seek(byte_offset);
    cipher.apply_keystream(data);
}

/// Decrypts Mega Base64-encoded AES-128-CBC attributes (`MEGA{"n":"..."}`) and extracts the filename.
pub fn decrypt_attributes(aes_key: &[u8; 16], encrypted_at_b64: &str) -> anyhow::Result<String> {
    let unpadded = encrypted_at_b64.trim().trim_end_matches('=');
    let mut buf = URL_SAFE_NO_PAD
        .decode(unpadded)
        .context("invalid base64 Mega attributes")?;
    if buf.is_empty() || buf.len() % 16 != 0 {
        bail!(
            "Mega attributes ciphertext length {} is not a positive multiple of 16",
            buf.len()
        );
    }

    let iv = [0u8; 16];
    let decryptor = cbc::Decryptor::<Aes128>::new(aes_key.into(), &iv.into());
    let plain = decryptor
        .decrypt_padded_mut::<NoPadding>(&mut buf)
        .map_err(|_| anyhow!("AES-128-CBC attribute decryption failed"))?;

    let trimmed = match plain.iter().rposition(|&b| b != 0) {
        Some(last_non_zero) => &plain[..=last_non_zero],
        None => &[],
    };
    let json_bytes = trimmed
        .strip_prefix(b"MEGA")
        .ok_or_else(|| anyhow!("decrypted Mega attributes missing MEGA prefix"))?;
    let parsed: Value =
        serde_json::from_slice(json_bytes).context("invalid JSON inside Mega attributes")?;
    let name = parsed
        .get("n")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Mega attributes JSON missing string field \"n\""))?;
    Ok(name.to_string())
}

/// Encrypts a filename as Mega's `MEGA{"n":...}` AES-128-CBC attribute string (URL-safe Base64).
pub fn encrypt_attributes(aes_key: &[u8; 16], filename: &str) -> String {
    let json_str = json!({ "n": filename }).to_string();
    let mut buf = Vec::with_capacity(4 + json_str.len() + 16);
    buf.extend_from_slice(b"MEGA");
    buf.extend_from_slice(json_str.as_bytes());
    let rem = buf.len() % 16;
    if rem != 0 {
        buf.resize(buf.len() + (16 - rem), 0);
    }

    let iv = [0u8; 16];
    let encryptor = cbc::Encryptor::<Aes128>::new(aes_key.into(), &iv.into());
    let len = buf.len();
    let encrypted = encryptor
        .encrypt_padded_mut::<NoPadding>(&mut buf, len)
        .expect("buffer is pre-padded to 16-byte multiple");
    URL_SAFE_NO_PAD.encode(encrypted)
}

/// Decrypts a Mega Base64-encoded AES-128-ECB node key (16-byte folder key or 32-byte file key).
pub fn decrypt_node_key(master_key: &[u8; 16], encrypted_key_b64: &str) -> anyhow::Result<Vec<u8>> {
    let unpadded = encrypted_key_b64.trim().trim_end_matches('=');
    let mut buf = URL_SAFE_NO_PAD
        .decode(unpadded)
        .context("invalid base64 Mega node key")?;
    if buf.is_empty() || buf.len() % 16 != 0 {
        bail!(
            "Mega node key ciphertext length {} is not a positive multiple of 16",
            buf.len()
        );
    }

    let decryptor = ecb::Decryptor::<Aes128>::new(master_key.into());
    let plain = decryptor
        .decrypt_padded_mut::<NoPadding>(&mut buf)
        .map_err(|_| anyhow!("AES-128-ECB node key decryption failed"))?;
    Ok(plain.to_vec())
}

/// Encrypts a 16- or 32-byte node key with `master_key` using AES-128-ECB (URL-safe Base64).
pub fn encrypt_node_key(master_key: &[u8; 16], plain_key: &[u8]) -> String {
    assert!(
        !plain_key.is_empty() && plain_key.len() % 16 == 0,
        "node key length must be a positive multiple of 16"
    );
    let mut buf = plain_key.to_vec();
    let encryptor = ecb::Encryptor::<Aes128>::new(master_key.into());
    let len = buf.len();
    let encrypted = encryptor
        .encrypt_padded_mut::<NoPadding>(&mut buf, len)
        .expect("node key is a multiple of 16 bytes");
    URL_SAFE_NO_PAD.encode(encrypted)
}

/// Returns `(offset, length)` pairs following Mega's chunking schedule up to `total_bytes`.
pub fn mega_chunk_boundaries(total_bytes: u64) -> Vec<(u64, u64)> {
    if total_bytes == 0 {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut offset = 0u64;
    let mut idx = 0usize;

    while offset < total_bytes {
        let nominal = CHUNK_PREFIX_SIZES
            .get(idx)
            .copied()
            .unwrap_or(STEADY_CHUNK_SIZE);
        let len = nominal.min(total_bytes - offset);
        chunks.push((offset, len));
        offset += len;
        idx += 1;
    }

    chunks
}

fn compute_chunk_mac(cipher: &Aes128, nonce: &[u8; 8], chunk: &[u8]) -> [u8; 16] {
    let mut mac = [0u8; 16];
    mac[..8].copy_from_slice(nonce);
    mac[8..].copy_from_slice(nonce);

    for block in chunk.chunks(16) {
        for (m, &b) in mac.iter_mut().zip(block.iter()) {
            *m ^= b;
        }
        cipher.encrypt_block((&mut mac).into());
    }

    mac
}

fn fold_meta_mac(meta_mac: &[u8; 16]) -> [u8; 8] {
    let mut out = [0u8; 8];
    for i in 0..4 {
        out[i] = meta_mac[i] ^ meta_mac[i + 4];
        out[i + 4] = meta_mac[i + 8] ^ meta_mac[i + 12];
    }
    out
}

/// Computes Mega's 8-byte folded file meta-MAC over `plaintext`.
pub fn compute_file_mac(aes_key: &[u8; 16], nonce: &[u8; 8], plaintext: &[u8]) -> [u8; 8] {
    if plaintext.is_empty() {
        return [0u8; 8];
    }

    let cipher = Aes128::new(aes_key.into());
    let mut meta_mac = [0u8; 16];

    for (start, len) in mega_chunk_boundaries(plaintext.len() as u64) {
        let s = start as usize;
        let e = (start + len) as usize;
        let chunk_mac = compute_chunk_mac(&cipher, nonce, &plaintext[s..e]);
        for (m, &c) in meta_mac.iter_mut().zip(chunk_mac.iter()) {
            *m ^= c;
        }
        cipher.encrypt_block((&mut meta_mac).into());
    }

    fold_meta_mac(&meta_mac)
}

/// Streaming verifier for Mega's chunked CBC-MAC over a decrypted file on disk.
pub struct MegaMacVerifier;

impl MegaMacVerifier {
    /// Streams `path` in Mega chunk boundaries and checks whether its folded meta-MAC matches `expected_mac`.
    pub fn verify_file(
        path: &Path,
        aes_key: &[u8; 16],
        nonce: &[u8; 8],
        expected_mac: &[u8; 8],
    ) -> anyhow::Result<bool> {
        let long_path = to_windows_long_path(path);
        let mut file = File::open(&long_path)
            .with_context(|| format!("failed to open file for MAC check: {}", path.display()))?;
        let total_bytes = file.metadata()?.len();
        if total_bytes == 0 {
            return Ok(*expected_mac == [0u8; 8]);
        }

        let cipher = Aes128::new(aes_key.into());
        let mut meta_mac = [0u8; 16];
        let mut buf = vec![0u8; STEADY_CHUNK_SIZE as usize];

        for (_start, len) in mega_chunk_boundaries(total_bytes) {
            let chunk_buf = &mut buf[..len as usize];
            file.read_exact(chunk_buf)
                .context("unexpected EOF while computing Mega MAC")?;
            let chunk_mac = compute_chunk_mac(&cipher, nonce, chunk_buf);
            for (m, &c) in meta_mac.iter_mut().zip(chunk_mac.iter()) {
                *m ^= c;
            }
            cipher.encrypt_block((&mut meta_mac).into());
        }

        Ok(fold_meta_mac(&meta_mac) == *expected_mac)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_mega_mac_verifier_handles_windows_long_path() {
        let dir = tempdir().unwrap();
        let long_parent = dir.path().join("a".repeat(130)).join("b".repeat(130));
        std::fs::create_dir_all(to_windows_long_path(&long_parent)).unwrap();

        let file_path = long_parent.join("long_mega_payload.bin");
        assert!(
            file_path.to_string_lossy().len() >= 260,
            "expected >=260-char path, got {} chars",
            file_path.to_string_lossy().len()
        );

        let aes_key = [0x42u8; 16];
        let nonce = [0x17u8; 8];
        let plaintext: Vec<u8> = (0..(200 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
        let expected_mac = compute_file_mac(&aes_key, &nonce, &plaintext);

        std::fs::write(to_windows_long_path(&file_path), &plaintext).unwrap();
        assert!(
            MegaMacVerifier::verify_file(&file_path, &aes_key, &nonce, &expected_mac).unwrap()
        );

        let mut wrong_mac = expected_mac;
        wrong_mac[0] ^= 0xFF;
        assert!(!MegaMacVerifier::verify_file(&file_path, &aes_key, &nonce, &wrong_mac).unwrap());
    }
}
