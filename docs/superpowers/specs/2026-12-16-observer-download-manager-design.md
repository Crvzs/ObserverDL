# ObserverDL — Design Document

> **Status:** Ready for approval  
> **Date:** 2026-12-16  
> **Working Codename:** `ObserverDL` (final product name, `.exe`, `%APPDATA%` folder, and Winget ID to be chosen later; keep all branding strings centralized in one config module so renaming is a single-file change)

---

## 1. Intent and the Why

Everyday Windows users who download files from across the web currently have to juggle three flawed tools:

- **Modern download accelerators (like Prism)** are fast and clean for direct HTTP, video, and torrents, but cannot handle encrypted or multi-step file hosters like Mega.
- **Legacy all-in-ones (like Free Download Manager)** feel dated and still miss major file hosters.
- **JDownloader** handles Mega and file hosters, but carries a heavy Java runtime, ad-ridden installers, aggressive clipboard hijacking, and a 40-column power-user UI that intimidates normal users.

This project builds a **polished, public, zero-bloat modern successor to JDownloader for everyday Windows users**, dressed in the **Observer OS** visual family (matching `Audio-Music-Converter` and `crvzs.xyz`). It solves the hardest, most neglected everyday workflow first — paste or catch *any* messy link (Mega files/folders, popular file hosters, direct files, or video), preview what's inside cleanly, download fast with crash-safe resume, and auto-extract archives — while keeping a clean internal seam to add BitTorrent in Phase 2.

Alongside the software itself, the repository includes an **Obsidian second-brain vault (`vault/`)** so the author and AI collaborators share one living, human-browsable knowledge base covering architecture, hoster protocol mechanics, decisions, and build progress.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals (v1)
1. **Everyday LinkGrabber workflow:** Paste links (including messy text blocks or Mega folder URLs), drag-and-drop, or catch links via a browser extension; preview real filenames, folder structure, sizes, and online/offline status before downloading.
2. **Blazing-fast, crash-safe HTTP engine:** Dynamic multi-connection segmentation (adaptive work-stealing so slow tails don't stall the finish), straight-to-disk sparse writes on NTFS, checkpointed resume with `ETag`/`If-Range` validation, per-host connection-limit learning, and global/per-item speed limits.
3. **First-class public Mega support:** Public single files and public folder trees, streaming client-side AES-128-CTR decryption, clean `509` bandwidth-limit pause with zero lost bytes, automatic resume detection when the user's network/VPN IP changes, and an optional user-supplied HTTP/SOCKS5 **proxy pool** (per-chunk failover with cooldowns on `509` or stall).
4. **Updatable site-resolver layer:** Sandboxed Lua scripts (`mlua`) for popular public hosters — targeting **MediaFire, Gofile, Pixeldrain, Google Drive (public), and 1Fichier (public)** in v1 — packaged in an Ed25519-signed resolver bundle hosted on GitHub Releases, with manual update checks and an **opt-in automatic** update toggle (off by default).
5. **On-demand video & audio support (`yt-dlp` + LGPL `ffmpeg`):** Keep the base app small (~15 MB) and offer a one-click in-app installer inside Settings (or on the first video link) that downloads checksum-verified `yt-dlp` and LGPL `ffmpeg` (and honors existing `PATH` copies if present), exposing simple quality and audio-only presets in LinkGrabber.
6. **Browser download catching (unpacked MV3 extension for v1):** Lightweight Manifest V3 extension (Chrome, Edge, Brave, Firefox) shipped as an unpacked/developer-mode build in v1 (with stable manifest key / Gecko ID for seamless future store publishing), communicating via a local Rust native-messaging host.
7. **Quiet background behavior:** Minimizes to the Windows system tray so browser catches land instantly, shows Windows toast notifications when packages finish, and keeps clipboard watching **off by default** (one-click toggle).
8. **Archive auto-extraction:** Automatic extraction of `.zip`, `.7z`, and `.rar` (including multi-part sets once every part in a package completes), with zip-slip protection, clean handling of password-protected archives, and an option to remove archives after verified extraction.
9. **Observer OS craft & shipping discipline:** Native Rust + `egui` (`wgpu`/DX12 with WARP fallback), porting Observer OS tokens, Fraunces / Archivo / Departure Mono typography, and `--screenshot` capture conventions from `https://github.com/Crvzs/Audio-Music-Converter`, shipped as a per-user Inno Setup installer, portable zip, `SHA256SUMS.txt`, and Winget manifest.
10. **Obsidian second brain (`vault/`):** Repo-native Obsidian vault with `[[wikilinks]]`, `.canvas` diagrams, and `.base` views tracking hosters, mechanics, ADRs, and milestones.

### Non-Goals (explicitly out of v1)
- **macOS and Linux support** (Windows 10/11 64-bit only for v1; keep OS-specific calls behind thin traits so future ports aren't poisoned, but do not build or test other OSes).
- **BitTorrent and magnet links** (deferred to Phase 2; keep a clean `TransferBackend` trait seam so torrents plug in later without rewriting the queue or UI).
- **Persistent hoster accounts, Debrid APIs, and cookie vaults** (no Mega Pro login, no Real-Debrid/AllDebrid, no saved hoster cookies on disk in v1 — public/anonymous hoster links only).
- **Official browser store publishing in v1** (start unpacked/developer-mode; publish to Chrome Web Store / Firefox AMO once v1 proves solid).
- **Automated CAPTCHA solving or Cloudflare bypasses** (report `CaptchaRequired` / `LoginRequired` / `UnsupportedChallenge` honestly instead of fragile hacks).
- **Bundling or scraping public/free proxy lists** (proxy rotation is strictly bring-your-own proxies in Settings).
- **Global archive password lists / password brute-forcing.**
- **Deep recursive website mirroring / full-site scraping.**

### Anti-Goals (failure even if technically working)
- Shipping a Java, Electron, or heavy runtime dependency, or bloating idle tray memory.
- Any telemetry, analytics, ads, bundled third-party offers, or unannounced background network calls.
- Overwhelming everyday users with a 40-column spreadsheet or hijacking the clipboard by default.
- "Stuck at 99%" or silently corrupted files when a proxy dies, the laptop sleeps, or Mega returns `509`.

---

## 3. Constraints

- **Target OS:** Windows 10/11, 64-bit. Static C runtime linking; no Visual C++ redistributable required.
- **Graphics backend:** `eframe` with `wgpu` (Direct3D 12 with automatic Windows WARP software fallback, matching `Audio-Music-Converter` so clean VMs and remote desktop sessions work reliably).
- **Observer OS asset & baseline continuity:** Reference `https://github.com/Crvzs/Audio-Music-Converter` (MIT) directly for Observer OS palette tokens (`src/theme.rs`), bundled variable fonts (Fraunces, Archivo, Departure Mono + license texts), `--screenshot <file> --screenshot-state <state>` CLI contract, and `scripts/build-release.ps1` / `THIRD_PARTY.md` / `NOTICE` / `SOURCE-OFFER.md` conventions.
- **Privacy & network transparency:**
  - Zero telemetry and **zero background network checks on a fresh install**.
  - Update checks for signed resolver bundles and `yt-dlp` are **opt-in automatic** (disabled by default, user-toggleable in Settings) plus a manual *"Check for Updates"* button.
  - Local IP/VPN change detection for Mega `509` auto-resume watches Windows network-interface/route change events locally (Win32 IP Helper API: `NotifyIpInterfaceChange` / `NotifyRouteChange2`) rather than polling external IP lookup services, retrying the paused Mega chunk only after a local interface/route transition.
  - Ephemeral browser download cookies (Section 5.2) are held strictly in memory for the lifetime of a single intercepted download and never written to SQLite, settings, or logs.
- **Cryptographic integrity & sandbox safety:**
  - Signed resolver bundles hosted on GitHub Releases are verified with a compiled-in Ed25519 public key before loading. That same signed manifest also distributes updated pinned release URLs and SHA-256 checksums for on-demand `yt-dlp` and LGPL `ffmpeg` downloads (with key rotation handled via app releases).
  - Lua hoster resolvers run in a locked-down `mlua` VM with no filesystem, OS, process, or FFI libraries; strict per-call memory and instruction budgets; outbound HTTP mediated strictly by Rust helpers (HTTPS only, redirect caps, response size caps).
  - Archive extraction enforces canonical path checks to prevent zip-slip/path traversal and safely handles Windows reserved filenames (`CON`, `NUL`, etc.) and `\\?\` long paths.
  - Native-messaging bridge validates strict JSON schemas and restricts allowed extension IDs via the Windows native-messaging host manifests.
- **Licensing:** First-party code is MIT-licensed. Any bundled or on-demand third-party tools (`yt-dlp` Unlicense, LGPL `ffmpeg`, archive extractor, OFL/MIT fonts, Rust crates) must have explicit provenance, licenses, and (for LGPL `ffmpeg`) source offer documented in `NOTICE`, `THIRD_PARTY.md`, and `SOURCE-OFFER.md`.

---

## 4. Approaches Considered

### Approach 1 (Picked): Pure Rust + `egui` + Sandboxed Lua Resolvers
- **Sketch:** Single Rust workspace (`core`, `engine`, `resolvers`, `native-host`, `app`) plus a minimal Manifest V3 `extension/`. Uses `eframe`/`egui` (`wgpu`) to carry over the Observer OS toolkit, typography, and `--screenshot` pipeline from `Audio-Music-Converter`. Dynamic segmented HTTP, Mega AES-128-CTR + `509` proxy pool, SQLite queue, archive extraction, and on-demand `yt-dlp` orchestration live in native Rust; updatable hoster scripts live in sandboxed Lua (`mlua`).
- **Trade-offs:** Leanest binary (~15 MB base), minimal idle tray footprint, single primary toolchain (`cargo`), zero WebView2 quirks, effortless 60fps speed/segment graphs, and direct visual continuity with `Audio-Music-Converter`. Complex nested LinkGrabber trees require more hand-crafted `egui` UI code than HTML/CSS.

### Approach 2 (Not picked): Rust Core + Tauri 2 UI (HTML/CSS Observer OS)
- **Sketch:** Identical Rust engine/Mega/native-host core, with a Tauri 2 (WebView2) frontend styled directly with `crvzs.xyz`'s vanilla CSS; minimizing to tray destroys the WebView to save RAM.
- **Trade-offs:** Faster to craft rich editorial tables and folder trees in CSS, but introduces two full toolchains (Rust + Node/TS frontend), IPC serialization glue, WebView2 runtime boundaries, and heavier open-window memory (~60 MB vs `egui`'s ~20 MB).

### Approach 3 (Rejected): Thin Observer OS UI over a Bundled `aria2c` Daemon
- **Sketch:** Bundle `aria2c` via JSON-RPC for segmented HTTP and future BitTorrent; write only the UI and link resolvers.
- **Trade-offs:** Fastest way to get basic HTTP/torrents, but `aria2c` cannot perform streaming Mega AES-128-CTR decryption or per-chunk `509` proxy-pool rotation without building a local decrypting proxy bridge in front of it — adding fragile Windows process/RPC failure modes while giving up fine-grained dynamic segment control.

**Why Approach 1 was chosen:** The author prioritized lean native performance, a single cohesive Rust stack matching `Audio-Music-Converter`, direct visual continuity in the Observer OS family, and full control over Mega decryption and per-chunk proxy rotation.

---

## 5. Architecture & Decided Parts of the How

### 5.1 Explicitly Decided by the Author
- **Product focus:** Modern JDownloader first (Mega + major file hosters + direct HTTP + `yt-dlp` + browser catch + archive extraction); BitTorrent deferred to Phase 2.
- **Platform:** Windows 10/11 64-bit only for v1 (macOS/Linux out of scope).
- **Credentials & proxies:** No hoster logins, Debrid keys, or saved cookie vaults in v1; no bundled/scraped free proxies; clean `509` pause + IP-change auto-resume by default, plus an optional bring-your-own HTTP/SOCKS5 proxy pool in Settings.
- **`yt-dlp` & `ffmpeg`:** On-demand download inside the app (keep the base installer/zip tiny).
- **Updates:** Opt-in automatic update checks (off by default) + manual *"Check for Updates"*.
- **Browser extension:** Start unpacked/developer-mode in v1 (defer store submission until solid); logged-in download handling delegated to our call (see 5.2).
- **Everyday UX:** Clipboard watcher off by default (one-click toggle); quiet system-tray background life + Windows completion toasts; auto-extract `.zip`/`.7z`/`.rar` with optional cleanup after verified extraction.
- **Visual identity:** Observer OS family (nocturnal palette, sodium accent, Fraunces/Archivo/Departure Mono).
- **Stack:** Approach 1 — Pure Rust + `egui` (`wgpu`) + sandboxed Lua resolvers (`mlua`).
- **Second brain:** Repo-native Obsidian vault (`vault/`) built alongside the codebase.
- **Branding:** Working codename `ObserverDL` for now; final name chosen before release.

### 5.2 Architectural Design & Settled Calls *(calls marked `[Our call]`)*

#### Workspace Layout `[Our call]`
```text
<repo>/
|-- crates/
|   |-- core/          # Domain types, centralized branding config, SQLite WAL state, settings, DPAPI secret helper
|   |-- engine/        # Dynamic HTTP segmenter, Mega protocol + AES-CTR, proxy pool, archive extractor
|   |-- resolvers/     # Sandboxed Lua VM (mlua), Ed25519 bundle loader, on-demand yt-dlp/ffmpeg manager
|   |-- native-host/   # Tiny Windows native-messaging bridge (stdio <-> local named pipe)
|   `-- app/           # egui Observer OS GUI, Windows tray, toasts, CLI + --screenshot harness
|-- resolvers/         # First-party Lua hoster scripts + manifest (embedded offline & published on GitHub Releases)
|-- extension/         # Manifest V3 browser extension (Chromium + Firefox, unpacked with fixed IDs)
|-- vault/             # Obsidian second-brain knowledge base (see 5.3)
|-- installer/         # Inno Setup 6 script + license texts
`-- scripts/           # Release builder, Ed25519 resolver bundle signer, test fixtures
```

#### Core Engine & Transfer Abstraction `[Our call]`
- **`TransferBackend` seam:** Downloads run through an internal backend trait (`HttpSegmentedBackend`, `MegaBackend`, `YtDlpBackend` in v1; `TorrentBackend` in Phase 2) so the queue, LinkGrabber, and UI stay backend-agnostic.
- **Dynamic HTTP segmentation:** Up to N parallel connections per file (default 8–16, configurable up to 32). When a worker finishes its byte range, it steals half of the largest remaining range (above a minimum chunk threshold, e.g., 1 MiB) so slow sockets never stall the tail. Per-host adaptive capping remembers servers that reject extra connections (`429`/`503`/reset) and falls back cleanly to single-stream when `Accept-Ranges` is absent.
- **Straight-to-disk crash safety:** Pre-allocates or uses NTFS sparse files directly at the target path (with a `.part` suffix until complete). Checkpoints persist to SQLite (WAL mode) only after buffered chunks flush to disk. Resuming validates `ETag`/`Last-Modified` via `If-Range` and restarts cleanly if the remote file changed.
- **Native Mega engine:**
  - Resolves public file links (`#!<id>!<key>` and `/file/<id>#<key>`) and public folder trees (`/folder/<id>#<key>`), decrypting folder metadata into a grouped package in LinkGrabber.
  - Downloads aligned encrypted chunks and decrypts streaming AES-128-CTR by exact byte offset so chunks run in parallel and resume/retry independently.
  - On HTTP `509`: if the user's BYO proxy pool is enabled, benches the exhausted proxy for a cooldown window and retries the chunk on the next healthy proxy. Otherwise, pauses cleanly (`Paused — Mega quota`) with zero lost bytes and listens for Windows local IP/route change events (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) to auto-resume.
- **Proxy pool scope & authentication `[Our call]`:**
  - Proxy rotation applies to `MegaBackend` by default, with an optional Settings toggle to also route general HTTP downloads through the pool (never silently applied to resolver/tool updates).
  - Supports authenticated (`user:pass`) HTTP and SOCKS5 proxies; stored credentials are encrypted at rest via Windows DPAPI (`CryptProtectData`) so no plaintext proxy secrets sit in config files or SQLite.

#### Updatable Lua Resolvers & On-Demand `yt-dlp` / `ffmpeg` `[Our call]`
- **Lua resolver contract:** Each script exposes `meta` (id, version, domains), `can_handle(url)`, and `resolve(url, ctx)`. `resolve` returns structured items (filename, optional size, download URL + required headers, group/folder name) or a typed failure (`Offline`, `LoginRequired`, `CaptchaRequired`, `RateLimited`, `Unsupported`).
- **Offline baseline + signed GitHub Releases updates:** v1 embeds the current signed Lua scripts in the binary so the app works immediately offline. Signed resolver bundles are hosted on this repository's **GitHub Releases** (`resolvers-bundle.tar.gz` + `.sig` verified with a compiled-in Ed25519 public key) and extracted into the user data directory when updated, overriding embedded scripts.
- **On-demand `yt-dlp` + LGPL `ffmpeg`:** The same signed GitHub Releases manifest carries current pinned release URLs and SHA-256 checksums for `yt-dlp.exe` and an LGPL `ffmpeg` build (refusing GPL builds, matching `Audio-Music-Converter`). If `yt-dlp` or `ffmpeg` is already on `PATH` (or configured in Settings), the app uses it; otherwise, clicking **Install Media Tools** in Settings or adding a video URL prompts a one-click verified download into the app's tools directory. (If YouTube extraction requires a JS runtime for a given `yt-dlp` version, surface a clear note/link rather than silently bundling a 100 MB runtime.)

#### Browser Extension, Native Messaging & Tray Catch UX `[Our call]`
- **Unpacked v1 with fixed IDs:** `extension/` ships as an unpacked MV3 build for Chromium (Chrome/Edge/Brave) and Firefox, with a deterministic Chromium manifest `"key"` and fixed Firefox `gecko.id` so `native-host.exe` allowlists exact IDs today and can later publish to Chrome Web Store / Firefox AMO without breaking existing installs.
- **Logged-in browser downloads `[Our call]`:** On `downloads.onCreated`, the extension forwards the download URL plus ephemeral in-memory `Referer`, `User-Agent`, and single-URL session `Cookie` header (requires MV3 `cookies` permission; **never persisted** to disk, SQLite, or logs; wiped immediately on completion or failure). POST-initiated downloads are left untouched for the browser. If the engine receives `401`/`403` or an HTML login page, it notifies the extension with a short-lived one-time bypass token so the browser handles it cleanly without an infinite interception loop.
- **Tray catch UX `[Our call]`:**
  - **Direct browser downloads (`downloads.onCreated`)** auto-start immediately to the configured default downloads folder with a quiet Windows toast (*"Downloading `file.zip`..."*) so clicking a link feels instant like Prism/FDM without stealing window focus.
  - **Hoster/folder links sent via right-click context menu ("Send to ObserverDL")** or pasted manually stage in the **Grabber** view and raise/focus the window so the user can inspect files, folder structure, or video quality before starting.
  - If the app is not running when the extension sends a message, `native-host.exe` launches the desktop app (minimized to tray for direct auto-start downloads, or visible on Grabber for context-menu links).

#### Archive Auto-Extraction `[Our call]`
- Waits until every file in a package finishes before detecting single or multi-part archives (`.zip`, `.7z`, `.rar`, `.part1.rar`, `.001`).
- Enforces strict zip-slip canonical path validation and Windows reserved-name / `\\?\` long-path safety; deletes source archive parts only when explicitly enabled and extraction returns verified success.
- **Password-protected archives `[Our call]`:** Detects encrypted archives upfront or on extraction error, **never deletes** archive parts on password failure, and marks the package `Password needed` with an inline password field on the package card (plus an *Open Folder* button to extract manually). No global password list or brute-forcer in v1.

#### Portable Zip Boundaries `[Our call]`
- Follows `Audio-Music-Converter`'s precedent: stores settings, SQLite DB, resolver updates, and on-demand tools in `%APPDATA%\<AppName>` by default, **or** in a sibling `data\` folder beside the `.exe` when a `portable.flag` marker file exists (true self-contained portable mode).
- Installer registers `HKCU` native-messaging manifests and a Start Menu shortcut (AUMID for Windows toasts). Portable builds expose an in-app **Register / Unregister Browser Extension Host** toggle in Settings (`HKCU` only, no admin required) and gracefully fall back to in-app status alerts if no Start Menu AUMID shortcut exists for Windows toasts.

#### Observer OS UI Structure `[Our call]`
- Follows `Audio-Music-Converter`'s Observer OS grammar (`theme.rs` tokens, nocturnal palette, sodium accent, Fraunces/Archivo/Departure Mono):
  - **Left resizable rail:** Navigation (**Grabber**, **Downloads**, **Completed**, **Resolvers**, **Settings**), prominent **+ Add Links** action, live aggregate speed readout, and quick pause-all / speed-limit control.
  - **Main observation deck:**
    - *Grabber:* Grouped packages with expandable Mega folders, online/offline badges, total size, destination folder picker, auto-extract toggle, video quality picker (for `yt-dlp` items), and **Start Download**.
    - *Downloads:* Calm package & file rows with real-time speed, per-segment activity bar, ETA, plain-English status (e.g., *"Paused — Mega limit reached; toggle VPN or wait to resume"*), inline password prompt for encrypted archives, and pause/resume/open-folder controls.
  - **Collapsible bottom detail/log drawer:** Per-item segment map, resolver output, and exportable session log — hidden by default so everyday users see uncluttered rows.
  - **Paper footer strip:** Engine state, active proxy-pool indicator (if enabled), resolver bundle version, and one-click clipboard-watch toggle.
- Deterministic `--screenshot <file> --screenshot-state <state>` CLI flag for visual verification and README documentation.

### 5.3 Obsidian Second-Brain Vault (`vault/`) `[Our call]`
Lives directly inside the repository (`vault/`) so the user browses it visually in Obsidian while code and notes evolve in the same Git commits:

```text
vault/
|-- .obsidian/                # Minimal shared settings (workspace.json gitignored)
|-- 00-Home.md                # Map of Content: project overview, quick links, live status
|-- 01-Architecture/
|   |-- System-Overview.md    # End-to-end data flow (Extension -> Grabber -> Engine -> Extractor)
|   |-- Architecture.canvas   # Visual Obsidian Canvas linking crates, IPC, and data flow
|   |-- HTTP-Engine.md        # Dynamic segmentation, NTFS sparse files, resume invariants
|   |-- Mega-Protocol.md      # Public API, AES-128-CTR offset math, 509 & proxy cooldowns
|   |-- Lua-Resolvers.md      # Sandbox rules, host API contract, Ed25519 bundle format
|   |-- Browser-Bridge.md     # MV3 extension + Windows Native Messaging + named pipe
|   `-- Observer-OS-UI.md     # Layout grammar, theme tokens, screenshot states
|-- 02-Resolvers/
|   |-- Resolvers.base        # Obsidian Base table: hoster, status, quirks, last verified
|   |-- Mega.md               # Protocol notes, observed limits, edge cases
|   |-- MediaFire.md
|   |-- Gofile.md
|   |-- Pixeldrain.md
|   |-- Google-Drive.md
|   `-- 1Fichier.md
|-- 03-Decisions/
|   |-- ADR-001-egui-over-tauri.md
|   |-- ADR-002-custom-engine-over-aria2.md
|   |-- ADR-003-lua-resolver-sandbox.md
|   `-- ADR-004-ephemeral-browser-cookies.md
`-- 04-Build-Log/
    |-- Roadmap.base          # Obsidian Base tracking phases, milestones, and verification
    `-- v1-Milestones.md
```

---

## 6. What's Left to the Builder

- Exact crate versions and feature flags (aligning with `Audio-Music-Converter`'s `eframe`/`wgpu`/`tokio`/`clap` baselines where sensible).
- Exact SQLite schema, table definitions, and migration mechanism.
- Exact Rust async channel / actor topology between the `tokio` engine and the `egui` UI loop.
- Exact Lua host API signatures (within the sandbox constraints in Section 3).
- Exact local named-pipe framing protocol between `native-host.exe` and the desktop app.
- Choice of pure-Rust crates vs. bundled LGPL/permissive extractor binary for `.zip`/`.7z`/`.rar` (must satisfy Section 3's licensing and zip-slip constraints, and handle RAR5 + encrypted archive detection).
- Inno Setup `.iss` script, GitHub Actions CI/release workflows, and MV3 extension build tooling.
- Automated test harness (local configurable mock HTTP/509/flaky-server fixture for engine & proxy-pool tests, plus Lua resolver fixture tests).
