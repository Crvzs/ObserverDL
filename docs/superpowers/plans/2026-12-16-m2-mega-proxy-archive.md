# ObserverDL M2: Native Mega Engine, BYO Proxy Pool & Archive Auto-Extractor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver native public Mega file and folder downloading (streaming AES-128-CTR decryption, `509` bandwidth-limit pause, local Win32 IP-change auto-resume, and DPAPI-encrypted BYO HTTP/SOCKS5 proxy pool rotation) alongside safe single- and multi-part `.zip`/`.7z`/`.rar` archive auto-extraction with password-prompt recovery, wired into `observerdl-cli` and synced into the Obsidian `vault/`.

**Architecture:** Builds directly on M1's `TransferBackend` seam (`crates/engine/src/backend.rs`), `PartFileWriter`, `SegmentScheduler`, `SpeedLimiter`, `Database`, and Windows DPAPI/sanitizer helpers in `crates/core`. Adds `proxy` + `netwatch` modules, a native `mega/` subsystem (`link`, `crypto`, `api`, `MegaBackend`, and `MockMegaServer`), an `archive/` subsystem (`detect`, `extract`, and `process_completed_package`), CLI commands (`download` Mega auto-routing, `proxies`, `extract`), and Obsidian vault updates.

**Tech Stack:** Rust (2021 edition, Windows 10/11 64-bit), `aes`, `ctr`, `cbc`, `ecb`, `base64`, `reqwest` (`rustls-tls`, `stream`, `socks`), `windows-sys` (`Win32_NetworkManagement_IpHelper`), `zip`, `sevenz-rust2`, `unrar`, `crc32fast`, `axum` (`test-utils`).

**Spec:** [docs/superpowers/specs/2026-12-16-observer-download-manager-design.md](../specs/2026-12-16-observer-download-manager-design.md)

## Global Constraints

- Target OS: Windows 10/11 64-bit; first-party code is MIT-licensed; third-party licenses (including UnRAR freeware license for `unrar`) tracked for `NOTICE`/`THIRD_PARTY.md`.
- Zero telemetry and zero unannounced background network calls: local IP/VPN change detection MUST watch Windows IP Helper API events (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) locally — never poll external "what-is-my-ip" services.
- No hoster logins, Debrid keys, cookie vaults, or bundled/scraped free proxies in v1 — public Mega files & folders and bring-your-own HTTP/SOCKS5 proxy pools only.
- Proxy credentials (`user:pass`) are encrypted at rest via `observerdl_core::dpapi::{protect_string, unprotect_string}` and MUST be redacted (`<redacted>`) in `Debug`, `Display`, CLI output, and logs.
- Transfer HTTP clients MUST disable automatic decompression (`.no_gzip().no_deflate()`) so chunk byte ranges map 1:1 to disk/cipher offsets.
- Crash safety: SQLite WAL checkpoints are persisted ONLY after `PartFileWriter::flush_all()` succeeds; `.part` length is verified before resuming.
- Archive safety: enforce `resolve_safe_child_path` + reject symlinks/absolute paths/`..` (zip-slip defense), use `to_windows_long_path`, wait until every download in a package completes, NEVER delete source archives on failure or `PasswordRequired`/`WrongPassword`, and delete only when `delete_archives_after_extract` is enabled and extraction verifies clean.
- Code hygiene gate: `cargo test --workspace --all-features`, `cargo test --workspace`, and `cargo clippy --workspace --all-targets --all-features -- -D warnings` pass cleanly.

## Review Focus

- **Non-16-byte-aligned segment offsets in Mega AES-128-CTR decryption:** A resumed or stolen segment starting at an arbitrary offset (e.g., byte `131_077`) must decrypt identically to sequential decryption from byte 0. (Pinned in Task 2: `test_ctr_offset_decryption_matches_sequential_for_unaligned_offsets`)
- **Mega `509` with empty or exhausted proxy pool:** Engine must not spin-loop or lose bytes; it must flush `.part`, checkpoint SQLite, transition to `DownloadState::PausedQuota`, and auto-resume cleanly when a local IP/network transition fires. (Pinned in Task 3: `test_mega_509_pauses_quota_and_resumes_on_network_change`)
- **DPAPI-encrypted proxy credentials leaking into logs or stdout:** `ProxyEntry` `Debug`/`Display` and `observerdl-cli proxies list` must never reveal plaintext proxy passwords. (Pinned in Task 1: `test_proxy_entry_redacts_password_in_debug_and_display` & Task 6: `test_cli_proxies_masks_password_and_persists_dpapi`)
- **Zip-slip / path-traversal & encrypted-archive auto-deletion hazard:** Extracting a hostile archive (`../../escape.txt`) or encrypted archive with missing/wrong password must write zero files outside `dest_dir` and NEVER delete source volumes even when `delete_archives_after_extract == true`. (Pinned in Task 4: `test_zip_slip_rejected_and_encrypted_archive_never_deleted`)
- **Multi-part archive triggering prematurely while sibling volumes are still downloading:** A package containing multiple archive volumes must wait until every download row in the package is `Completed` before extracting. (Pinned in Task 5: `test_multipart_package_waits_for_all_volumes_before_extracting`)

---

## File Structure

```text
<repo>/
|-- crates/
|   |-- core/
|   |   `-- src/
|   |       `-- db.rs                          # Modify: add list_downloads_for_package(PackageId)
|   |-- engine/
|   |   |-- Cargo.toml                         # Modify: add crypto, socks, iphelper, zip, sevenz-rust2, unrar
|   |   |-- src/
|   |   |   |-- lib.rs                         # Modify: export proxy, netwatch, mega, archive
|   |   |   |-- backend.rs                     # Modify: add TransferEvent::PausedQuota
|   |   |   |-- proxy.rs                       # Create: ProxyEntry, ProxyPool, DPAPI loader, cooldowns
|   |   |   |-- netwatch.rs                    # Create: Win32 IP Helper local route/interface watcher
|   |   |   |-- http/mod.rs                    # Modify: optional ProxyPool support for HttpSegmentedBackend
|   |   |   |-- mega/
|   |   |   |   |-- mod.rs                     # Create: MegaBackend implementing TransferBackend
|   |   |   |   |-- link.rs                    # Create: Public file/folder URL parser
|   |   |   |   |-- crypto.rs                  # Create: Key unfolding, CBC attrs, ECB node keys, offset CTR, MAC
|   |   |   |   |-- api.rs                     # Create: Mega public API client (single file & folder tree)
|   |   |   |   `-- mock_mega.rs               # Create: Local mock Mega API + encrypted CDN (test-utils)
|   |   |   `-- archive/
|   |   |       |-- mod.rs                     # Create: Package post-processor & DB state transitions
|   |   |       |-- detect.rs                  # Create: Single & multi-part archive set detector
|   |   |       `-- extract.rs                 # Create: Safe zip/7z/rar extractor + password & zip-slip guards
|   |   `-- tests/
|   |       |-- proxy_and_netwatch.rs          # Create: Task 1 tests
|   |       |-- mega_crypto_and_api.rs         # Create: Task 2 tests
|   |       |-- mega_engine.rs                 # Create: Task 3 tests
|   |       |-- archive_extract.rs             # Create: Task 4 tests
|   |       `-- package_postprocess.rs         # Create: Task 5 tests
|   `-- cli/
|       |-- src/main.rs                        # Modify: Mega auto-routing, proxies & extract subcommands
|       `-- tests/cli_e2e.rs                   # Modify: add proxy masking & archive extract E2E tests
`-- vault/
    |-- 01-Architecture/
    |   |-- Architecture.canvas                # Modify: fix TransferBackend label (core -> engine)
    |   `-- Mega-Protocol.md                   # Modify: sync implemented CTR/MAC/509/IP-Helper details
    |-- 02-Resolvers/Mega.md                   # Modify: mark implemented + observed mechanics
    `-- 04-Build-Log/                          # Modify: align M2/M4/M5 notes with 5-milestone roadmap & M2 status
```

---

### Task 1: `crates/engine` — BYO HTTP/SOCKS5 Proxy Pool & Win32 Local Network-Change Watcher

**Files:**
- Modify: `crates/engine/Cargo.toml`, `crates/engine/src/lib.rs`
- Create: `crates/engine/src/proxy.rs`, `crates/engine/src/netwatch.rs`
- Test: `crates/engine/tests/proxy_and_netwatch.rs`

**Interfaces:**
- Consumes: `observerdl_core::dpapi::{protect_string, unprotect_string}`
- Produces:
  - `proxy::ProxyEntry::parse(raw_url: &str) -> anyhow::Result<ProxyEntry>` (`id: usize`, `redacted_url(&self) -> String`, `to_reqwest_proxy(&self) -> anyhow::Result<reqwest::Proxy>`; custom `Debug` and `Display` MUST redact password as `<redacted>`)
  - `proxy::ProxyPool::empty() -> Arc<ProxyPool>`
  - `proxy::ProxyPool::from_raw_urls(urls: &[String], default_cooldown: Duration) -> anyhow::Result<Arc<ProxyPool>>`
  - `proxy::ProxyPool::from_dpapi_encrypted(blobs: &[String], default_cooldown: Duration) -> anyhow::Result<Arc<ProxyPool>>`
  - `proxy::ProxyPool::is_empty(&self) -> bool`, `len(&self) -> usize`, `healthy_count(&self) -> usize`
  - `proxy::ProxyPool::acquire(&self) -> Option<ProxyLease>` (round-robin over entries not in cooldown; `ProxyLease` exposes `id(&self) -> usize`, `redacted_url(&self) -> &str`, `to_reqwest_proxy(&self) -> anyhow::Result<reqwest::Proxy>`)
  - `proxy::ProxyPool::report_quota_or_stall(&self, proxy_id: usize, cooldown: Option<Duration>)` (marks entry in cooldown until `Instant::now() + cooldown`)
  - `proxy::ProxyPool::report_success(&self, proxy_id: usize)`
  - `netwatch::NetworkChangeWatcher::start() -> anyhow::Result<Arc<NetworkChangeWatcher>>` (registers Win32 `NotifyIpInterfaceChange` + `NotifyRouteChange2`, unregisters via `CancelMibChangeNotify2` on `Drop`, debounces rapid bursts by `debounce: Duration`, default 500ms)
  - `netwatch::NetworkChangeWatcher::subscribe(&self) -> tokio::sync::broadcast::Receiver<()>`
  - `netwatch::NetworkChangeWatcher::notify_for_test(&self)` (deterministic test trigger)

- [ ] **Step 1: Add `socks` feature to `reqwest` and `Win32_NetworkManagement_IpHelper` + `Win32_Networking_WinSock` to `windows-sys` in `crates/engine/Cargo.toml`**

Fetch any new crates (`cargo fetch` with `BypassSandbox: true` if needed).

- [ ] **Step 2: Write the failing proxy pool and netwatch tests**

Create `crates/engine/tests/proxy_and_netwatch.rs`:
```rust
use observerdl_core::dpapi::protect_string;
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::{ProxyEntry, ProxyPool};
use std::time::Duration;

#[test]
fn test_proxy_entry_redacts_password_in_debug_and_display() {
    let entry = ProxyEntry::parse("socks5://alice:top-secret-pw@127.0.0.1:1080").unwrap();
    assert!(!format!("{entry:?}").contains("top-secret-pw"));
    assert!(!format!("{entry}").contains("top-secret-pw"));
    assert!(entry.redacted_url().contains("<redacted>"));
    assert!(entry.to_reqwest_proxy().is_ok());

    assert!(ProxyEntry::parse("ftp://127.0.0.1:21").is_err());
}

#[test]
fn test_proxy_pool_dpapi_load_rotation_and_cooldown() {
    let p1 = protect_string("http://user1:pw1@127.0.0.1:8081").unwrap();
    let p2 = protect_string("socks5h://user2:pw2@127.0.0.1:8082").unwrap();
    let pool = ProxyPool::from_dpapi_encrypted(&[p1, p2], Duration::from_millis(80)).unwrap();
    assert_eq!(pool.len(), 2);
    assert_eq!(pool.healthy_count(), 2);

    let first = pool.acquire().unwrap();
    let second = pool.acquire().unwrap();
    assert_ne!(first.id(), second.id());

    // Bench both proxies -> pool exhausted
    pool.report_quota_or_stall(first.id(), None);
    assert_eq!(pool.healthy_count(), 1);
    let only_healthy = pool.acquire().unwrap();
    assert_eq!(only_healthy.id(), second.id());

    pool.report_quota_or_stall(second.id(), None);
    assert_eq!(pool.healthy_count(), 0);
    assert!(pool.acquire().is_none());

    // After cooldown expires, proxies become healthy again
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(pool.healthy_count(), 2);
    assert!(pool.acquire().is_some());
}

#[tokio::test]
async fn test_network_change_watcher_starts_notifies_and_drops_cleanly() {
    let watcher = NetworkChangeWatcher::start().unwrap();
    let mut rx = watcher.subscribe();
    watcher.notify_for_test();
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("watcher should deliver notification")
        .expect("channel open");
    drop(watcher);
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-engine --test proxy_and_netwatch'`
Expected: FAIL with unresolved `proxy` and `netwatch` modules.

- [ ] **Step 4: Implement `crates/engine/src/proxy.rs` and `crates/engine/src/netwatch.rs` and export in `lib.rs`**

- `proxy.rs`: Validate scheme is `http`, `https`, `socks5`, or `socks5h` with a non-empty host. Store parsed `url::Url` privately; format `redacted_url` replacing any password component with `<redacted>`. Use a `std::sync::Mutex` around the round-robin cursor and `Vec<ProxySlot>` (`cooldown_until: Option<Instant>`). `to_reqwest_proxy()` maps directly to `reqwest::Proxy::all(url.as_str())`.
- `netwatch.rs`: Wrap Win32 `NotifyIpInterfaceChange` (`AF_UNSPEC`, `initialnotification = 0`) and `NotifyRouteChange2` (`AF_UNSPEC`, `initialnotification = 0`). Keep the callback context in a pinned `Box<CallbackContext>` containing a `broadcast::Sender<()>` + `AtomicU64` last-emitted millisecond timestamp (debouncing OS callbacks within 500ms); in `Drop`, call `CancelMibChangeNotify2` on both handles BEFORE dropping the `Box<CallbackContext>` (ensuring no callback runs after free). `notify_for_test()` sends directly on the broadcast channel.

- [ ] **Step 5: Run tests and clippy**

Run tests inside sandbox + clippy with `BypassSandbox: true`:
- `cargo test -p observerdl-engine --test proxy_and_netwatch`
- `cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (3 passed, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/engine/ Cargo.lock
git commit -m "feat(engine): add DPAPI-backed BYO proxy pool and Win32 network-change watcher"
```

---

### Task 2: `crates/engine` — Mega Public URL Parser, AES-128-CTR/CBC/ECB Crypto & Public API/Folder Resolver

**Files:**
- Modify: `crates/engine/Cargo.toml`, `crates/engine/src/lib.rs`
- Create: `crates/engine/src/mega/mod.rs` (submodule re-exports), `crates/engine/src/mega/link.rs`, `crates/engine/src/mega/crypto.rs`, `crates/engine/src/mega/api.rs`
- Test: `crates/engine/tests/mega_crypto_and_api.rs`

**Interfaces:**
- Consumes: `observerdl_core::sanitize::{sanitize_filename, resolve_safe_child_path}`, `crates/engine/src/backend::TransferError`
- Produces:
  - `mega::link::MegaLink` (`File { handle: String, key_bytes: [u8; 32] }`, `Folder { handle: String, master_key: [u8; 16], target_node: Option<String> }`, `FolderChild { folder_handle: String, node_handle: String, key_bytes: [u8; 32] }`) with `MegaLink::parse(url: &str) -> anyhow::Result<MegaLink>` and `MegaLink::to_internal_child_url(&self) -> Option<String>` (`mega-node://<folder>/<node>#<b64url_key32>`)
  - `mega::crypto::UnfoldedFileKey { aes_key: [u8; 16], nonce: [u8; 8], meta_mac: [u8; 8] }`
  - `mega::crypto::unfold_file_key(raw: &[u8; 32]) -> UnfoldedFileKey`
  - `mega::crypto::decrypt_attributes(aes_key: &[u8; 16], encrypted_at_b64: &str) -> anyhow::Result<String>` (returns filename from `"MEGA{\"n\":...}"`) and `encrypt_attributes(aes_key: &[u8; 16], filename: &str) -> String` (for mock/test fixtures)
  - `mega::crypto::decrypt_node_key(master_key: &[u8; 16], encrypted_key_b64: &str) -> anyhow::Result<Vec<u8>>` and `encrypt_node_key(master_key: &[u8; 16], plain_key: &[u8]) -> String`
  - `mega::crypto::decrypt_ctr_at_offset(aes_key: &[u8; 16], nonce: &[u8; 8], byte_offset: u64, data: &mut [u8])` (symmetric: also encrypts!)
  - `mega::crypto::mega_chunk_boundaries(total_bytes: u64) -> Vec<(u64, u64)>` and `compute_file_mac(aes_key: &[u8; 16], nonce: &[u8; 8], plaintext: &[u8]) -> [u8; 8]` (plus streaming `MegaMacVerifier::verify_file(path: &Path, aes_key: &[u8; 16], nonce: &[u8; 8], expected_mac: &[u8; 8]) -> anyhow::Result<bool>`)
  - `mega::api::MegaResolvedFile { filename: String, size: u64, download_url: String, key: UnfoldedFileKey }`
  - `mega::api::MegaFolderEntry { node_handle: String, relative_path: PathBuf, size: u64, raw_key: [u8; 32], internal_url: String }`
  - `mega::api::MegaResolvedFolder { root_name: String, files: Vec<MegaFolderEntry> }`
  - `mega::api::MegaApiClient::new() -> MegaApiClient`, `with_base_url(base_url: String) -> MegaApiClient`, `resolve_file(&self, handle: &str, key_bytes: &[u8; 32]) -> Result<MegaResolvedFile, TransferError>`, `resolve_folder_child(&self, folder_handle: &str, node_handle: &str, key_bytes: &[u8; 32]) -> Result<MegaResolvedFile, TransferError>`, `resolve_folder(&self, folder_handle: &str, master_key: &[u8; 16], target_node: Option<&str>) -> Result<MegaResolvedFolder, TransferError>`

- [ ] **Step 1: Add `aes`, `ctr`, `cbc`, `ecb`, `base64`, `serde`, `serde_json` to `crates/engine/Cargo.toml`**

Fetch any new crates (`cargo fetch` with `BypassSandbox: true` if needed).

- [ ] **Step 2: Write the failing Mega link, crypto, and API tests**

Create `crates/engine/tests/mega_crypto_and_api.rs`:
```rust
use observerdl_engine::mega::crypto::{
    compute_file_mac, decrypt_attributes, decrypt_ctr_at_offset, decrypt_node_key,
    encrypt_attributes, encrypt_node_key, unfold_file_key,
};
use observerdl_engine::mega::link::MegaLink;

#[test]
fn test_parse_all_mega_public_link_variants() {
    let file_key_b64 = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, [7u8; 32]);
    let folder_key_b64 = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, [9u8; 16]);

    let modern = MegaLink::parse(&format!("https://mega.nz/file/AbCd1234#{file_key_b64}")).unwrap();
    assert!(matches!(modern, MegaLink::File { ref handle, key_bytes } if handle == "AbCd1234" && key_bytes == [7u8; 32]));

    let legacy = MegaLink::parse(&format!("https://mega.co.nz/#!AbCd1234!{file_key_b64}")).unwrap();
    assert!(matches!(legacy, MegaLink::File { ref handle, .. } if handle == "AbCd1234"));

    let folder = MegaLink::parse(&format!("https://mega.nz/folder/FoLd5678#{folder_key_b64}/file/ChIlD99")).unwrap();
    assert!(matches!(folder, MegaLink::Folder { ref handle, master_key, ref target_node }
        if handle == "FoLd5678" && master_key == [9u8; 16] && target_node.as_deref() == Some("ChIlD99")));

    let legacy_folder = MegaLink::parse(&format!("https://mega.nz/#F!FoLd5678!{folder_key_b64}")).unwrap();
    assert!(matches!(legacy_folder, MegaLink::Folder { ref handle, target_node: None, .. } if handle == "FoLd5678"));

    let child = MegaLink::parse(&format!("mega-node://FoLd5678/ChIlD99#{file_key_b64}")).unwrap();
    assert!(matches!(child, MegaLink::FolderChild { ref folder_handle, ref node_handle, .. }
        if folder_handle == "FoLd5678" && node_handle == "ChIlD99"));
}

#[test]
fn test_ctr_offset_decryption_matches_sequential_for_unaligned_offsets() {
    let mut raw_key = [0u8; 32];
    for (i, b) in raw_key.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(13).wrapping_add(5);
    }
    let unfolded = unfold_file_key(&raw_key);
    let plaintext: Vec<u8> = (0..300_000u32).map(|i| ((i * 29) % 251) as u8).collect();

    let mut ciphertext = plaintext.clone();
    decrypt_ctr_at_offset(&unfolded.aes_key, &unfolded.nonce, 0, &mut ciphertext);
    assert_ne!(ciphertext, plaintext);

    // Decrypt in arbitrary non-16-byte-aligned slices (including offset 131_077)
    let splits = [0usize, 17, 4099, 131_077, 131_090, 262_141, plaintext.len()];
    let mut recovered = vec![0u8; plaintext.len()];
    for w in splits.windows(2) {
        let mut slice = ciphertext[w[0]..w[1]].to_vec();
        decrypt_ctr_at_offset(&unfolded.aes_key, &unfolded.nonce, w[0] as u64, &mut slice);
        recovered[w[0]..w[1]].copy_from_slice(&slice);
    }
    assert_eq!(recovered, plaintext);

    // MAC deterministic and matches across identical plaintext
    let mac = compute_file_mac(&unfolded.aes_key, &unfolded.nonce, &plaintext);
    assert_eq!(mac, compute_file_mac(&unfolded.aes_key, &unfolded.nonce, &plaintext));
}

#[test]
fn test_attribute_and_node_key_roundtrip() {
    let master = [0x42u8; 16];
    let child_raw = [0x99u8; 32];
    let enc_key = encrypt_node_key(&master, &child_raw);
    assert_eq!(decrypt_node_key(&master, &enc_key).unwrap(), child_raw);

    let unfolded = unfold_file_key(&child_raw);
    let enc_attr = encrypt_attributes(&unfolded.aes_key, "track 01.flac");
    assert_eq!(decrypt_attributes(&unfolded.aes_key, &enc_attr).unwrap(), "track 01.flac");
}
```
Also add an async test `test_mega_api_resolves_file_and_nested_folder_tree_neutralizing_traversal` spinning up a tiny local `axum` handler implementing Mega's `[{"a":"g",...}]` and `[{"a":"f",...}]` JSON RPC responses, asserting sanitized filenames, nested folder relative paths, traversal neutralization (`../CON.txt` → `_CON.txt`), and `-9` ENOENT error mapping.

- [ ] **Step 3: Run test to verify it fails**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-engine --features test-utils --test mega_crypto_and_api'`
Expected: FAIL with unresolved `mega` module.

- [ ] **Step 4: Implement `mega/link.rs`, `mega/crypto.rs`, `mega/api.rs`, and `mega/mod.rs`**

- `link.rs`: Decode Mega's unpadded URL-safe Base64 keys (`URL_SAFE_NO_PAD`, tolerating trailing `=` padding if pasted). Support `mega.nz`, `www.mega.nz`, `mega.co.nz`, and internal `mega-node://`.
- `crypto.rs`:
  - `unfold_file_key`: `aes_key[i] = raw[i] ^ raw[i + 16]` for `0..16`, `nonce = raw[16..24]`, `meta_mac = raw[24..32]`.
  - `decrypt_ctr_at_offset`: Mega's 128-bit CTR counter block is `[nonce[0..8], block_counter_be[0..8]]` where `block_counter = byte_offset / 16`; use `ctr::Ctr64BE<aes::Aes128>` with `.seek(byte_offset)` (note: verify `Ctr64BE` places the 64-bit big-endian counter in bytes `8..16` with `nonce` in `0..8`!).
  - `mega_chunk_boundaries`: chunk sizes `128 KiB, 256 KiB, 384 KiB, 512 KiB, 640 KiB, 768 KiB, 896 KiB`, then `1 MiB` repeated to EOF.
  - `compute_file_mac` / `MegaMacVerifier::verify_file`: Mega's standard CBC-MAC over each chunk (IV = `[nonce[0..8], nonce[0..8]]`, zero-padding final partial 16-byte block of each chunk) folded into a 16-byte meta-MAC via AES-128-CBC (zero IV) and folded to 8 bytes (`mac[0..4] ^ mac[4..8]`, `mac[8..12] ^ mac[12..16]`).
- `api.rs`: Send `POST <base_url>?id=<seq>` (adding `&n=<folder_handle>` for folder requests), parse JSON array response, map negative integer Mega error codes cleanly, reconstruct folder hierarchy from `p` (parent handle) pointers while detecting parent cycles and sanitizing every path component.

- [ ] **Step 5: Run tests and clippy**

Run tests inside sandbox + clippy with `BypassSandbox: true`:
- `cargo test -p observerdl-engine --features test-utils --test mega_crypto_and_api`
- `cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (all tests green, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/engine/ Cargo.lock
git commit -m "feat(engine): add Mega link parser, AES-CTR/CBC/MAC crypto, and public API resolver"
```

---

### Task 3: `crates/engine` — Native `MegaBackend` (`509` Proxy Rotation & Local IP-Change Auto-Resume) + Optional HTTP Proxy Pool

**Files:**
- Modify: `crates/engine/src/backend.rs`, `crates/engine/src/http/mod.rs`, `crates/engine/src/mega/mod.rs`, `crates/engine/Cargo.toml`
- Create: `crates/engine/src/mega/mock_mega.rs` (`#[cfg(any(test, feature = "test-utils"))]`)
- Test: `crates/engine/tests/mega_engine.rs`

**Interfaces:**
- Consumes: Task 1 (`ProxyPool`, `NetworkChangeWatcher`), Task 2 (`mega::{link, crypto, api}`), M1 (`PartFileWriter`, `SegmentScheduler`, `SpeedLimiter`, `Database`, `TransferBackend`)
- Produces:
  - `backend::TransferEvent::PausedQuota` (new variant emitted when Mega hits `509` without a healthy proxy)
  - `http::HttpSegmentedBackend::with_proxy_pool(pool: Option<Arc<ProxyPool>>) -> HttpSegmentedBackend` (honors `Settings::proxy_pool_apply_to_http`)
  - `mega::MegaBackend::new(proxy_pool: Arc<ProxyPool>, net_watcher: Arc<NetworkChangeWatcher>) -> MegaBackend`
  - `mega::MegaBackend::with_api_base(api_base_url: String, proxy_pool: Arc<ProxyPool>, net_watcher: Arc<NetworkChangeWatcher>) -> MegaBackend`
  - `mega::MegaBackend::with_wait_on_quota(self, wait_on_quota: bool) -> Self` (default `true`: waits on `net_watcher` until IP transition or cancellation; when `false`, immediately checkpoints `PausedQuota` and returns `Err(TransferError::QuotaExceeded)`)
  - `mega::MegaBackend::resolve_folder_links(&self, url: &str) -> Result<MegaResolvedFolder, TransferError>`
  - `mega::mock_mega::MockMegaServer` (`start(cfg)` — serves Mega JSON API `a=g`/`a=f` + encrypted CDN endpoint with configurable `quota_509_after_bytes: Option<usize>`, `file_url()`, `api_url()`, `clear_quota_509()`) and `mega::mock_mega::MockHttpProxy` (`start_always_509()`, `start_forwarding()`, `url()`) for deterministic end-to-end proxy failover testing!

- [ ] **Step 1: Add `TransferEvent::PausedQuota` to `backend.rs` and `[[test]] name = "mega_engine" required-features = ["test-utils"]` to `crates/engine/Cargo.toml`**

- [ ] **Step 2: Write the failing Mega engine integration tests**

Create `crates/engine/tests/mega_engine.rs`:
```rust
use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadState, NewDownload, NewPackage};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest};
use observerdl_engine::mega::mock_mega::{MockMegaConfig, MockMegaServer, MockHttpProxy};
use observerdl_engine::mega::MegaBackend;
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::ProxyPool;
use observerdl_engine::throttle::SpeedLimiter;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_mega_parallel_encrypted_download_verifies_sha256_and_mac() {
    let plaintext: Vec<u8> = (0..(3 * 1024 * 1024)).map(|i| ((i * 37) % 251) as u8).collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "archive-track.flac".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "mega".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.file_url(), filename: "pending".into(), backend: BackendKind::Mega, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(server.api_url(), ProxyPool::empty(), NetworkChangeWatcher::start().unwrap());
    let out = backend
        .run(
            TransferRequest { id: dl, url: server.file_url(), dest_dir: dir.path().into(), filename: None, max_connections: 4, min_split_bytes: 512 * 1024, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(out.file_name().unwrap(), "archive-track.flac");
    assert_eq!(Sha256::digest(&std::fs::read(&out).unwrap()), Sha256::digest(&plaintext));
}

#[tokio::test]
async fn test_mega_509_pauses_quota_and_resumes_on_network_change() {
    let plaintext: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| ((i * 19) % 247) as u8).collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "quota.bin".into(),
        plaintext: plaintext.clone(),
        quota_509_after_bytes: Some(512 * 1024),
        ..Default::default()
    })
    .await;

    let watcher = NetworkChangeWatcher::start().unwrap();
    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "q".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.file_url(), filename: "quota.bin".into(), backend: BackendKind::Mega, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher_trigger = watcher.clone();
    let server_reset = server.clone();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, TransferEvent::PausedQuota) {
                server_reset.clear_quota_509();
                watcher_trigger.notify_for_test();
                break;
            }
        }
    });

    let backend = MegaBackend::with_api_base(server.api_url(), ProxyPool::empty(), watcher);
    let out = backend
        .run(
            TransferRequest { id: dl, url: server.file_url(), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 512 * 1024, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(Sha256::digest(&std::fs::read(&out).unwrap()), Sha256::digest(&plaintext));
    assert_eq!(db.get_download(dl).unwrap().unwrap().state, DownloadState::Completed);
}

#[tokio::test]
async fn test_mega_509_rotates_through_byo_proxy_pool_without_pausing() {
    let plaintext: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| ((i * 11) % 251) as u8).collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "proxied.bin".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;

    // Proxy 1 returns HTTP 509 (exhausted IP); Proxy 2 forwards cleanly to MockMegaServer
    let proxy_509 = MockHttpProxy::start_always_509().await;
    let proxy_ok = MockHttpProxy::start_forwarding().await;
    let pool = ProxyPool::from_raw_urls(&[proxy_509.url(), proxy_ok.url()], Duration::from_secs(30)).unwrap();

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "p".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.file_url(), filename: "proxied.bin".into(), backend: BackendKind::Mega, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(server.api_url(), pool.clone(), NetworkChangeWatcher::start().unwrap())
        .with_wait_on_quota(false);
    let out = backend
        .run(
            TransferRequest { id: dl, url: server.file_url(), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 512 * 1024, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(Sha256::digest(&std::fs::read(&out).unwrap()), Sha256::digest(&plaintext));
    assert_eq!(pool.healthy_count(), 1, "509 proxy must be benched in cooldown");
    while let Ok(ev) = rx.try_recv() {
        assert!(!matches!(ev, TransferEvent::PausedQuota), "healthy backup proxy should prevent PausedQuota");
    }
}
```
Also add a test verifying `HttpSegmentedBackend::with_proxy_pool(Some(pool))` routes through a healthy proxy when enabled.

- [ ] **Step 3: Run test to verify it fails**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-engine --features test-utils --test mega_engine'`
Expected: FAIL with missing `MegaBackend` / `mock_mega` / `PausedQuota`.

- [ ] **Step 4: Implement `mega/mock_mega.rs`, `mega/mod.rs` (`MegaBackend`), and optional proxy pool support in `http/mod.rs`**

- `MegaBackend`:
  - Uses `.no_gzip().no_deflate()` on both direct and proxied `reqwest::Client` instances.
  - Resolves public file (`MegaLink::File`) or folder child (`MegaLink::FolderChild`) via `MegaApiClient`.
  - Validates `.part` file length matches `resolved.size` before resuming saved segments; otherwise resets cleanly from byte 0.
  - Streams each segment via Mega's chunk URL (`<download_url>/<start>-<end>` or `Range: bytes=start-end` — support standard `Range: bytes=start-end` on Mega CDN URLs, matching Mega's HTTP CDN), decrypting each incoming buffer in-place via `decrypt_ctr_at_offset(&key.aes_key, &key.nonce, current_offset, &mut buf)` BEFORE `writer.write_at(current_offset, &buf)`.
  - Preserves M1's snapshot-before-flush checkpoint invariant (`scheduler.snapshot()` → `writer.flush_all()?` → `db.save_segments(...)`).
  - On HTTP `509` (or proxy transport stall): if a `ProxyLease` was used, call `proxy_pool.report_quota_or_stall(lease.id(), None)`, requeue remaining segment bytes, and acquire the next healthy proxy. When no healthy proxy exists (or pool is empty), cancel active workers, flush & checkpoint SQLite, update DB state to `DownloadState::PausedQuota`, emit `TransferEvent::PausedQuota`, and either wait on `net_watcher.subscribe()` (breaking on `ctx.cancel` → `Err(TransferError::Cancelled)`) before re-resolving a fresh Mega CDN URL and resuming from checkpoint, or return `Err(TransferError::QuotaExceeded)` when `wait_on_quota == false`.
  - After all bytes finish, drop `PartFileWriter`, run `MegaMacVerifier::verify_file(&part_path, &key.aes_key, &key.nonce, &key.meta_mac)` (returning `TransferError::Network("Mega MAC verification failed")` on mismatch without finalizing corrupt data), then call `PartFileWriter::finalize_rename`.
- `http/mod.rs`: Add `HttpSegmentedBackend::with_proxy_pool(pool: Option<Arc<ProxyPool>>)`; when `Some(pool)` and `!pool.is_empty()`, acquire a healthy proxy per request (benching on `509`/transport error and falling back to next healthy proxy).

- [ ] **Step 5: Run tests and clippy**

Run tests inside sandbox + clippy with `BypassSandbox: true`:
- `cargo test -p observerdl-engine --features test-utils`
- `cargo test -p observerdl-engine`
- `cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (all engine tests green, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/engine/ Cargo.lock
git commit -m "feat(engine): add native MegaBackend with AES-CTR, 509 proxy rotation, and IP-change resume"
```

---

### Task 4: `crates/engine` — Archive Detection, Multi-Part Grouping & Safe `.zip` / `.7z` / `.rar` Extraction

**Files:**
- Modify: `crates/engine/Cargo.toml`, `crates/engine/src/lib.rs`
- Create: `crates/engine/src/archive/detect.rs`, `crates/engine/src/archive/extract.rs`, `crates/engine/src/archive/mod.rs` (exports)
- Test: `crates/engine/tests/archive_extract.rs`

**Interfaces:**
- Consumes: `observerdl_core::sanitize::{resolve_safe_child_path, sanitize_filename, to_windows_long_path}`
- Produces:
  - `archive::detect::ArchiveKind` (`Zip`, `SevenZip`, `Rar`)
  - `archive::detect::ArchiveSet { kind: ArchiveKind, stem: String, entry_volume: PathBuf, all_volumes: Vec<PathBuf>, missing_volumes: Vec<String> }`
  - `archive::detect::detect_archive_sets(paths: &[PathBuf]) -> Vec<ArchiveSet>` (groups single `.zip`/`.7z`/`.rar` and multi-part `.part1.rar`+`.part2.rar`, `.rar`+`.r00`, `.7z.001`+`.7z.002`, `.zip.001`+`.zip.002`; reports any gaps or missing part 1 in `missing_volumes`)
  - `archive::extract::ArchiveError` (`PasswordRequired`, `WrongPassword`, `IncompleteVolumes(Vec<String>)`, `PathTraversal(String)`, `Corrupt(String)`, `Io(String)`)
  - `archive::extract::ExtractOptions { dest_dir: PathBuf, password: Option<String>, delete_archives_after_extract: bool }`
  - `archive::extract::ExtractResult { output_dir: PathBuf, extracted_files: Vec<PathBuf>, deleted_volumes: Vec<PathBuf> }`
  - `archive::extract::extract_archive_set(set: &ArchiveSet, opts: &ExtractOptions) -> Result<ExtractResult, ArchiveError>`

- [ ] **Step 1: Add `zip` (`default-features = false, features = ["deflate", "bzip2", "aes-crypto", "zstd"]`), `sevenz-rust2` (`features = ["aes256"]`), `unrar`, and dev-dep `crc32fast` to `crates/engine/Cargo.toml`**

Fetch crates (`cargo fetch` with `BypassSandbox: true` if needed).

- [ ] **Step 2: Write the failing archive detection & extraction tests**

Create `crates/engine/tests/archive_extract.rs`:
- `test_detect_single_and_multipart_archive_sets`: asserts `.part1.rar` + `.part2.rar` + `.part3.rar` group into 1 `ArchiveSet` (`missing_volumes` empty), missing `.part2.rar` populates `missing_volumes`, `.7z.001` + `.7z.002` group with `.7z.001` as `entry_volume`, legacy `.rar` + `.r00` + `.r01` group cleanly, and non-archive `.mp4`/`.flac` files are ignored.
- `test_zip_extract_smart_subfolder_vs_single_top_dir`: loose files (`a.txt`, `b.txt`) extract into `<dest>/<stem>/`; an archive where every entry shares one top-level folder (`Album/01.txt`) extracts directly into `<dest>/Album/01.txt`.
- `test_zip_slip_rejected_and_encrypted_archive_never_deleted`:
  1. Build a raw `.zip` containing an entry named `../../escape.txt` (and another with `CON.txt`); call `extract_archive_set` with `delete_archives_after_extract: true` → asserts `Err(ArchiveError::PathTraversal(_))`, asserts `escape.txt` does NOT exist outside `dest_dir`, and asserts the `.zip` file was NOT deleted!
  2. Build an AES-encrypted `.zip` with password `"hunter2"`; call with `password: None, delete_archives_after_extract: true` → asserts `Err(ArchiveError::PasswordRequired)` and `.zip` still exists; call with `password: Some("wrong")` → asserts `Err(ArchiveError::WrongPassword)` and `.zip` still exists; call with `password: Some("hunter2")` → asserts `Ok(res)`, extracted file content matches, and `.zip` IS deleted (`res.deleted_volumes.len() == 1`).
- `test_7z_and_minimal_rar4_extract_cleanly`: builds a valid `.7z` via `sevenz-rust2` and a minimal valid STORE RAR4 archive (7-byte `Rar!\x1a\x07\x00` signature + CRC16 main header + STORE file header with `crc32fast` + payload + EOF) in a test helper; verifies both extract byte-exact! Also tests an encrypted-flag RAR4 file header returns `Err(ArchiveError::PasswordRequired)` without deleting the `.rar`.

- [ ] **Step 3: Run test to verify it fails**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-engine --test archive_extract'`
Expected: FAIL with unresolved `archive` module.

- [ ] **Step 4: Implement `archive/detect.rs` and `archive/extract.rs`**

- `detect.rs`: Case-insensitive matching for `.part(\d+).rar`, `.rar` + `.r(\d{2})`, `.7z.(\d{3})`, `.zip.(\d{3})`, and standalone `.zip`/`.7z`/`.rar`. Verify contiguous numbering from volume 1 (or `.rar` + `.r00`); any gap populates `missing_volumes`.
- `extract.rs`:
  - Reject immediately with `ArchiveError::IncompleteVolumes` if `!set.missing_volumes.is_empty()`.
  - Two-pass inspection (or header inspection before writing) to determine single-top-level-dir vs. subfolder target, reject any symlink entry (`is_symlink`) or entry whose path contains `..` / root / Windows drive prefix (returning `ArchiveError::PathTraversal`), and sanitize every path segment via `resolve_safe_child_path`.
  - For multi-volume `.7z.001` / `.zip.001`, chain volumes through a lightweight sequential `Read + Seek` multi-volume reader so `sevenz-rust2` and `zip` read multi-part `.001/.002` sets natively!
  - For `.rar`, pass `entry_volume` to `unrar::Archive::with_password` / `Archive::new` (`unrar` handles `.part1.rar` and `.r00` multi-volume chains natively!), validating every entry path BEFORE calling `extract_to`, and mapping `ERAR_MISSING_PASSWORD` / `ERAR_BAD_PASSWORD` cleanly to `PasswordRequired` / `WrongPassword`.
  - Only after extraction returns `Ok`, if `opts.delete_archives_after_extract` is `true`, remove every path in `set.all_volumes` (via `to_windows_long_path`).

- [ ] **Step 5: Run tests and clippy**

Run tests inside sandbox + clippy with `BypassSandbox: true`:
- `cargo test -p observerdl-engine --test archive_extract`
- `cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (all archive tests green, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/engine/ Cargo.lock
git commit -m "feat(engine): add multi-part archive detection and safe zip/7z/rar extractor"
```

---

### Task 5: `crates/core` & `crates/engine` — Package Post-Processor (Auto-Extract Lifecycle & Password-Retry State)

**Files:**
- Modify: `crates/core/src/db.rs`, `crates/engine/src/archive/mod.rs`
- Test: `crates/engine/tests/package_postprocess.rs`

**Interfaces:**
- Consumes: Task 4 (`archive::{detect, extract}`), `observerdl_core::db::Database`
- Produces:
  - `observerdl_core::db::Database::list_downloads_for_package(&self, package_id: PackageId) -> anyhow::Result<Vec<DownloadRecord>>`
  - `archive::PackageExtractOutcome` (`SkippedNotEnabled`, `WaitingForIncompleteDownloads { remaining: usize }`, `NoArchivesFound`, `Extracted(Vec<ExtractResult>)`, `PasswordNeeded { archive_name: String, wrong_password: bool }`, `IncompleteVolumes(Vec<String>)`)
  - `pub async fn archive::process_completed_package(db: &Database, package_id: PackageId, delete_archives: bool, password: Option<&str>) -> Result<PackageExtractOutcome, TransferError>`

- [ ] **Step 1: Write the failing package post-processor tests**

Create `crates/engine/tests/package_postprocess.rs`:
- `test_multipart_package_waits_for_all_volumes_before_extracting`: creates a package with `auto_extract: true` and 2 download rows (`bundle.7z.001` = `Completed`, `bundle.7z.002` = `Downloading`); asserts `process_completed_package` returns `WaitingForIncompleteDownloads { remaining: 1 }` without touching disk; then marks `bundle.7z.002` as `Completed` and re-runs `process_completed_package` → asserts `Extracted` and payload matches!
- `test_encrypted_package_transitions_to_password_needed_and_retries_cleanly`: creates a package containing an encrypted `.zip` (`password = "secret123"`), `delete_archives = true`; first call (`password: None`) transitions the download row to `DownloadState::PasswordNeeded`, returns `PasswordNeeded { wrong_password: false, .. }`, and leaves the `.zip` intact on disk; second call with `Some("bad")` stays `PasswordNeeded { wrong_password: true, .. }` with `.zip` intact; third call with `Some("secret123")` transitions row to `DownloadState::Completed`, extracts payload, and deletes the `.zip`!
- `test_auto_extract_disabled_skips_archives`: package with `auto_extract: false` returns `SkippedNotEnabled` and leaves `.zip` untouched.

- [ ] **Step 2: Run test to verify it fails**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-engine --test package_postprocess'`
Expected: FAIL with missing `list_downloads_for_package` and `process_completed_package`.

- [ ] **Step 3: Implement `Database::list_downloads_for_package` and `archive::process_completed_package`**

- `db.rs`: Add `list_downloads_for_package(&self, package_id: PackageId) -> anyhow::Result<Vec<DownloadRecord>>` ordering by `id ASC`.
- `archive/mod.rs`: Fetch `PackageRecord` + `list_downloads_for_package`. If `!pkg.auto_extract` (when `password.is_none()`), return `SkippedNotEnabled`. Count rows not in `{Completed, PasswordNeeded}`; if `> 0`, return `WaitingForIncompleteDownloads`. Detect archive sets from existing files (`pkg.dest_dir.join(&dl.filename)`). Transition archive rows to `DownloadState::Extracting`, run `extract_archive_set` inside `tokio::task::spawn_blocking` so callers never block Tokio workers, then transition rows to `Completed`, `PasswordNeeded` (with clear error note), or `Failed`.

- [ ] **Step 4: Run tests and clippy**

Run tests inside sandbox + clippy with `BypassSandbox: true`:
- `cargo test -p observerdl-core`
- `cargo test -p observerdl-engine --test package_postprocess`
- `cargo clippy --workspace --all-targets --features observerdl-engine/test-utils -- -D warnings`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```powershell
git add crates/core/ crates/engine/
git commit -m "feat(engine): add package archive post-processor with PasswordNeeded retry lifecycle"
```

---

### Task 6: `crates/cli` & `vault/` — CLI Mega/Proxy/Extract Wiring, E2E Tests & Obsidian Vault Sync

**Files:**
- Modify: `crates/cli/Cargo.toml` (add `zip` with `deflate`+`aes-crypto` to `[dev-dependencies]` for encrypted-zip E2E test), `crates/cli/src/main.rs`, `crates/cli/tests/cli_e2e.rs`
- Modify: `vault/01-Architecture/Architecture.canvas`, `vault/01-Architecture/Mega-Protocol.md`, `vault/02-Resolvers/Mega.md`, `vault/04-Build-Log/{v1-Milestones.md,M2-Mega-Proxy-Pool.md,M4-Browser-Bridge-Extractor.md,M5-Observer-OS-UI-Release.md}`

**Interfaces:**
- Consumes: `observerdl_core::{dpapi, settings::Settings}`, `observerdl_engine::{proxy::ProxyPool, netwatch::NetworkChangeWatcher, mega::MegaBackend, archive::process_completed_package}`
- Produces:
  - `observerdl-cli download <url>` auto-detecting Mega public file/folder links (loading DPAPI proxy pool from `Settings::encrypted_proxies`, running `MegaBackend` for Mega files/folders and `HttpSegmentedBackend` with optional proxy pool when `settings.proxy_pool_apply_to_http` is enabled), plus optional `--auto-extract` / `--delete-archives` flags that invoke `process_completed_package` on completion.
  - `observerdl-cli proxies list | add <url> | clear` (persists DPAPI-encrypted proxy URLs in `settings.json`, prints redacted URLs only).
  - `observerdl-cli extract <package_id> [--password <pw>] [--delete-archives]` (runs `process_completed_package` to extract or unlock a `PasswordNeeded` package).

- [ ] **Step 1: Add failing CLI E2E tests to `crates/cli/tests/cli_e2e.rs`**

Add two new E2E tests using `--data-dir <tempdir>`:
- `test_cli_proxies_masks_password_and_persists_dpapi`: runs `observerdl-cli --data-dir <dir> proxies add socks5://bob:my-secret-pw@127.0.0.1:1080`, verifies `settings.json` does NOT contain `my-secret-pw`, runs `proxies list` and asserts stdout contains `<redacted>` and NOT `my-secret-pw`, then runs `proxies clear` and asserts empty list.
- `test_cli_download_zip_and_extract_with_password_e2e`: serves an AES-encrypted `.zip` from `MockHttpServer`, runs `observerdl-cli --data-dir <dir> download <url> --output-dir <out> --auto-extract` (exits cleanly with `PasswordNeeded` state in `status`), then runs `observerdl-cli --data-dir <dir> extract 1 --password secret --delete-archives` and asserts extracted plaintext matches and source `.zip` is removed.

- [ ] **Step 2: Run CLI E2E tests to verify new tests fail**

Run: `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test -p observerdl-cli --test cli_e2e'`
Expected: FAIL because `proxies`, `extract`, and `--auto-extract` do not exist yet.

- [ ] **Step 3: Implement CLI subcommands & sync Obsidian `vault/`**

- `crates/cli/src/main.rs`: Add `Proxies` (`List`, `Add { url }`, `Clear`), `Extract { package_id, password, delete_archives }`, and `--auto-extract` / `--delete-archives` on `Download`. Auto-select `MegaBackend` when `MegaLink::parse(&url).is_ok()` (for `MegaLink::Folder`, resolve folder tree into a single package and download each `MegaFolderEntry` sequentially/cleanly into its relative subfolder). Wire `TransferEvent::PausedQuota` to a clear plain-English status line.
- `vault/`:
  - Update `vault/01-Architecture/Architecture.canvas` (move `TransferBackend` trait label from `core` node to `engine` node, verifying valid JSON Canvas 1.0).
  - Update `vault/01-Architecture/Mega-Protocol.md` and `vault/02-Resolvers/Mega.md` (`status: implemented`, document exact AES-CTR offset math, chunk MAC verification, `509` proxy rotation, and Win32 IP Helper watcher).
  - Align `vault/04-Build-Log/{v1-Milestones.md,M2-Mega-Proxy-Pool.md,M4-Browser-Bridge-Extractor.md,M5-Observer-OS-UI-Release.md}` to the 5-milestone roadmap (M2 = Mega + Proxy Pool + Archive Extractor marked `completed`, M3 = Lua + `yt-dlp`, M4 = Observer OS UI, M5 = Browser Bridge + Release) so `Roadmap.base` and `vault_integrity` stay 100% consistent.

- [ ] **Step 4: Run full workspace verification**

Run inside sandbox:
- `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test --workspace --all-features'`
- `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo test --workspace'`
Run with `BypassSandbox: true`:
- `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo clippy --workspace --all-targets --all-features -- -D warnings'`
- `cmd.exe /c '"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo clippy --workspace --all-targets -- -D warnings'`
Expected: PASS (all tests including `vault_integrity` green, 0 clippy warnings).

- [ ] **Step 5: Commit**

```powershell
git add crates/cli/ vault/
git commit -m "feat(cli,vault): wire Mega/proxy/extract CLI commands and sync Obsidian M2 notes"
```
