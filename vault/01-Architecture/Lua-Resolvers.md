---
type: architecture
milestone: M3
status: planned
---

# Lua Resolvers & On-Demand Media Tools

Part of [[System-Overview]] | Decision context: [[ADR-003-lua-resolver-sandbox]] | Tracked in [[Resolvers.base]].

## Locked-Down `mlua` Sandbox

- No filesystem, OS, process-spawning, `io`, or FFI libraries exposed to scripts.
- Strict per-call memory and instruction budgets terminate runaway or infinite loops.
- All outbound HTTP goes through Rust host helpers enforcing HTTPS-only transport, redirect limits, and response-body size caps.

## Resolver Script Contract

Each hoster script exposes:
- `meta`: `{ id, version, domains }`
- `can_handle(url) -> bool`
- `resolve(url, ctx) -> Items | Error`

Returns structured items (`filename`, optional `size`, direct `url`, required headers, optional group/folder name) or a typed failure: `Offline`, `LoginRequired`, `CaptchaRequired`, `RateLimited`, or `Unsupported`.

## Signed Bundle Updates

- **Offline baseline:** First-party Lua scripts (`resolvers/`) are embedded in the binary at compile time so fresh installs work offline.
- **GitHub Releases updates:** Updates fetch `resolvers-bundle.tar.gz` + `.sig`, verified against a compiled-in Ed25519 public key before extracting to the user data directory.
- **Update policy:** Automatic checks are **off by default** (opt-in in Settings), alongside a manual *Check for Updates* action.

## On-Demand `yt-dlp` & LGPL `ffmpeg`

- The base app remains lean (~15 MB). Existing `PATH` copies of `yt-dlp` and `ffmpeg` are honored automatically.
- Otherwise, Settings or adding a video URL offers a one-click download pinned to SHA-256 checksums in the signed manifest (refusing GPL `ffmpeg` builds to preserve MIT + LGPL license hygiene).
