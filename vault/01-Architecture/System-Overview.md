---
type: architecture
milestone: M1
status: active
---

# System Overview

Back to [[00-Home]]. Visual diagram: [[Architecture.canvas]].

## Workspace Layout

ObserverDL is structured as a single Cargo workspace:

- `crates/core` — Domain types, centralized branding config, SQLite (WAL) persistence, settings, and Windows DPAPI (`CryptProtectData`) secret storage.
- `crates/engine` — Dynamic segmented HTTP downloader ([[HTTP-Engine]]), native Mega protocol + AES-128-CTR + BYO proxy pool ([[Mega-Protocol]]), and archive extractor.
- `crates/resolvers` — Sandboxed `mlua` resolver VM, Ed25519-signed bundle loader, and on-demand `yt-dlp`/LGPL `ffmpeg` manager ([[Lua-Resolvers]]).
- `crates/native-host` — Minimal Windows native-messaging bridge (`stdio` <-> local named pipe) for the MV3 browser extension ([[Browser-Bridge]]).
- `crates/app` — Native `eframe`/`egui` (`wgpu`) Observer OS desktop app, Windows system tray, toast notifications, and `--screenshot` CLI harness ([[Observer-OS-UI]]).
- `crates/cli` — Headless CLI wrapper for exercising engine transfers and verification workflows.

## End-to-End Data Flow

```text
Extension / Clipboard / Paste
  -> Native Host (named pipe) or Direct Input
  -> LinkGrabber (crates/app + crates/resolvers)
  -> Package Staging & TransferBackend Dispatch (crates/core + crates/engine)
  -> Sparse .part Disk Writes + SQLite WAL Checkpoints
  -> Archive Auto-Extraction (.zip / .7z / .rar)
```

## `TransferBackend` Seam

Downloads run behind an internal `TransferBackend` trait (`HttpSegmentedBackend`, `MegaBackend`, `YtDlpBackend` in v1; leaving a clean Phase 2 slot for `TorrentBackend`) so the SQLite queue, LinkGrabber, and UI stay backend-agnostic.

## Portable Mode & Data Boundaries

- **Installed mode:** `%APPDATA%\<AppName>` stores settings, SQLite DB, updated resolver bundles, and on-demand media tools.
- **Portable mode:** When `portable.flag` exists beside the executable, all state lives in a sibling `data\` folder.
- **Privacy invariant:** Zero telemetry and zero unprompted background network checks on a fresh install.
