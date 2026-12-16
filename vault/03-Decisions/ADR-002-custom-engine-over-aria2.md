---
type: adr
status: accepted
date: 2026-12-16
---

# ADR-002: Custom Rust Transfer Engine over Bundled aria2c

Part of [[00-Home]] | Engine specs: [[HTTP-Engine]], [[Mega-Protocol]].

## Context

Bundling `aria2c` behind JSON-RPC would provide segmented HTTP and BitTorrent quickly, but ObserverDL's core v1 differentiator is first-class public Mega support with streaming client-side AES-128-CTR decryption, clean `509` bandwidth-limit pauses, Win32 local IP-change auto-resume, and per-chunk BYO proxy-pool rotation.

## Decision

Implement a native Rust transfer engine (`crates/engine`) behind a clean `TransferBackend` trait (`HttpSegmentedBackend`, `MegaBackend`, `YtDlpBackend` in v1; `TorrentBackend` deferred to Phase 2), rather than wrapping `aria2c`.

## Consequences

- Full control over dynamic work-stealing HTTP segmentation, straight-to-disk NTFS sparse `.part` writes, and SQLite WAL flush checkpoints.
- Native streaming AES-128-CTR decryption at exact chunk offsets without running a fragile local decrypting proxy bridge in front of `aria2c`.
- Clean per-chunk proxy cooldowns on HTTP `509` or stalls, and zero external daemon lifecycle / JSON-RPC failure modes on Windows.
- BitTorrent support is intentionally deferred to Phase 2 behind the `TransferBackend` seam.
