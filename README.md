# ObserverDL

A fast, local-first Windows download manager built in Rust.

ObserverDL combines a multi-connection HTTP/2 download engine, native Mega file & folder decryption with optional SmartProxy rotation, sandboxed Lua hoster resolvers, on-demand `yt-dlp` + `ffmpeg` media downloads, archive auto-extraction, and a Manifest V3 browser companion — all wrapped in a crisp dark **Observer OS** desktop UI with zero telemetry and zero background network activity on startup.

![ObserverDL active download with Observation Drawer segment map](docs/screenshots/drawer.png)

## Features

- **High-speed segmented HTTP/2 engine** — adaptive connection splitting (with automatic step-down on host connection caps), resumable `.part` checkpoints in SQLite, speed limiting, and Windows long-path (`\\?\`) support.
- **Native Mega support** — downloads individual Mega files and nested Mega folders with client-side AES-CTR decryption, quota pause/auto-resume, and optional SmartProxy rotation (proxy credentials encrypted at rest via Windows DPAPI).
- **Sandboxed Lua hoster resolvers** — first-party resolvers for Pixeldrain, Gofile, MediaFire, Google Drive, and 1fichier running inside a locked-down Lua 5.4 sandbox (memory/instruction/request budgets, HTTPS-only, cross-origin credential stripping) with optional Ed25519-signed bundle updates.
- **On-demand video & audio downloads** — optional one-click SHA-256-verified installer for `yt-dlp` and LGPL `ffmpeg`, with format presets (`Best`, `1080p`, `720p`, `Audio`) and automatic webpage-to-`yt-dlp` fallback.
- **Link Grabber UX** — paste via `Ctrl+V`, right-click context menus (`Paste`, `Paste & Stage`, `Copy`, `Clear`), or opt-in Clipboard Watch; selectively pick files or subfolders in large packages with live search filtering; inline rename with automatic file-extension protection.
- **Category auto-sorting** — automatically routes downloads into configurable folders (`Compressed`, `Videos`, `Music`, `Photos`, `Programs`, `Documents`) by file type unless overridden per package with `CHOOSE FOLDER`.
- **Archive auto-extraction** — extracts `.zip`, `.7z`, and `.rar` (including multi-part volumes) with zip-slip protection and in-memory-only password prompts for encrypted archives.
- **Browser companion extension** — Manifest V3 extension available on the [Chrome Web Store](https://chromewebstore.google.com/detail/observerdl-browser-bridge/bipjbhkefkioggaocjgijjcccjknjhbn) (and unpacked for Firefox) communicating over a current-user-DACL Windows named pipe; catches downloads with ephemeral in-memory cookies (never written to disk or logs), shows a hover video download button with quality picker on embedded videos, and hands back auth-gated downloads cleanly.

## Screenshots

| Link Grabber & Selective Picking | Completed & Auto-Extraction |
|---|---|
| ![Link Grabber](docs/screenshots/grabber.png) | ![Completed](docs/screenshots/completed.png) |

| Lua Resolvers & Media Tools | Settings & Category Folders |
|---|---|
| ![Resolvers](docs/screenshots/resolvers.png) | ![Settings](docs/screenshots/settings.png) |

## Privacy & Security

- **Zero telemetry, zero analytics, zero unsolicited network calls on launch.**
- **Proxy credentials** are protected with Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) and redacted from logs and UI snapshots.
- **Browser session cookies** and **archive passwords** stay strictly in memory, are wiped immediately after use, and are never persisted to SQLite, settings, or logs.
- **Strict path safety** — filenames and archive entries are sanitized against path traversal and Windows reserved device names.

## Download (Windows 10/11 x64)

Download the latest release from [GitHub Releases](https://github.com/Crvzs/ObserverDL/releases/latest):

- **Installer (`ObserverDL-*-win64-setup.exe`)** — per-user install under `%LOCALAPPDATA%\ObserverDL` (no administrator rights / UAC prompt required; registers the browser native-messaging host automatically).
- **Portable (`ObserverDL-*-win64-portable.zip`)** — extract anywhere and run `observerdl.exe` (includes `portable.flag` so config and database stay alongside the executable).
- **Zero runtime prerequisites** — every shipped binary statically links the MSVC C/C++ runtime (`+crt-static`), so nothing needs to be installed on a bare Windows 10/11 x64 system (no Visual C++ Redistributable).
- **Checksums (`SHA256SUMS.txt`)** — SHA-256 hashes for both downloads.

## Building from Source (Windows 10/11 x64)

Requirements:
- Rust 1.85+ (`x86_64-pc-windows-msvc` toolchain)
- Visual Studio Build Tools (MSVC linker)

The workspace `.cargo/config.toml` enables `+crt-static` for `x86_64-pc-windows-msvc`, so build binaries (including test binaries) statically link the MSVC C/C++ runtime and release artifacts import no `VCRUNTIME140*` / `MSVCP140.dll` / other redistributable DLLs.

```powershell
# Run the full test suite and Clippy checks
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Build the release desktop app (no console window)
cargo build --release -p observerdl-app
.\target\release\observerdl.exe
```

To build the installer and portable package, see [scripts/build-release.ps1](scripts/build-release.ps1) and [installer/observerdl.iss](installer/observerdl.iss).

## Browser Extension

- **Chrome / Edge / Brave:** Install [**ObserverDL Browser Bridge** from the Chrome Web Store](https://chromewebstore.google.com/detail/observerdl-browser-bridge/bipjbhkefkioggaocjgijjcccjknjhbn). The ObserverDL installer registers the native messaging host automatically (or open **Settings → Browser Extension → REGISTER HOST** if using the portable build).
- **Firefox / Developer Mode:** Load the unpacked extension from [extension/firefox](extension/firefox) or [extension/chromium](extension/chromium) after registering the host in **Settings → Browser Extension**.

## Workspace Layout

| Path | Description |
|---|---|
| `crates/core` | SQLite persistence, settings & category folders, DPAPI wrapper, filename/path sanitization, branding |
| `crates/engine` | Segmented HTTP/2 backend, Mega AES-CTR backend, proxy pool, network watcher, archive extractor |
| `crates/resolvers` | Sandboxed Lua hoster runtime, embedded baseline scripts, Ed25519 bundle updater, `yt-dlp`/LGPL `ffmpeg` manager |
| `crates/native-host` | Windows named-pipe bridge, HKCU native-messaging registration, browser companion host binary |
| `crates/app` | Observer OS `egui`/`eframe` desktop GUI, coordinator actor, system tray, screenshot harness |
| `crates/cli` | Headless CLI companion (`observerdl-cli`) |
| `extension/` | Manifest V3 browser companion extensions for Chromium and Firefox |
| `installer/`, `winget/` | Inno Setup installer script and WinGet manifest templates |

## License

First-party code is licensed under the [MIT License](LICENSE). See [THIRD_PARTY.md](THIRD_PARTY.md), [NOTICE](NOTICE), and [SOURCE-OFFER.md](SOURCE-OFFER.md) for third-party crate and optional tool notices.
