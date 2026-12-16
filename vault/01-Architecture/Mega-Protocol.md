---
type: architecture
milestone: M2
status: planned
---

# Mega Protocol

Part of [[System-Overview]] | Hoster notes: [[Mega]] | Decision context: [[ADR-002-custom-engine-over-aria2]].

## Public Links & Metadata Decryption

- Supports public file links (`#!<id>!<key>` and `/file/<id>#<key>`) and public folder trees (`/folder/<id>#<key>`).
- Folder metadata is decrypted client-side and grouped into an expandable package tree in LinkGrabber so users preview real filenames and sizes before downloading.

## Streaming AES-128-CTR Offset Math

- Mega file chunks are encrypted with AES-128-CTR using the URL fragment key and nonce.
- By deriving the exact 16-byte CTR counter from the byte offset, workers decrypt arbitrary aligned chunks independently in parallel and resume without re-downloading prior segments.
- Final MAC verification validates file integrity upon completion.

## `509` Quota Handling & Auto-Resume

- **Default (no proxies):** On HTTP `509` bandwidth limit, the transfer transitions to `Paused — Mega quota` with zero lost bytes.
- **Local IP/VPN change detection:** Watches Windows local network interface and route events via the Win32 IP Helper API (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) rather than polling external IP lookup services.
- **BYO proxy pool (optional):** When user-supplied HTTP/SOCKS5 proxies are enabled, a `509` or stall benches the exhausted proxy for a cooldown window and retries the chunk on the next healthy proxy. Proxy `user:pass` secrets are encrypted at rest via Windows DPAPI (`CryptProtectData`).
