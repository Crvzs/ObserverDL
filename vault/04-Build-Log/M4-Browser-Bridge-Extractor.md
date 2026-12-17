---
type: milestone
milestone: M4
status: completed
plan: "2026-12-17-m4-observer-os-ui"
---

# M4: Observer OS UI

See [[v1-Milestones]], [[Observer-OS-UI]], and [[M3-Lua-Resolvers-Media]].

## Deliverables

- `crates/app` (workspace binary `observerdl`, lib `observerdl_app`) built on `eframe`/`egui` 0.32 (`wgpu`, DX12 + Windows WARP fallback), with Observer OS tokens (`theme.rs`) and bundled **Fraunces** / **Archivo** / **Departure Mono** fonts.
- Full Observer OS layout (`ui.rs`): left rail (Grabber, Downloads, Completed, Resolvers, Settings, + Add Links, aggregate speed, pause/resume all, speed limit), paper footer strip, collapsible detail drawer (segment map, resolver details, session log export), and six fixture-backed views including Mega folder tree/quality preset/media-tools CTA, segmented progress bars, inline `PasswordNeeded` unlock, resolver bundle list, and DPAPI proxy pool settings.
- Offline coordinator actor (`coordinator.rs`): Tokio `UiCommand` → snapshot loop over M1–M3 engines (`Database`, `AppPaths`, `Settings`, `SpeedLimiter`, `HttpSegmentedBackend`, `MegaBackend` + `ProxyPool` + `NetworkChangeWatcher`, `YtDlpBackend`, `ResolverRegistry`, `BundleUpdater`, `MediaToolManager`, `process_completed_package`/`extract_package_force`); archive passwords live in memory only and are never logged/persisted; proxy URLs only surface via `ProxyEntry::redacted_url()`.
- LinkGrabber classification/staging (`linkgrabber.rs`, `urls.rs`) with `ClipboardFilter`-style deduped valid `http://`/`https://` extraction, resolver grouping, and plain-English status/badges.
- Windows tray and toast integration (`tray.rs`) using `tray-icon`, `muda`, and `tauri-winrt-notification`, strictly guarded so headless tests and `--screenshot` runs never create tray icons, toasts, or network calls; clean shutdown cancels active transfers and checkpoints.
- Deterministic `--screenshot` pipeline (`main.rs`): `--data-dir`, `--screenshot`, `--screenshot-state {grabber,downloads,completed,resolvers,settings,drawer}`, `--screenshot-size` (default 1280×800, minimum 800×600), RGBA PNG output via `png`, uniform-frame rejection, exit 0.
- Integration tests: `offline_coordinator.rs` (offline startup/settings defaults/embedded resolver baseline, local direct-link staging, DPAPI proxy redaction/round-trip, loopback AES-ZIP `PasswordNeeded` → wrong password → unlock with in-memory secret checks) and `screenshot_e2e.rs` (all six states PNG header/dimensions/size/pixel-variance/distinctness plus invalid state and undersized viewport rejection).

## Verification

- `cargo test --workspace --all-features` (M1–M3 166 tests + M4 app unit/integration tests including `screenshot_e2e` and `vault_integrity`)
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo clippy --workspace --all-targets -- -D warnings`

## Deferred to M5

- Unpacked MV3 browser extension and `crates/native-host` named-pipe bridge with ephemeral browser cookies.
- Inno Setup installer, portable zip, `SHA256SUMS.txt`, notices, and Winget manifest.
