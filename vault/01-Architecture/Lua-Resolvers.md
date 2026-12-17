---
type: architecture
milestone: M3
status: implemented
---

# Lua Resolvers & On-Demand Media Tools

Part of [[System-Overview]] | Decision context: [[ADR-003-lua-resolver-sandbox]] | Tracked in [[Resolvers.base]].

## Locked-Down `mlua` Sandbox

- Implemented in `crates/resolvers/src/sandbox.rs` with `mlua 0.10` (`lua54`, vendored, serialize).
- Only `table`, `string`, `utf8`, and `math` standard libraries are opened; `io`, `os`, `debug`, `package`, `require`, `dofile`, `loadfile`, `load`, `ffi`, `jit`, `collectgarbage`, `getfenv`, and `setfenv` are nil'd out.
- Each script call runs in a fresh VM with a **16 MiB** memory cap and a **1,000,000** instruction budget enforced by an instruction hook; `pcall` and `xpcall` are wrapped in Rust so scripts cannot catch or swallow instruction-budget or memory-limit termination.
- All outbound HTTP goes through Rust host helpers (`ctx.http_get`, `ctx.http_post`) enforcing HTTPS-only transport, a 5-redirect manual cap with scheme re-validation and cross-origin `Authorization`/`Cookie`/`Proxy-Authorization` stripping, a 4 MiB response-body cap, and a 32-request per-call budget. Plain `http://` is only accepted for loopback test hosts with explicit test opt-in.

## Resolver Script Contract

Each hoster script exposes:
- `meta`: `{ id, version, domains }`
- `can_handle(url) -> bool`
- `resolve(url, ctx) -> Items | Error`

`ctx` helpers: `http_get(url, headers?)`, `http_post(url, body, headers?)` returning `{ ok, status, body, url, headers }` (lowercased header keys), `json_decode(str)`, `html_select(html, selector)`, and `regex_captures(pattern, text)`.

Returns structured items (`filename`, optional `size`, direct `url`, required headers, optional group/folder name) or a typed failure: `Offline`, `LoginRequired`, `CaptchaRequired`, `RateLimited`, or `Unsupported`. Filenames and group names are sanitized with `sanitize_filename`, item URLs must be `http`/`https`, and headers are validated. First-party implementations: [[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], and [[1Fichier]].

## Signed Bundle Updates

- **Offline baseline:** First-party Lua scripts (`resolvers/`) and `resolvers/manifest.json` are embedded in the binary at compile time so fresh installs work offline.
- **GitHub Releases updates:** `BundleUpdater` fetches `manifest.json`, `manifest.json.sig`, and `resolvers-bundle.tar.gz` from GitHub Releases (`DEFAULT_BUNDLE_BASE_URL`), verifies the detached Ed25519 signature against the release public key injected via `OBSERVERDL_RESOLVER_PUBKEY_HEX` (unconditionally rejecting unprovisioned builds and well-known RFC 8032 / all-zero-seed test keys), validates the archive entirely in memory (16 MiB decompressed tar cap, 256 entry cap, regular files only, safe relative paths, per-script 512 KiB cap, SHA-256 checks, no extras/dupes/missing scripts, and full Lua sandbox compilation + `meta.id` checks), then stages and atomically swaps into `resolvers_dir()`.
- **Registry:** `ResolverRegistry` loads the embedded baseline and applies a newer verified user bundle; malformed or tampered installed bundles fall back cleanly to the embedded baseline. Script `meta.id` must match the manifest id and script hashes are verified.
- **Update policy:** Automatic checks are **off by default** (`Settings::auto_check_updates = false`), alongside manual `observerdl-cli resolvers update [--source-url <url>]` / Settings *Check for Updates*.

## On-Demand `yt-dlp` & LGPL `ffmpeg`

- The base app remains lean (~15 MB). Existing `PATH` copies of `yt-dlp` and `ffmpeg` are honored automatically via `MediaToolManager` (PATH first, then `tools_dir()`/`tools/`).
- Otherwise, Settings or adding a video URL offers a one-click download pinned to SHA-256 checksums in the signed manifest (`tools install`). Downloads stream with a byte cap, verify SHA-256 before atomically moving into place, extract `ffmpeg.exe` from the LGPL zip, and refuse GPL or GPL+LGPL `ffmpeg` builds to preserve MIT + LGPL license hygiene.
- `YtDlpBackend` implements `observerdl_engine::backend::TransferBackend` (`BackendKind::YtDlp`): `probe_formats` (`--dump-single-json` with `CancellationToken` support and available-preset detection), `http`/`https` URL validation + `--` option-injection guard, `best` / `1080p` / `720p` / `audio` presets, throttled streaming progress checkpoints and finalized filename persistence in SQLite, and `CancellationToken` process termination.
- CLI wiring: `observerdl-cli resolvers list | update`, `resolve <url>`, `tools status | install`, plus `download` hoster auto-routing (resolver item headers map to ephemeral `Referer`/`User-Agent`/`Cookie` request headers) and video routing (`--ytdlp` / matched hosts, `--format` preset).
