---
type: milestone
milestone: M3
status: completed
plan: "2026-12-17-m3-lua-resolvers-media"
---

# M3: Sandboxed Lua Resolvers & On-Demand Media Tools

See [[v1-Milestones]], [[Lua-Resolvers]], and [[Resolvers.base]].

## Deliverables

- Locked-down `mlua 0.10` sandbox (`crates/resolvers/src/sandbox.rs`): only `table`/`string`/`utf8`/`math` stdlibs, nil'd risky globals, 16 MiB memory cap, 1,000,000-instruction hook budget, and Rust HTTP helpers (`ctx.http_get`, `ctx.http_post`, `json_decode`, `html_select`, `regex_captures`) enforcing HTTPS-only transport, 5-redirect cap with scheme re-validation, 4 MiB body cap, and a 32-request per-call budget.
- Resolver registry (`ResolverRegistry`) with compile-time embedded baseline scripts + manifest and verified newer user bundles from `resolvers_dir()`; tampered/malformed installed bundles fall back to embedded, with script SHA-256 and `meta.id` checks.
- Ed25519-signed bundle updater (`BundleUpdater` + `bundle-signer` helper): detached signature over raw manifest bytes (hex or raw), strict manifest validation (HTTPS-only tool URLs, LGPL-only `ffmpeg_lgpl`), in-memory `.tar.gz` validation (regular files only, safe paths, 512 KiB script cap, checksums, no extras/dupes/missing scripts), staged atomic directory swap with rollback and no staging leftovers on failure.
- First-party v1 resolvers (embedded + bundled): [[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], and [[1Fichier]] with real HTTP/JSON/HTML flows and typed failures.
- On-demand checksum-verified `yt-dlp` + LGPL `ffmpeg` manager (`MediaToolManager`): PATH-first resolution with injectable `path_env` for tests, `tools_dir` fallback with origin tracking, streaming bounded download, SHA-256 verification before atomic placement, LGPL license guard, and `ffmpeg.exe` extraction from the LGPL zip.
- `YtDlpBackend` (`TransferBackend`, `BackendKind::YtDlp`): `--dump-single-json` probing, `best` / `1080p` / `720p` / `audio` presets, streaming progress checkpoints via `Database::save_segments` + `TransferEvent::Progress`, and `CancellationToken` process termination.
- CLI wiring (`observerdl-cli`): `resolvers list | update [--source-url]`, `resolve <url>`, `tools status | install [--source-url]`, `download` hoster auto-routing through `ResolverRegistry` → `HttpSegmentedBackend` (resolver headers mapped to ephemeral `Referer`/`User-Agent`/`Cookie`), and video routing via `YtDlpBackend` (`--ytdlp [PATH]` / matched hosts, `--format` preset); `ResolvedPaths` exposes `resolvers_dir`/`tools_dir`.
- Debug-build-only test overrides (`OBSERVERDL_TEST_RESOLVER_PUBKEY`, `OBSERVERDL_TEST_HTTP_REWRITE`) for offline CLI E2E tests; release builds always use the compiled-in Ed25519 key and HTTPS-only transport. Automatic update checks remain off by default.

## Verification

- `cargo test --workspace --all-features` (includes `sandbox_safety`, `bundle_updater`, `hoster_fixtures`, `tools_manager`, `ytdlp_backend`, `cli_e2e`, and `vault_integrity`)
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo clippy --workspace --all-targets -- -D warnings`
