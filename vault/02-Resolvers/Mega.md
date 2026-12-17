---
type: resolver
hoster: Mega
implementation: native-rust
status: implemented
milestone: M2
last_verified: "2026-12-16"
quirks: "Streaming AES-128-CTR decryption + chunked CBC-MAC; HTTP 509 IP quota paused cleanly with Win32 IP-change auto-resume or BYO proxy pool rotation."
---

# Mega

See [[Mega-Protocol]] and [[Resolvers.base]].

## Scope (v1)

- Public single file links (`#!<id>!<key>` and `/file/<id>#<key>`).
- Public folder links (`/folder/<id>#<key>` and `#F!<id>!<key>`), including targeted node sub-links and path-sanitized relative subfolders.
- Streaming `Ctr64BE<Aes128>` offset decryption (`seek(byte_offset)` with `[nonce || 0u64]` IV) and progressive-chunk CBC-MAC (`meta_mac`) verification in `crates/engine/src/mega`.
- No Mega Pro login or persistent account cookies in v1.

## Known Quirks

- Bandwidth quota triggers HTTP `509` on API resolution or CDN chunk fetches.
- With BYO proxies configured (`Settings::encrypted_proxies`, DPAPI-protected), `ProxyPool` benches the `509`/stalled proxy for a cooldown window and rotates to the next healthy endpoint.
- Without healthy proxies, `MegaBackend` checkpoints progress as `PausedQuota` with zero lost bytes and resumes automatically when `NetworkChangeWatcher` (`NotifyIpInterfaceChange` / `NotifyRouteChange2`, 500 ms debounce) observes a local interface or route change.
