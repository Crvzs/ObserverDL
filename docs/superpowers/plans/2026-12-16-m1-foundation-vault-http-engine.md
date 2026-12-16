# ObserverDL M1: Foundation, Obsidian Vault & Dynamic HTTP Engine Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stand up the Git/Cargo workspace, repo-native Obsidian second-brain `vault/`, `crates/core` foundation (branding, portable/AppData paths, atomic settings, Windows DPAPI, path sanitizer, SQLite WAL queue), a crash-safe dynamic segmented HTTP engine (`crates/engine`) behind a `TransferBackend` seam, and a headless CLI (`crates/cli`) verified end-to-end against a configurable local mock server.

**Architecture:** The full v1 spec splits into 5 milestone plans, each delivering working, testable software on its own:
1. **M1 (this plan):** Workspace, Obsidian `vault/`, `crates/core`, `crates/engine` dynamic HTTP + `TransferBackend` seam + `crates/cli` smoke binary.
2. **M2:** Native Mega engine (public files/folders, streaming AES-128-CTR, `509` pause, Win32 local IP-change watcher, BYO DPAPI proxy pool) + `.zip`/`.7z`/`.rar` auto-extractor with password-prompt state.
3. **M3:** Sandboxed Lua resolver runtime (`mlua`), Ed25519-signed GitHub Releases bundle loader/updater (opt-in auto-check), v1 hoster scripts (MediaFire, Gofile, Pixeldrain, Google Drive, 1Fichier), and on-demand `yt-dlp` + LGPL `ffmpeg` manager.
4. **M4:** Observer OS desktop app (`crates/app` — ported `Audio-Music-Converter` `theme.rs` & fonts, `egui`/`wgpu`, Grabber/Downloads/Completed/Resolvers/Settings views, tray + Windows toasts, opt-in clipboard watcher, `--screenshot` harness).
5. **M5:** Unpacked MV3 browser extension (fixed IDs, ephemeral in-memory cookie handoff + `401`/`403` bypass token), `native-host.exe` stdio↔named-pipe bridge, `HKCU` register/unregister toggle, and Inno Setup / portable zip / `SHA256SUMS.txt` / Winget release pipeline.

**Tech Stack:** Rust (2021 edition, `rustc 1.85+`, Windows 10/11 64-bit), `tokio`, `reqwest` (`rustls-tls`, `stream`), `rusqlite` (`bundled`), `serde`/`serde_json`, `windows-sys` (Win32 DPAPI), `axum` (dev-only mock server), `clap`, Obsidian Markdown / JSON Canvas 1.0 / Obsidian Bases YAML.

**Spec:** [docs/superpowers/specs/2026-12-16-observer-download-manager-design.md](../specs/2026-12-16-observer-download-manager-design.md)

## Global Constraints

- Target OS: Windows 10/11 64-bit; static C runtime linking where applicable; no Visual C++ redistributable required.
- First-party code is MIT-licensed; working codename `ObserverDL` centralized in one branding module so final renaming is a single-file change.
- Zero telemetry and zero unannounced background network calls: `auto_check_updates` defaults to `false`; `clipboard_watch` defaults to `false`.
- Portable mode: `%APPDATA%\<AppName>` by default, switching to sibling `data\` beside the executable when a `portable.flag` file is present.
- Ephemeral browser request headers (`Cookie`, `Referer`, `User-Agent`) are held strictly in memory for a single download and must never be serialized to SQLite, settings JSON, or logs.
- Dynamic HTTP segmentation: default 8 connections (configurable 1..=32), minimum split threshold 1 MiB (`1_048_576` bytes), NTFS sparse `.part` file writes directly at target path, SQLite WAL checkpoints persisted only after disk flush, `If-Range` validation on resume.
- Windows filename safety: reject/neutralize traversal, invalid Windows chars, trailing dots/spaces, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), and apply `\\?\` long-path handling safely.
- Code hygiene gate on every milestone: `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass cleanly.

## Review Focus

- **Remote file mutates between pause and resume (`ETag` / `Last-Modified` mismatch):** Server returns `200 OK` instead of `206 Partial Content` on `If-Range`; engine must discard stale `.part` state, truncate, and restart from byte 0 rather than producing a corrupted merge. (Pinned in Task 5: `test_resume_restarts_cleanly_when_etag_changes`)
- **Server omits `Content-Length` or `Accept-Ranges` (or ignores `Range` with `200 OK`):** Engine must fall back cleanly to a single sequential stream without panicking, corrupting offsets, or hanging at 0%. (Pinned in Task 5: `test_single_stream_fallback_without_ranges_or_length`)
- **Hostile or Windows-illegal server filenames (`CON.txt`, `../../escape.exe`, trailing dots/spaces, RFC 5987 UTF-8 `filename*`):** Sanitizer and probe must neutralize traversal and Windows reserved names so no file ever writes outside the destination directory. (Pinned in Task 2: `test_sanitize_hostile_and_windows_reserved_names` & Task 5: `test_content_disposition_traversal_is_neutralized`)
- **Mid-transfer socket drops and per-host `429`/`503` connection caps:** Engine must adaptively reduce per-host concurrency, re-queue the interrupted byte range, and finish with a byte-exact SHA-256 match. (Pinned in Task 5: `test_adaptive_host_cap_and_drop_recovery`)
- **Damaged `settings.json` or unclean process kill mid-download:** Startup must recover gracefully from malformed JSON (falling back to defaults without fatal error) and reset any SQLite `Downloading` rows to `Paused` at their last flushed checkpoint. (Pinned in Task 2: `test_corrupt_settings_falls_back_to_defaults` & Task 3: `test_crash_recovery_resets_downloading_to_paused`)

---

## File Structure

```text
<repo>/
|-- .gitignore
|-- Cargo.toml                             # Workspace manifest (core, engine, cli)
|-- LICENSE                                # MIT license
|-- crates/
|   |-- core/
|   |   |-- Cargo.toml
|   |   |-- src/
|   |   |   |-- lib.rs                     # Public exports
|   |   |   |-- branding.rs                # Centralized codename, app slug, UA, GitHub repo
|   |   |   |-- paths.rs                   # %APPDATA% vs portable.flag sibling data\ resolution
|   |   |   |-- settings.rs                # Atomic JSON settings + damaged-file fallback
|   |   |   |-- dpapi.rs                   # Windows CryptProtectData / CryptUnprotectData wrapper
|   |   |   |-- sanitize.rs                # Windows filename sanitizer, zip-slip guard, \\?\ helper
|   |   |   |-- model.rs                   # Package, Download, Segment, BackendKind, EphemeralHeaders
|   |   |   `-- db.rs                      # SQLite WAL store, migrations, checkpoint & recovery
|   |   `-- tests/
|   |       |-- core_foundation.rs         # Branding, paths, settings, DPAPI, sanitize tests
|   |       `-- db_persistence.rs          # SQLite WAL, checkpointing, crash recovery tests
|   |-- engine/
|   |   |-- Cargo.toml
|   |   |-- src/
|   |   |   |-- lib.rs                     # Public exports
|   |   |   |-- backend.rs                 # TransferBackend trait, TransferEvent, TransferError
|   |   |   |-- throttle.rs                # Async token-bucket speed limiter (global + per-item)
|   |   |   |-- testserver.rs              # Configurable local HTTP mock server (feature = "test-utils")
|   |   |   `-- http/
|   |   |       |-- mod.rs                 # HttpSegmentedBackend implementing TransferBackend
|   |   |       |-- probe.rs               # HEAD/Range probe, RFC 5987 Content-Disposition, host caps
|   |   |       |-- writer.rs              # Sparse NTFS .part writer, flush-before-checkpoint, rename
|   |   |       `-- scheduler.rs           # Work-stealing dynamic segment splitter (>= 1 MiB)
|   |   `-- tests/
|   |       |-- throttle_and_server.rs     # Limiter & mock server verification
|   |       `-- http_engine.rs             # End-to-end segmented, resume, fallback, flaky, 401/403 tests
|   `-- cli/
|       |-- Cargo.toml
|       |-- src/
|       |   `-- main.rs                    # Headless CLI: download, status, resume, --check
|       `-- tests/
|           `-- cli_e2e.rs                 # End-to-end CLI smoke test against MockHttpServer
`-- vault/
    |-- .obsidian/app.json                 # Minimal shared Obsidian config
    |-- 00-Home.md                         # MOC dashboard with [[wikilinks]] and embedded bases
    |-- 01-Architecture/
    |   |-- System-Overview.md
    |   |-- Architecture.canvas            # Valid JSON Canvas 1.0 diagram of all crates & flows
    |   |-- HTTP-Engine.md
    |   |-- Mega-Protocol.md
    |   |-- Lua-Resolvers.md
    |   |-- Browser-Bridge.md
    |   `-- Observer-OS-UI.md
    |-- 02-Resolvers/
    |   |-- Resolvers.base                 # Obsidian Base YAML table for hosters
    |   |-- Mega.md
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
        |-- Roadmap.base                   # Obsidian Base YAML table for M1–M5 milestones
        `-- v1-Milestones.md
```

---

### Task 1: Git Repository, Cargo Workspace & Obsidian Second-Brain Vault (`vault/`)

**Files:**
- Create: `.gitignore`, `LICENSE`, `Cargo.toml`, `crates/core/Cargo.toml`, `crates/core/src/lib.rs`, `crates/engine/Cargo.toml`, `crates/engine/src/lib.rs`, `crates/cli/Cargo.toml`, `crates/cli/src/main.rs`
- Create: `vault/.obsidian/app.json`, `vault/00-Home.md`, `vault/01-Architecture/{System-Overview.md,Architecture.canvas,HTTP-Engine.md,Mega-Protocol.md,Lua-Resolvers.md,Browser-Bridge.md,Observer-OS-UI.md}`, `vault/02-Resolvers/{Resolvers.base,Mega.md,MediaFire.md,Gofile.md,Pixeldrain.md,Google-Drive.md,1Fichier.md}`, `vault/03-Decisions/{ADR-001-egui-over-tauri.md,ADR-002-custom-engine-over-aria2.md,ADR-003-lua-resolver-sandbox.md,ADR-004-ephemeral-browser-cookies.md}`, `vault/04-Build-Log/{Roadmap.base,v1-Milestones.md}`
- Test: `crates/core/tests/vault_integrity.rs`

**Interfaces:**
- Consumes: Design spec `docs/superpowers/specs/2026-12-16-observer-download-manager-design.md`
- Produces: Compiling Rust workspace (`observerdl-core`, `observerdl-engine`, `observerdl-cli`) and a validated Obsidian vault (`vault/`) whose `.canvas` JSON, `.base` YAML, and `[[wikilinks]]` are pinned by an automated Cargo integration test.

- [ ] **Step 1: Initialize Git repo, `.gitignore`, MIT `LICENSE`, and skeleton Cargo workspace**

Run `git init` (only if `.git` does not yet exist). Create `.gitignore` ignoring `/target`, `dist/`, `vault/.obsidian/workspace.json`, `vault/.obsidian/workspace-mobile.json`, `*.part`, and `*.db-wal`/`*.db-shm`. Create workspace `Cargo.toml` with members `["crates/core", "crates/engine", "crates/cli"]`, `resolver = "2"`, `workspace.package` (`edition = "2021"`, `rust-version = "1.85"`, `license = "MIT"`), and minimal stub `Cargo.toml` + `src/lib.rs` / `src/main.rs` for each crate (adding `serde_json`, `serde_yaml`, `walkdir`, and `regex` to `observerdl-core`'s `[dev-dependencies]` for vault validation).

- [ ] **Step 2: Write the failing vault integrity test**

Create `crates/core/tests/vault_integrity.rs`:
```rust
use std::collections::HashSet;
use std::path::Path;

#[test]
fn test_vault_canvas_bases_and_wikilinks_are_valid() {
    let vault = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vault");
    assert!(vault.join("00-Home.md").exists(), "00-Home.md missing");

    // 1. Validate Architecture.canvas JSON Canvas 1.0 structure & edge integrity
    let canvas_raw = std::fs::read_to_string(vault.join("01-Architecture/Architecture.canvas"))
        .expect("Architecture.canvas must exist");
    let canvas: serde_json::Value = serde_json::from_str(&canvas_raw).expect("valid JSON");
    let nodes = canvas["nodes"].as_array().expect("nodes array");
    let edges = canvas["edges"].as_array().expect("edges array");
    assert!(nodes.len() >= 6, "canvas must depict core subsystems");
    assert!(!edges.is_empty(), "canvas must link subsystems");

    let mut ids = HashSet::new();
    for node in nodes {
        let id = node["id"].as_str().expect("node id");
        assert!(ids.insert(id.to_string()), "duplicate node id: {id}");
        if node["type"] == "file" {
            let rel = node["file"].as_str().expect("file node path");
            assert!(vault.join(rel).exists(), "canvas file node missing: {rel}");
        }
    }
    for edge in edges {
        let id = edge["id"].as_str().expect("edge id");
        assert!(ids.insert(id.to_string()), "duplicate edge id: {id}");
        let from = edge["fromNode"].as_str().expect("fromNode");
        let to = edge["toNode"].as_str().expect("toNode");
        assert!(ids.contains(from), "dangling fromNode: {from}");
        assert!(ids.contains(to), "dangling toNode: {to}");
    }

    // 2. Validate .base files parse as valid YAML with views[] and note.-prefixed properties
    for rel in ["02-Resolvers/Resolvers.base", "04-Build-Log/Roadmap.base"] {
        let raw = std::fs::read_to_string(vault.join(rel)).expect(rel);
        let doc: serde_yaml::Value = serde_yaml::from_str(&raw).expect("valid YAML");
        assert!(doc["views"].as_sequence().is_some_and(|v| !v.is_empty()), "{rel} views");
        if let Some(props) = doc["properties"].as_mapping() {
            for k in props.keys() {
                let key = k.as_str().unwrap_or("");
                assert!(
                    key.starts_with("note.") || key.starts_with("file.") || key.starts_with("formula."),
                    "{rel} property key '{key}' must be prefixed with note./file./formula."
                );
            }
        }
    }

    // 3. Validate every [[Target]] wikilink in vault markdown resolves to a file in vault/
    let mut existing_stems = HashSet::new();
    let mut md_files = Vec::new();
    for entry in walkdir::WalkDir::new(&vault).into_iter().filter_map(Result::ok) {
        if entry.file_type().is_file() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                existing_stems.insert(name.to_string());
            }
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                existing_stems.insert(stem.to_string());
            }
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                md_files.push(p.to_path_buf());
            }
        }
    }
    let link_re = regex::Regex::new(r"\[\[([^\]|#]+)").unwrap();
    for md in md_files {
        let body = std::fs::read_to_string(&md).unwrap();
        for cap in link_re.captures_iter(&body) {
            let target = cap[1].trim();
            let leaf = target.rsplit('/').next().unwrap_or(target);
            assert!(
                existing_stems.contains(leaf),
                "broken wikilink [[{target}]] in {}",
                md.display()
            );
        }
    }
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p observerdl-core --test vault_integrity`
Expected: FAIL with `"00-Home.md missing"`.

- [ ] **Step 4: Populate the Obsidian second-brain `vault/`**

Create all vault files from the File Structure map:
- `vault/.obsidian/app.json`: minimal `{ "newFileLocation": "current", "useMarkdownLinks": false }`.
- `vault/00-Home.md`: Map of Content with YAML frontmatter (`type: moc`, `status: active`), `[[System-Overview]]`, `[[Architecture.canvas]]`, embedded `![[Resolvers.base]]` and `![[Roadmap.base]]`, and links to all 4 ADRs.
- `vault/01-Architecture/*.md`: Concise, grounded architecture notes reflecting the approved spec (with frontmatter `type: architecture`, `milestone: M1..M5`, `status: planned|active` and cross-`[[wikilinks]]`).
- `vault/01-Architecture/Architecture.canvas`: Valid JSON Canvas 1.0 file with unique 16-char hex IDs, spaced group/file nodes for Extension, Native Host, Grabber/UI (`crates/app`), Core/SQLite (`crates/core`), Engine (`crates/engine`), Resolvers (`crates/resolvers`), and directed edges showing the data flow.
- `vault/02-Resolvers/{Mega,MediaFire,Gofile,Pixeldrain,Google-Drive,1Fichier}.md`: Each with consistent YAML frontmatter (`type: resolver`, `hoster`, `implementation: native-rust | lua-script`, `status: planned`, `milestone: M2 | M3`, `last_verified: ""`, `quirks`).
- `vault/02-Resolvers/Resolvers.base`: Valid Obsidian Bases YAML filtering `file.inFolder("02-Resolvers")` and `file.ext == "md"`, with `note.`-prefixed `properties:` display names and a `table` view ordered by `file.name`, `implementation`, `milestone`, `status`, `quirks`.
- `vault/03-Decisions/ADR-001` through `ADR-004`: Short decision records matching Sections 4 and 5.2 of the spec (frontmatter `type: adr`, `status: accepted`, `date: 2026-12-16`).
- `vault/04-Build-Log/v1-Milestones.md` + `Roadmap.base`: Tracks M1–M5 with YAML frontmatter (`type: milestone`, `milestone`, `status`, `plan`). Add one short note per milestone or filter `file.inFolder("04-Build-Log")` cleanly so `Roadmap.base` renders all 5 milestones.

- [ ] **Step 5: Run vault integrity test and workspace check**

Run: `cargo test -p observerdl-core --test vault_integrity`
Expected: PASS (1 passed, 0 failed).

- [ ] **Step 6: Commit**

```powershell
git add .gitignore LICENSE Cargo.toml crates/ vault/ docs/
git commit -m "chore: initialize workspace and obsidian second-brain vault"
```

---

### Task 2: `crates/core` — Branding, Portable/AppData Paths, Atomic Settings, Windows DPAPI & Path Sanitizer

**Files:**
- Modify: `crates/core/Cargo.toml`, `crates/core/src/lib.rs`
- Create: `crates/core/src/branding.rs`, `crates/core/src/paths.rs`, `crates/core/src/settings.rs`, `crates/core/src/dpapi.rs`, `crates/core/src/sanitize.rs`
- Test: `crates/core/tests/core_foundation.rs`

**Interfaces:**
- Consumes: Task 1 workspace
- Produces:
  - `branding::APP_NAME: &str` (`"ObserverDL"`), `APP_SLUG: &str` (`"observerdl"`), `GITHUB_REPO: &str`, `DEFAULT_USER_AGENT: &str`
  - `paths::AppPaths::resolve_for_exe(exe_dir: &Path) -> anyhow::Result<AppPaths>` and `AppPaths::resolve_default() -> anyhow::Result<AppPaths>` exposing `is_portable: bool`, `config_dir()`, `data_dir()`, `db_path()`, `settings_path()`, `resolvers_dir()`, `tools_dir()`
  - `settings::Settings` (`Default`: `max_connections_per_file: 8`, `min_split_bytes: 1_048_576`, `global_speed_limit_bps: Option<u64>`, `default_download_dir: PathBuf`, `auto_check_updates: false`, `clipboard_watch: false`, `auto_extract_archives: true`, `delete_archives_after_extract: false`, `proxy_pool_apply_to_http: false`, `encrypted_proxies: Vec<String>`) with `Settings::load(path: &Path) -> (Settings, Option<String>)` and `Settings::save_atomic(&self, path: &Path) -> anyhow::Result<()>`
  - `dpapi::protect_string(plaintext: &str) -> anyhow::Result<String>` and `dpapi::unprotect_string(b64_ciphertext: &str) -> anyhow::Result<String>`
  - `sanitize::sanitize_filename(raw: &str) -> String`, `sanitize::resolve_safe_child_path(base_dir: &Path, relative: &str) -> anyhow::Result<PathBuf>`, `sanitize::to_windows_long_path(path: &Path) -> PathBuf`, `sanitize::unique_path(path: &Path) -> PathBuf`

- [ ] **Step 1: Add dependencies to `crates/core/Cargo.toml`**

Add `anyhow`, `serde` (`derive`), `serde_json`, `directories`, `base64`, and under `[target.'cfg(windows)'.dependencies]`: `windows-sys` (`features = ["Win32_Security_Cryptography", "Win32_Foundation", "Win32_System_Memory"]`). Add `tempfile` to `[dev-dependencies]`.

- [ ] **Step 2: Write the failing foundation tests**

Create `crates/core/tests/core_foundation.rs`:
```rust
use observerdl_core::{branding, dpapi, paths::AppPaths, sanitize, settings::Settings};
use tempfile::tempdir;

#[test]
fn test_portable_flag_switches_paths_beside_exe() {
    let dir = tempdir().unwrap();
    let normal = AppPaths::resolve_for_exe(dir.path()).unwrap();
    assert!(!normal.is_portable);

    std::fs::write(dir.path().join("portable.flag"), b"").unwrap();
    let portable = AppPaths::resolve_for_exe(dir.path()).unwrap();
    assert!(portable.is_portable);
    assert_eq!(portable.data_dir(), dir.path().join("data"));
    assert_eq!(portable.settings_path(), dir.path().join("data").join("settings.json"));
    assert_eq!(portable.db_path(), dir.path().join("data").join("state.db"));
}

#[test]
fn test_settings_defaults_enforce_privacy_constraints_and_atomic_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let defaults = Settings::default();
    assert!(!defaults.auto_check_updates);
    assert!(!defaults.clipboard_watch);
    assert_eq!(defaults.max_connections_per_file, 8);
    assert_eq!(defaults.min_split_bytes, 1_048_576);
    assert_eq!(branding::APP_NAME, "ObserverDL");

    defaults.save_atomic(&path).unwrap();
    let (loaded, warning) = Settings::load(&path);
    assert!(warning.is_none());
    assert_eq!(loaded, defaults);
}

#[test]
fn test_corrupt_settings_falls_back_to_defaults() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "{ not valid json").unwrap();
    let (loaded, warning) = Settings::load(&path);
    assert!(warning.is_some(), "corrupt settings must return a warning");
    assert_eq!(loaded, Settings::default());
    assert!(path.exists(), "corrupt file must not be silently destroyed");
}

#[test]
fn test_dpapi_roundtrip_hides_plaintext() {
    let secret = "socks5://alice:s3cr3t@proxy.example:1080";
    let blob = dpapi::protect_string(secret).unwrap();
    assert!(!blob.contains("s3cr3t"));
    assert!(!blob.contains("alice"));
    let plain = dpapi::unprotect_string(&blob).unwrap();
    assert_eq!(plain, secret);
}

#[test]
fn test_sanitize_hostile_and_windows_reserved_names() {
    assert_eq!(sanitize::sanitize_filename("CON.txt"), "_CON.txt");
    assert_eq!(sanitize::sanitize_filename("nul"), "_nul");
    assert_eq!(sanitize::sanitize_filename("COM1.log"), "_COM1.log");
    assert_eq!(sanitize::sanitize_filename("report:final?.pdf ."), "report_final_.pdf");
    assert_eq!(sanitize::sanitize_filename("..."), "download");
    assert!(!sanitize::sanitize_filename("../../evil.exe").contains(".."));

    let base = tempdir().unwrap();
    assert!(sanitize::resolve_safe_child_path(base.path(), "../escape.txt").is_err());
    assert!(sanitize::resolve_safe_child_path(base.path(), r"C:\Windows\System32\cmd.exe").is_err());
    let ok = sanitize::resolve_safe_child_path(base.path(), "sub/CON.txt").unwrap();
    assert!(ok.starts_with(base.path()));
    assert_eq!(ok.file_name().unwrap(), "_CON.txt");
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p observerdl-core --test core_foundation`
Expected: FAIL with unresolved module imports (`branding`, `dpapi`, `paths`, `sanitize`, `settings`).

- [ ] **Step 4: Implement `branding.rs`, `paths.rs`, `settings.rs`, `dpapi.rs`, `sanitize.rs` and export in `lib.rs`**

- `branding.rs`: Central constants (`APP_NAME = "ObserverDL"`, `APP_SLUG = "observerdl"`, `GITHUB_REPO = "Crvzs/ObserverDL"`, `DEFAULT_USER_AGENT`).
- `paths.rs`: `AppPaths::resolve_for_exe(exe_dir)` checks `exe_dir.join("portable.flag").exists()`. When true, anchors `config_dir` and `data_dir` at `exe_dir.join("data")`. Otherwise uses `directories::ProjectDirs::from("", branding::APP_SLUG, branding::APP_NAME)`.
- `settings.rs`: `Settings` struct with `#[serde(default)]` on every field. `save_atomic` creates parent dirs, writes to `settings.json.tmp`, calls `sync_all()`, and atomically renames over `settings.json` (on Windows, removes/replaces cleanly via `rename` fallback or `std::fs::rename` after temp flush). `load` returns `(Settings::default(), Some(err_msg))` on invalid JSON without deleting the damaged file.
- `dpapi.rs`: On Windows, calls `CryptProtectData` with `CRYPTPROTECT_UI_FORBIDDEN` (`0x1`) and `LocalFree` on output `pbData`, returning standard Base64; `unprotect_string` reverses via `CryptUnprotectData`.
- `sanitize.rs`: `sanitize_filename` strips path separators & `..`, replaces `< > : " / \ | ? *` and control chars (`0x00..=0x1F`) with `_`, trims trailing spaces/dots, prefixes `_` if the stem (case-insensitive) matches `CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9]`, and falls back to `"download"` if empty. `resolve_safe_child_path` rejects root/prefix/parent components (`Component::ParentDir`, `Component::RootDir`, `Component::Prefix`), sanitizes each normal segment, and verifies the resolved path stays inside `base_dir`. `to_windows_long_path` prepends `\\?\` for absolute Windows paths >= 240 chars. `unique_path` appends ` (1)`, ` (2)`, etc. when a file already exists.

- [ ] **Step 5: Run tests and clippy**

Run: `cargo test -p observerdl-core --test core_foundation; cargo clippy -p observerdl-core --all-targets -- -D warnings`
Expected: PASS (5 passed, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/core/
git commit -m "feat(core): add branding, portable paths, atomic settings, DPAPI, and path sanitizer"
```

---

### Task 3: `crates/core` — Domain Model & SQLite WAL Queue Persistence

**Files:**
- Modify: `crates/core/Cargo.toml`, `crates/core/src/lib.rs`
- Create: `crates/core/src/model.rs`, `crates/core/src/db.rs`
- Test: `crates/core/tests/db_persistence.rs`

**Interfaces:**
- Consumes: `crates/core/src/paths.rs`
- Produces:
  - `model::PackageId(pub i64)`, `model::DownloadId(pub i64)`
  - `model::BackendKind` (`HttpSegmented`, `Mega`, `YtDlp`, `Torrent`)
  - `model::DownloadState` (`Queued`, `Grabbed`, `Downloading`, `Paused`, `PausedQuota`, `Extracting`, `PasswordNeeded`, `Completed`, `Failed`)
  - `model::SegmentState { index: u32, start_byte: u64, end_byte: u64, downloaded_bytes: u64, done: bool }`
  - `model::NewPackage`, `model::PackageRecord`, `model::NewDownload`, `model::DownloadRecord`
  - `model::EphemeralRequestHeaders { referer: Option<String>, user_agent: Option<String>, cookie: Option<String> }` — **must NOT implement `Serialize`**, and custom `Debug` must redact `cookie` as `"<redacted>"`.
  - `db::Database::open(path: &Path) -> anyhow::Result<Database>` (sets `PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;`, runs schema migrations)
  - `Database::create_package(&self, pkg: &NewPackage) -> anyhow::Result<PackageId>`
  - `Database::add_download(&self, dl: &NewDownload) -> anyhow::Result<DownloadId>`
  - `Database::get_download(&self, id: DownloadId) -> anyhow::Result<Option<DownloadRecord>>`
  - `Database::list_downloads(&self) -> anyhow::Result<Vec<DownloadRecord>>`
  - `Database::update_download_metadata(&self, id: DownloadId, total_bytes: Option<u64>, etag: Option<&str>, last_modified: Option<&str>, filename: Option<&str>) -> anyhow::Result<()>`
  - `Database::update_download_state(&self, id: DownloadId, state: DownloadState, error: Option<&str>) -> anyhow::Result<()>`
  - `Database::save_segments(&self, id: DownloadId, segments: &[SegmentState], downloaded_bytes: u64) -> anyhow::Result<()>`
  - `Database::load_segments(&self, id: DownloadId) -> anyhow::Result<Vec<SegmentState>>`
  - `Database::recover_interrupted_downloads(&self) -> anyhow::Result<usize>`

- [ ] **Step 1: Add `rusqlite` (`features = ["bundled"]`) and `chrono` to `crates/core/Cargo.toml`**

- [ ] **Step 2: Write the failing persistence & crash-recovery tests**

Create `crates/core/tests/db_persistence.rs`:
```rust
use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadState, EphemeralRequestHeaders, NewDownload, NewPackage, SegmentState,
};
use tempfile::tempdir;

#[test]
fn test_wal_mode_package_download_and_segment_checkpoints() {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("state.db")).unwrap();

    let pkg_id = db
        .create_package(&NewPackage {
            name: "Album".into(),
            dest_dir: dir.path().to_path_buf(),
            auto_extract: true,
        })
        .unwrap();

    let dl_id = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/file.bin".into(),
            filename: "file.bin".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: Some(10_000_000),
        })
        .unwrap();

    db.update_download_metadata(dl_id, Some(10_000_000), Some("\"etag-1\""), None, None)
        .unwrap();
    let segs = vec![
        SegmentState { index: 0, start_byte: 0, end_byte: 4_999_999, downloaded_bytes: 2_500_000, done: false },
        SegmentState { index: 1, start_byte: 5_000_000, end_byte: 9_999_999, downloaded_bytes: 5_000_000, done: true },
    ];
    db.save_segments(dl_id, &segs, 7_500_000).unwrap();

    let rec = db.get_download(dl_id).unwrap().unwrap();
    assert_eq!(rec.etag.as_deref(), Some("\"etag-1\""));
    assert_eq!(rec.downloaded_bytes, 7_500_000);
    assert_eq!(db.load_segments(dl_id).unwrap(), segs);
}

#[test]
fn test_crash_recovery_resets_downloading_to_paused() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("state.db");
    let dl_id = {
        let db = Database::open(&db_path).unwrap();
        let pkg = db
            .create_package(&NewPackage {
                name: "Interrupted".into(),
                dest_dir: dir.path().to_path_buf(),
                auto_extract: false,
            })
            .unwrap();
        db.add_download(&NewDownload {
            package_id: pkg,
            url: "https://example.test/big.iso".into(),
            filename: "big.iso".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Downloading,
            total_bytes: Some(100),
        })
        .unwrap()
    };

    let db = Database::open(&db_path).unwrap();
    let recovered = db.recover_interrupted_downloads().unwrap();
    assert_eq!(recovered, 1);
    assert_eq!(db.get_download(dl_id).unwrap().unwrap().state, DownloadState::Paused);
}

#[test]
fn test_ephemeral_headers_redact_cookie_in_debug() {
    let headers = EphemeralRequestHeaders {
        referer: Some("https://portal.example/".into()),
        user_agent: Some("Mozilla/5.0".into()),
        cookie: Some("session=super-secret-token".into()),
    };
    let dbg = format!("{headers:?}");
    assert!(!dbg.contains("super-secret-token"));
    assert!(dbg.contains("<redacted>"));
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p observerdl-core --test db_persistence`
Expected: FAIL with unresolved `db` and `model` modules.

- [ ] **Step 4: Implement `crates/core/src/model.rs` and `crates/core/src/db.rs`**

- `model.rs`: Define all structs/enums with string serialization helpers (`as_str`/`from_str`) for SQLite columns. Implement manual `std::fmt::Debug` on `EphemeralRequestHeaders` that prints `<redacted>` whenever `cookie` is `Some(_)`, and deliberately omit `Serialize`/`Deserialize`.
- `db.rs`: Wrap `rusqlite::Connection` behind a `Mutex<Connection>` (Send + Sync safe for `tokio` tasks). Apply `WAL` + `FULL` synchronous pragmas and create tables `packages`, `downloads`, and `segments` inside a versioned transaction (`PRAGMA user_version = 1`). `save_segments` replaces the download's segment rows and updates `downloads.downloaded_bytes` in one atomic SQLite transaction. `recover_interrupted_downloads` transitions `Downloading` and `Extracting` rows to `Paused`.

- [ ] **Step 5: Run tests and clippy**

Run: `cargo test -p observerdl-core; cargo clippy -p observerdl-core --all-targets -- -D warnings`
Expected: PASS (all core tests green, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/core/
git commit -m "feat(core): add domain model, ephemeral headers, and SQLite WAL queue store"
```

---

### Task 4: `crates/engine` — `TransferBackend` Trait, Token-Bucket Speed Limiter & Configurable Mock HTTP Server

**Files:**
- Modify: `crates/engine/Cargo.toml`, `crates/engine/src/lib.rs`
- Create: `crates/engine/src/backend.rs`, `crates/engine/src/throttle.rs`, `crates/engine/src/testserver.rs`
- Test: `crates/engine/tests/throttle_and_server.rs`

**Interfaces:**
- Consumes: `observerdl_core::model::{BackendKind, DownloadId, EphemeralRequestHeaders, SegmentState}`
- Produces:
  - `backend::TransferRequest { id: DownloadId, url: String, dest_dir: PathBuf, filename: Option<String>, max_connections: usize, min_split_bytes: u64, ephemeral_headers: Option<EphemeralRequestHeaders> }`
  - `backend::TransferEvent` (`Probed { filename: String, total_bytes: Option<u64>, etag: Option<String>, last_modified: Option<String>, supports_ranges: bool }`, `Progress { downloaded_bytes: u64, total_bytes: Option<u64>, bytes_per_sec: u64, segments: Vec<SegmentState> }`, `Completed { final_path: PathBuf, total_bytes: u64 }`, `Paused`, `Failed(TransferError)`)
  - `backend::TransferError` (`AuthRequired { status: u16 }`, `RemoteChanged`, `QuotaExceeded`, `RangeNotSupported`, `Network(String)`, `Io(String)`, `Cancelled`)
  - `backend::TransferContext::new(db: Arc<Database>, limiter: Arc<SpeedLimiter>, cancel: CancellationToken, events: mpsc::UnboundedSender<TransferEvent>) -> TransferContext`
  - `backend::TransferBackend` async trait (`fn kind(&self) -> BackendKind; fn can_handle(&self, url: &str) -> bool; async fn run(&self, req: TransferRequest, ctx: TransferContext) -> Result<PathBuf, TransferError>`)
  - `throttle::SpeedLimiter::new(bytes_per_sec: Option<u64>) -> Arc<SpeedLimiter>`, `set_limit(&self, bytes_per_sec: Option<u64>)`, `acquire(&self, bytes: usize)`
  - `testserver::MockServerConfig`, `testserver::MockHttpServer::start(cfg: MockServerConfig) -> MockHttpServer` (gated by `#[cfg(any(test, feature = "test-utils"))]`) with `url(&self, path: &str) -> String`, `set_etag(&self, etag: &str)`, `set_body(&self, bytes: Vec<u8>)`, `peak_concurrent_requests(&self) -> usize`

- [ ] **Step 1: Add dependencies to `crates/engine/Cargo.toml`**

Add `observerdl-core`, `anyhow`, `thiserror`, `async-trait`, `tokio` (`full`), `tokio-util` (`CancellationToken`), `reqwest` (`default-features = false, features = ["rustls-tls", "stream", "gzip", "deflate"]`), `futures-util`, `sha2`, `url`, `percent-encoding`, and under `[target.'cfg(windows)'.dependencies]`: `windows-sys` (`features = ["Win32_System_IO", "Win32_System_Ioctl", "Win32_Foundation"]`). Add optional `axum` gated behind `feature = "test-utils"` (and enabled in `[dev-dependencies]`).

- [ ] **Step 2: Write the failing throttle & mock server tests**

Create `crates/engine/tests/throttle_and_server.rs`:
```rust
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use std::time::Instant;

#[tokio::test]
async fn test_speed_limiter_paces_bytes_within_bounds() {
    let limiter = SpeedLimiter::new(Some(200_000)); // 200 KB/s
    let start = Instant::now();
    for _ in 0..4 {
        limiter.acquire(25_000).await; // 100 KB total
    }
    let elapsed = start.elapsed();
    assert!(elapsed.as_millis() >= 250, "expected throttling, got {elapsed:?}");
}

#[tokio::test]
async fn test_mock_server_supports_ranges_if_range_and_concurrency_cap() {
    let payload: Vec<u8> = (0..65_536u32).map(|i| (i % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"v1\"".into()),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();
    let resp = client
        .get(server.url("/file.bin"))
        .header("Range", "bytes=0-1023")
        .header("If-Range", "\"v1\"")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 206);
    assert_eq!(resp.bytes().await.unwrap().len(), 1024);

    let stale = client
        .get(server.url("/file.bin"))
        .header("Range", "bytes=0-1023")
        .header("If-Range", "\"old\"")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 200);
    assert_eq!(stale.bytes().await.unwrap().len(), payload.len());
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p observerdl-engine --features test-utils --test throttle_and_server`
Expected: FAIL with unresolved `testserver` and `throttle` modules.

- [ ] **Step 4: Implement `backend.rs`, `throttle.rs`, and `testserver.rs`**

- `backend.rs`: Define `TransferBackend`, `TransferRequest`, `TransferContext` (carrying `Arc<Database>`, `Arc<SpeedLimiter>`, `CancellationToken`, `mpsc::UnboundedSender<TransferEvent>`), `TransferEvent`, and `TransferError`.
- `throttle.rs`: Token-bucket limiter using `tokio::sync::Mutex` + `tokio::time::Instant` with dynamic `set_limit` (`None` = unlimited, immediate return). Avoid holding the mutex across `.await` sleeps.
- `testserver.rs`: Local `127.0.0.1:0` `axum` server supporting configurable `body`, `etag`, `last_modified`, `content_disposition`, `support_ranges`, `omit_content_length`, `per_chunk_delay_ms: u64`, `max_concurrent_before_429: Option<usize>`, `drop_after_bytes: Option<usize>` (resets stream once to simulate flaky sockets), `require_cookie: Option<String>` (returns `401` if missing), and live runtime mutation via `set_etag`/`set_body`.

- [ ] **Step 5: Run tests and clippy**

Run: `cargo test -p observerdl-engine --features test-utils --test throttle_and_server; cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (2 passed, 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/engine/
git commit -m "feat(engine): add TransferBackend seam, speed limiter, and mock HTTP test server"
```

---

### Task 5: `crates/engine` — Dynamic Segmented HTTP Engine (`HttpSegmentedBackend`)

**Files:**
- Modify: `crates/engine/src/lib.rs`
- Create: `crates/engine/src/http/mod.rs`, `crates/engine/src/http/probe.rs`, `crates/engine/src/http/writer.rs`, `crates/engine/src/http/scheduler.rs`
- Test: `crates/engine/tests/http_engine.rs`

**Interfaces:**
- Consumes: `observerdl_core::{db::Database, model::*, sanitize}`, `crates/engine/src/{backend, throttle, testserver}`
- Produces:
  - `http::probe::ProbeResult { filename: String, total_bytes: Option<u64>, supports_ranges: bool, etag: Option<String>, last_modified: Option<String> }` and `probe_url(client, url, ephemeral_headers) -> Result<ProbeResult, TransferError>`
  - `http::probe::HostConnectionCaps` (thread-safe per-host learned cap table: `effective_cap(host, desired)`, `record_throttle(host)`)
  - `http::writer::PartFileWriter::open_or_create(part_path: &Path, total_bytes: Option<u64>) -> io::Result<PartFileWriter>`, `write_at(&self, offset: u64, data: &[u8]) -> io::Result<()>`, `flush_all(&self) -> io::Result<()>`, `finalize_rename(part_path: &Path, final_path: &Path) -> io::Result<PathBuf>`
  - `http::scheduler::SegmentScheduler` (`new(total_bytes, min_split_bytes, initial_workers)`, `from_saved(segments, min_split_bytes)`, `next_work() -> Option<SegmentWork>`, `record_progress(index, delta)`, `mark_done(index)`, `requeue_remaining(index)`, `snapshot() -> Vec<SegmentState>`)
  - `http::HttpSegmentedBackend::new() -> HttpSegmentedBackend` implementing `TransferBackend`

- [ ] **Step 1: Write the failing HTTP engine integration tests (covering all Review Focus cases)**

Create `crates/engine/tests/http_engine.rs`:
```rust
use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadState, EphemeralRequestHeaders, NewDownload, NewPackage,
};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferError, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

#[tokio::test]
async fn test_segmented_download_uses_multiple_connections_and_matches_sha256() {
    let payload: Vec<u8> = (0..(6 * 1024 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"seg-1\"".into()),
        support_ranges: true,
        per_chunk_delay_ms: 5,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "t".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/big.bin"), filename: "big.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx);
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url: server.url("/big.bin"),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 4,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            ctx,
        )
        .await
        .unwrap();

    assert!(server.peak_concurrent_requests() >= 2, "must use parallel connections");
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
    assert!(!final_path.with_extension("bin.part").exists());
}

#[tokio::test]
async fn test_resume_restarts_cleanly_when_etag_changes() {
    let v1: Vec<u8> = vec![0xAA; 4 * 1024 * 1024];
    let v2: Vec<u8> = vec![0xBB; 3 * 1024 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: v1,
        etag: Some("\"v1\"".into()),
        support_ranges: true,
        per_chunk_delay_ms: 15,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "r".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/mut.bin"), filename: "mut.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let cancel = CancellationToken::new();
    let cancel_soon = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        cancel_soon.cancel();
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let res = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/mut.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
        )
        .await;
    assert!(matches!(res, Err(TransferError::Cancelled)));

    // Mutate remote file before resuming
    server.set_body(v2.clone());
    server.set_etag("\"v2\"");

    let (tx2, _rx2) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/mut.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx2),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&v2));
}

#[tokio::test]
async fn test_single_stream_fallback_without_ranges_or_length() {
    let payload: Vec<u8> = (0..512_000u32).map(|i| (i % 199) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: false,
        omit_content_length: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "s".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/stream.dat"), filename: "stream.dat".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/stream.dat"), dest_dir: dir.path().into(), filename: None, max_connections: 8, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
}

#[tokio::test]
async fn test_adaptive_host_cap_and_drop_recovery() {
    let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| ((i * 17) % 253) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        max_concurrent_before_429: Some(2),
        drop_after_bytes: Some(200_000),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "f".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/flaky.bin"), filename: "flaky.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/flaky.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 8, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
}

#[tokio::test]
async fn test_content_disposition_traversal_is_neutralized_and_ephemeral_cookies_work() {
    let payload = b"secret-report-bytes".to_vec();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        content_disposition: Some("attachment; filename=\"../../CON.pdf\"".into()),
        require_cookie: Some("sid=ok123".into()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "a".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/dl"), filename: "dl".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    // Without cookie -> AuthRequired(401)
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/dl"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, TransferError::AuthRequired { status: 401 }));

    // With ephemeral cookie -> succeeds and neutralizes filename
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url: server.url("/dl"),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 1_048_576,
                ephemeral_headers: Some(EphemeralRequestHeaders {
                    referer: Some(server.url("/")),
                    user_agent: None,
                    cookie: Some("sid=ok123".into()),
                }),
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx2),
        )
        .await
        .unwrap();
    assert!(final_path.starts_with(dir.path()));
    assert_eq!(final_path.file_name().unwrap(), "_CON.pdf");
    assert_eq!(std::fs::read(&final_path).unwrap(), payload);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p observerdl-engine --features test-utils --test http_engine`
Expected: FAIL with unresolved `http` module.

- [ ] **Step 3: Implement `probe.rs`, `writer.rs`, `scheduler.rs`, and `http/mod.rs`**

- `probe.rs`: Sends `HEAD` (falling back to `GET` with `Range: bytes=0-0` if `HEAD` returns `405`/`501` or omits `Content-Length`/`Accept-Ranges`). Maps `401`/`403` to `TransferError::AuthRequired`. Parses `Content-Disposition` (`filename*` RFC 5987 UTF-8 preferred over `filename`) and URL path fallback, passing every candidate through `sanitize::sanitize_filename`. `HostConnectionCaps` halves a host's effective cap down to a floor of `1` on `429`/`503`.
- `writer.rs`: Opens `<dest>/<filename>.part` (with `to_windows_long_path`), sets NTFS sparse attribute on Windows via `DeviceIoControl(FSCTL_SET_SPARSE)` when `total_bytes` is known, writes positioned chunks with `std::os::windows::fs::FileExt::seek_write`, flushes via `sync_data()` before every SQLite checkpoint, and renames atomically onto `sanitize::unique_path(final_path)` on completion.
- `scheduler.rs`: Tracks active & pending byte ranges. When a worker completes its range and another active range has `>= 2 * min_split_bytes` remaining, splits the largest remaining range at its midpoint (updating the active worker's upper bound atomically via shared `AtomicU64`) and assigns the second half to the idle worker.
- `http/mod.rs`: Orchestrates probe → resume-or-fresh check (`If-Range` using persisted `etag`/`last_modified`; if server replies `200` instead of `206` or probed metadata changed, truncates `.part` and resets segments from byte 0) → worker loop (throttled via `SpeedLimiter`, bounded retries with exponential backoff on dropped sockets, per-host cap backoff on `429`/`503`, periodic flush + `db.save_segments` checkpoints, `CancellationToken` graceful pause). When `!supports_ranges` or `total_bytes.is_none()`, runs a single sequential streaming worker.

- [ ] **Step 4: Run full engine test suite and clippy**

Run: `cargo test -p observerdl-engine --features test-utils; cargo clippy -p observerdl-engine --all-targets --features test-utils -- -D warnings`
Expected: PASS (all engine tests green, 0 warnings).

- [ ] **Step 5: Commit**

```powershell
git add crates/engine/
git commit -m "feat(engine): implement dynamic segmented HTTP engine with crash-safe resume"
```

---

### Task 6: `crates/cli` — Headless `observerdl-cli` Smoke Binary & Vault Build-Log Sync

**Files:**
- Modify: `crates/cli/Cargo.toml`, `crates/cli/src/main.rs`, `vault/04-Build-Log/v1-Milestones.md`
- Test: `crates/cli/tests/cli_e2e.rs`

**Interfaces:**
- Consumes: `observerdl_core::{branding, db::Database, paths::AppPaths, settings::Settings}`, `observerdl_engine::{backend::*, http::HttpSegmentedBackend, throttle::SpeedLimiter}`
- Produces: Executable `observerdl-cli` supporting:
  - `observerdl-cli --check` (prints app name, version, portable flag, settings path, DB path, and exits 0)
  - `observerdl-cli download <url> --output-dir <dir> [--connections <n>] [--speed-limit-kbps <n>]`
  - `observerdl-cli status` (prints packages/downloads from SQLite)
  - `observerdl-cli resume <download_id>`

- [ ] **Step 1: Add dependencies to `crates/cli/Cargo.toml`**

Add `observerdl-core`, `observerdl-engine`, `clap` (`derive`), `tokio` (`full`), `anyhow`, `tokio-util`. Add `tempfile`, `sha2`, and `observerdl-engine` (`features = ["test-utils"]`) under `[dev-dependencies]`.

- [ ] **Step 2: Write the failing end-to-end CLI test**

Create `crates/cli/tests/cli_e2e.rs`:
```rust
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use sha2::{Digest, Sha256};
use std::process::Command;
use tempfile::tempdir;

#[tokio::test]
async fn test_cli_check_and_download_e2e() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let check = Command::new(bin).arg("--check").output().unwrap();
    assert!(check.status.success());
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("ObserverDL"));

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 241) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let out_dir = tempdir().unwrap();
    let status = Command::new(bin)
        .args([
            "download",
            &server.url("/sample.bin"),
            "--output-dir",
            out_dir.path().to_str().unwrap(),
            "--connections",
            "4",
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let downloaded = std::fs::read(out_dir.path().join("sample.bin")).unwrap();
    assert_eq!(Sha256::digest(&downloaded), Sha256::digest(&payload));
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p observerdl-cli --test cli_e2e`
Expected: FAIL because `observerdl-cli` does not yet parse `--check` or `download`.

- [ ] **Step 4: Implement `crates/cli/src/main.rs` and update `vault/04-Build-Log/v1-Milestones.md`**

- `main.rs`: Parse CLI args with `clap`, load `AppPaths` + `Settings` + `Database`, run `db.recover_interrupted_downloads()`, execute `--check`, `download`, `status`, or `resume`, print crisp single-line progress updates from `TransferEvent` and exit non-zero on failure.
- Update `vault/04-Build-Log/v1-Milestones.md` noting M1 completion criteria and verified commands.

- [ ] **Step 5: Run full workspace verification**

Run: `cargo test --workspace --all-features; cargo clippy --workspace --all-targets --all-features -- -D warnings`
Expected: PASS (all tests across `core`, `engine`, `cli`, and `vault_integrity` pass with 0 warnings).

- [ ] **Step 6: Commit**

```powershell
git add crates/cli/ vault/04-Build-Log/v1-Milestones.md
git commit -m "feat(cli): add headless observerdl-cli smoke runner and verify M1 end-to-end"
```
