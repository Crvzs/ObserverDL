---
type: architecture
milestone: M2
status: implemented
---

# Mega Protocol

Part of [[System-Overview]] | Hoster notes: [[Mega]] | Decision context: [[ADR-002-custom-engine-over-aria2]].

## Public Links & Metadata Decryption

- Supports public file links (`#!<id>!<key>` and `/file/<id>#<key>`), public folder trees (`/folder/<id>#<key>`, `#F!<id>!<key>`, and targeted `/file/<node>` / `/folder/<node>` sub-selections), and internal `mega-node://<folder>/<node>#<key32>` child references.
- Folder trees (`a=f` JSON RPC) are decrypted client-side using AES-128-ECB node keys and AES-128-CBC (`MEGA{"n":"..."}`) node attributes, with every path segment sanitized against traversal and Windows reserved names before staging as a single package.

## Streaming AES-128-CTR Offset Math & Chunk MAC Verification

- **Key unfolding:** The 32-byte raw file key unfolds into `aes_key = raw[0..16] ^ raw[16..32]`, 64-bit `nonce = raw[16..24]`, and expected 64-bit `meta_mac = raw[24..32]`.
- **Random-access AES-128-CTR:** Uses `Ctr64BE<Aes128>` initialized with the 16-byte IV `[nonce (8B) || 0u64 (8B)]` and sought directly via `cipher.seek(byte_offset)`. Workers decrypt arbitrary byte ranges in parallel (`Range: bytes=start-end`) and resume from `.part` checkpoints without re-downloading prior segments.
- **Chunked CBC-MAC verification:** Upon segment completion, `MegaMacVerifier` streams the `.part` file across Mega's progressive chunk schedule (`128 KiB, 256 KiB, 384 KiB, 512 KiB, 640 KiB, 768 KiB, 896 KiB`, then steady `1 MiB` chunks). Each chunk is MACed with AES-128-CBC starting from `[nonce || nonce]`, folded into the running `meta_mac` via `XOR` + AES block encrypt, and reduced to 8 bytes (`meta_mac[0..4] ^ meta_mac[4..8]` and `meta_mac[8..12] ^ meta_mac[12..16]`) to verify against `key.meta_mac` before atomic rename.

## `509` Quota Handling, Proxy Rotation & Auto-Resume

- **BYO proxy pool:** When user-supplied `http`/`https`/`socks5`/`socks5h` proxies are configured (stored DPAPI-encrypted via `CryptProtectData` in `settings.json`), `ProxyPool` leases healthy proxies round-robin. An HTTP `509` response or transport stall benches that proxy into cooldown and retries the range on the next healthy proxy without pausing the download.
- **Default / exhausted pool (`PausedQuota`):** When no healthy proxy remains, the transfer flushes checkpoints, transitions to `PausedQuota`, and emits `TransferEvent::PausedQuota` with zero lost bytes.
- **Win32 IP Helper watcher:** `NetworkChangeWatcher` registers `NotifyIpInterfaceChange` and `NotifyRouteChange2` (debounced at 500 ms) to detect local IP/VPN/route changes without polling external services, automatically refreshing CDN URLs and resuming `PausedQuota` transfers.
