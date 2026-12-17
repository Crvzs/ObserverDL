---
type: roadmap
status: active
date: 2026-12-16
---

# ObserverDL v1 Milestones

Back to [[00-Home]]. Live table: [[Roadmap.base]].

## Milestone Breakdown

1. **[[M1-Foundation-HTTP-Engine]]** *(Completed)* — Git repository, Cargo workspace, Obsidian second-brain `vault/`, `crates/core` domain + SQLite WAL store + DPAPI + portable path boundaries, `crates/engine` dynamic segmented HTTP downloader with work-stealing, NTFS sparse `.part` writes, and mock HTTP test harness, plus headless `observerdl-cli` smoke runner.
2. **[[M2-Mega-Proxy-Pool]]** *(Completed)* — Native [[Mega-Protocol]] public file/folder decryption, streaming AES-128-CTR offset math & chunked CBC-MAC verification, HTTP `509` clean pause + Win32 local IP/route change auto-resume, DPAPI-protected BYO HTTP/SOCKS5 proxy pool, multi-part archive extractor (`.zip`, `.7z`, `.rar`) with zip-slip safety and `PasswordNeeded` handling, and CLI Mega/proxy/extract wiring.
3. **[[M3-Lua-Resolvers-Media]]** *(Completed)* — Locked-down `mlua` sandbox ([[Lua-Resolvers]]), Ed25519-signed GitHub Releases bundle loader, v1 hoster scripts ([[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], [[1Fichier]]), and on-demand checksum-verified `yt-dlp` + LGPL `ffmpeg`.
4. **[[M4-Browser-Bridge-Extractor|M4: Observer OS UI]]** *(Completed)* — [[Observer-OS-UI]] (`eframe`/`egui` + `wgpu` DX12/WARP), Observer OS theme & fonts, Grabber/Downloads/Completed/Resolvers/Settings views, collapsible detail drawer, system tray + Windows toasts, and `--screenshot` verification pipeline.
5. **[[M5-Observer-OS-UI-Release|M5: Browser Bridge & Release]]** *(Completed)* — Unpacked MV3 browser extension + `crates/native-host` named-pipe bridge ([[Browser-Bridge]]) with ephemeral session cookies, plus Inno Setup installer, portable zip, `SHA256SUMS.txt`, notices, and Winget manifest.

## M5 Completion Criteria & Verified Commands

- **Criteria met:**
  - `crates/native-host` (`observerdl_native_host` / `observerdl-native-host.exe`): 1 MiB-capped length-prefixed JSON framing, strict http/https + header validation, cookie-redacting `Debug`, volatile secret wipe/drop, per-user SID-hashed named pipe with explicit SYSTEM + current-user DACL, bounded sibling auto-launch (`--start-minimized` / `--focus-grabber`), deterministic Chromium ID derivation (`hkmpepnonfpmdgmflficndmognnfpkcp`) matching `allowed_origins`, Firefox `observerdl@crvzs.xyz` matching `allowed_extensions`, and isolated `HKCU` register/unregister/status helpers for Chrome/Edge/Brave/Firefox.
  - Live `crates/app` bridge in `Coordinator`: `Ping`/`Pong`, quiet ephemeral-cookie `CatchDownload` auto-start with `Accepted`/`BypassRequired` (401/403 + HTML login detection, 60 s one-time token) and immediate header wipe, `GrabLinks` staging + Grabber raise/focus signal, CLI `--start-minimized` / `--focus-grabber`, and Settings **BROWSER EXTENSION HOST (HKCU)** live status + register/unregister controls.
  - Unpacked MV3 extension (`extension/chromium`, `extension/firefox`, canonical `extension/shared`, `extension/README.md`): `downloads.onCreated` interception with one-time bypass map, context menu *Send to ObserverDL*, popup status/toggle/send-tab, icons and manifests validated by Rust tests.
  - Release packaging: `LICENSE`, `NOTICE`, `THIRD_PARTY.md`, `SOURCE-OFFER.md`, per-user `installer/observerdl.iss` (HKCU only, AUMID `ObserverDL.ObserverDL`, uninstall cleanup), `scripts/build-release.ps1` (4 binaries, optional resolver pubkey, `portable.flag` zip, optional Inno build, `SHA256SUMS.txt`, PowerShell parser test), `winget/Crvzs.ObserverDL/0.1.0/` multi-file manifests, and `.github/workflows/ci.yml`.
  - Offline end-to-end named-pipe tests prove cookie catch completion with zero cookie bytes in SQLite/settings/`UiSnapshot.log`/data files, 401 `BypassRequired` with token + cookie wipe, `GrabLinks` focus signal, and oversized/invalid frame rejection; vault notes synced and `vault_integrity` passing.
- **Verified commands:**
  - `cargo test --workspace --all-features`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo clippy --workspace --all-targets -- -D warnings`

## M4 Completion Criteria & Verified Commands

- **Criteria met:**
  - `crates/app` (`observerdl-app` / `observerdl`) on `eframe`/`egui` 0.32 `wgpu` with Observer OS tokens and bundled Fraunces/Archivo/Departure Mono fonts; launches with zero outbound network calls, `auto_check_updates = false`, `clipboard_watch = false`, and embedded resolver baseline loaded.
  - Full UI: left rail (Grabber, Downloads, Completed, Resolvers, Settings, + Add Links, aggregate speed, pause/resume all, speed limit), Grabber grouped packages/Mega folder tree/quality presets/media-tools CTA, Downloads segmented bars + inline `PasswordNeeded` unlock, Completed with safe `explorer.exe` open/reveal, Resolvers bundle/Lua/tools management, Settings general/archives/privacy/DPAPI proxy pool, collapsible drawer (segment map/resolver details/session log export), and paper footer.
  - Offline `CoordinatorHandle` actor wired to M1–M3 engines; archive passwords stay in memory only and are discarded after extraction; proxy URLs are displayed only via `ProxyEntry::redacted_url()` and persisted only as `protect_string` ciphertext.
  - Windows tray/toasts guarded to live interactive runs; `--screenshot` pipeline validates states and ≥800×600 viewport, rejects uniform captures, writes real RGBA PNGs for all six states, and exits 0.
  - Integration tests: `offline_coordinator` (offline startup/direct-link staging, DPAPI proxy redaction/persistence, loopback encrypted archive password flow) and `screenshot_e2e` (all six states + negative validation).
- **Verified commands:**
  - `cargo test --workspace --all-features`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo clippy --workspace --all-targets -- -D warnings`

## M3 Completion Criteria & Verified Commands

- **Criteria met:**
  - `observerdl-resolvers::sandbox`: locked-down `mlua` VM (`table`/`string`/`utf8`/`math` only), forbidden globals/libs nil'd, 16 MiB memory cap, 1,000,000-instruction hook budget, HTTPS-only manual-redirect HTTP helpers with 5-redirect/4 MiB/32-request caps, validated output sanitization, and `json_decode`/`html_select`/`regex_captures`.
  - `observerdl-resolvers::{manifest,bundle,embedded,registry}`: Ed25519 detached manifest signatures, strict manifest + archive validation, LGPL-only `ffmpeg_lgpl`, staged atomic bundle install with rollback, `ResolverRegistry` embedded baseline + verified newer user bundle fallback, and `bundle-signer` helper.
  - First-party resolvers: [[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], and [[1Fichier]] scripts verified against local fixtures with typed failures.
  - `observerdl-resolvers::tools` & `ytdlp`: PATH-first `MediaToolManager` (`tools_dir` fallback, streaming SHA-256-verified installs, LGPL guard, zip `ffmpeg.exe` extraction) and `YtDlpBackend` format probing, progress checkpoints, and cancellation.
  - `observerdl-cli`: `resolvers list | update [--source-url]`, `resolve <url>`, `tools status | install [--source-url]`, hoster/video auto-routing on `download` (`--ytdlp`, `--format`), resolver header mapping to ephemeral transfer headers, and `resolvers_dir`/`tools_dir` path resolution.
- **Verified commands:**
  - `cargo test --workspace --all-features`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo clippy --workspace --all-targets -- -D warnings`

## M2 Completion Criteria & Verified Commands

- **Criteria met:**
  - `observerdl-engine::proxy` & `observerdl-engine::netwatch`: validated HTTP/HTTPS/SOCKS5/SOCKS5h `ProxyPool` with DPAPI loading, `<redacted>` password masking, cooldown rotation, and Win32 IP Helper (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) debounced change notifications.
  - `observerdl-engine::mega`: public file/folder decryption, exact-offset `Ctr64BE<Aes128>` streaming decryption, progressive-chunk CBC-MAC (`meta_mac`) verification, `509` proxy rotation, and `PausedQuota` IP-change auto-resume.
  - `observerdl-engine::archive`: `.zip`/`.7z`/`.rar` multi-volume detection and extraction with path traversal/symlink protection, Windows reserved-name/`\\?\` handling, and `PasswordNeeded` state transitions.
  - `observerdl-cli`: Mega file/folder auto-routing, `proxies list | add | clear`, `extract <package_id> [--password] [--delete-archives]`, and `--auto-extract` / `--delete-archives` on `download`.
- **Verified commands:**
  - `cargo test --workspace --all-features`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo clippy --workspace --all-targets -- -D warnings`

## M1 Completion Criteria & Verified Commands

- **Criteria met:**
  - `observerdl-core`: centralized branding, `AppPaths` portable/Roaming resolution, atomic JSON `Settings`, Windows DPAPI secret helpers, filename/path sanitization, SQLite WAL schema & crash-recovery transitions, and `vault_integrity` checks.
  - `observerdl-engine`: `TransferBackend` trait, `SpeedLimiter` token bucket, `HttpSegmentedBackend` with `HEAD`/`Range` probe, dynamic work-stealing, per-host adaptive `429`/`503` concurrency caps, `If-Range` validator checks, NTFS sparse `.part` writes, and local `MockHttpServer`.
  - `observerdl-cli`: headless smoke runner supporting `--check`, `--data-dir`, `download`, `status`, `resume`, and `Ctrl+C` clean pause cancellation.
- **Verified commands:**
  - `cargo test --workspace --all-features`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo clippy --workspace --all-targets -- -D warnings`
