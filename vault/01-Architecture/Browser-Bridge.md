---
type: architecture
milestone: M5
status: completed
---

# Browser Bridge

Part of [[System-Overview]] | Decision context: [[ADR-004-ephemeral-browser-cookies]] | Milestone: [[M5-Observer-OS-UI-Release]].

## Unpacked MV3 Extension (`extension/`)

- Targets Chromium (Chrome, Edge, Brave) and Firefox using Manifest V3 with zero build step: `extension/chromium/` and `extension/firefox/` load directly as unpacked extensions, with canonical shared sources mirrored from `extension/shared/`.
- Chromium carries a fixed RSA-2048 public SPKI `"key"` (no private key is stored in the repo), deterministically deriving extension ID **`hkmpepnonfpmdgmflficndmognnfpkcp`** from `SHA-256(der_public_key)[0..16]`.
- Firefox uses fixed `browser_specific_settings.gecko.id` **`observerdl@crvzs.xyz`**.
- Permissions: `downloads`, `cookies`, `contextMenus`, `nativeMessaging`, `storage`; `host_permissions`: `http://*/*`, `https://*/*`. No `webRequest` or remote code.
- `downloads.onCreated` catches GET-style `http://`/`https://` downloads: skips `blob:`/`data:`/`file:`/extension-initiated downloads and POST-style non-HTTP items, reads single-URL cookies via `cookies.getAll({ url })` into memory only, sends `CatchDownload`, and cancels+erases the browser download only after `Accepted`.
- `BypassRequired { url, token, reason, ttl_secs }` (60 s token) records a one-time in-memory bypass entry and re-triggers the browser's own downloader once via `downloads.download`, preventing any interception loop.
- Context menu *Send to ObserverDL* on `link`/`selection` sends `GrabLinks`; toolbar popup shows `Ping` → `Pong` host status, an automatic-catch pause/resume toggle (default on), and *Send current tab to Grabber*.

## Native Messaging & Local Named Pipe

- Host manifest identifier: **`xyz.crvzs.observerdl`** (centralized via `branding::APP_SLUG` / `branding::NATIVE_HOST_NAME`).
- `crates/native-host` (`observerdl-native-host.exe` / library `observerdl_native_host`) speaks 4-byte little-endian length-prefixed UTF-8 JSON on Chrome/Firefox `stdio`, capped at **1 MiB** on both `stdio` and named-pipe framing. Oversized, truncated, malformed JSON, unknown types, non-`http`/`https` URLs, and CR/LF/NUL header values are rejected cleanly.
- Pipe name: `\\.\pipe\observerdl-bridge-<first 128 bits of SHA-256(current user SID) as 32 hex chars>` — the raw SID is never in the name.
- Pipe DACL: explicit `SECURITY_ATTRIBUTES` SDDL `D:P(A;;GA;;;SY)(A;;GA;;;<current user SID>)`, with `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS`; other local users cannot connect.
- Auto-launch: when the pipe is absent, `native-host` resolves `observerdl.exe` strictly as a sibling of `std::env::current_exe()` (never `PATH`/CWD/`cmd.exe`) and spawns it with `--start-minimized` for `CatchDownload` or `--focus-grabber` for `GrabLinks`, waiting with bounded exponential backoff up to 5 s. `Ping` never launches the app.
- The bridge is OFF in `--screenshot` and unit tests by default; `CoordinatorConfig::with_bridge_pipe_name(...)` enables a unique test pipe, while the live app uses `with_browser_bridge(true)`.

## Protocol Schema

Framing: `[u32 little-endian length][UTF-8 JSON payload]`, max 1 MiB.

| Direction | `type` | Fields |
|---|---|---|
| Extension → host → app | `ping` | *(none)* |
| Extension → host → app | `catch_download` | `url`, optional `filename`, `referer`, `user_agent`, `cookie` |
| Extension → host → app | `grab_links` | `urls: string[]`, optional `page_url` |
| App → host → extension | `pong` | `version`, `app_name` |
| App → host → extension | `accepted` | `mode` (`catch`/`grab`), `download_id` or `staged_count` |
| App → host → extension | `bypass_required` | `url`, `token`, `reason`, `ttl_secs` (60) |
| App → host → extension | `rejected` | `reason` |

- `BridgeRequest` and `EphemeralRequestHeaders` redact `cookie` in `Debug`, never serialize headers into SQLite/settings/snapshots, and volatile-zero secret strings/buffers on wipe/drop.
- `CatchDownload` creates a package in the default download directory, auto-starts `HttpSegmentedBackend` with in-memory headers, shows the quiet *"Downloading `<filename>`..."* toast, and does not steal focus. Settling waits up to 1.5 s for probe success (`Accepted`) or `401`/`403` `AuthRequired` / HTML login page (`BypassRequired` + ephemeral header wipe).
- `GrabLinks` routes through `UiCommand::AddLinks` (LinkGrabber pipeline) and sets a coordinator focus signal consumed by the UI to raise/focus the Grabber view.

## HKCU Registration (No Admin)

- `crates/native-host/src/registration.rs` writes Chromium (`allowed_origins: ["chrome-extension://hkmpepnonfpmdgmflficndmognnfpkcp/"]`) and Firefox (`allowed_extensions: ["observerdl@crvzs.xyz"]`) host manifests into `%APPDATA%\observerdl\ObserverDL\native-host\` and registers per-user `HKCU` keys. Settings shows live per-browser status and one-click **Register Browser Host** / **Unregister Browser Host**; the Inno installer registers on install and removes keys/manifests on uninstall.
- Keys written (all `HKEY_CURRENT_USER`):
  - `Software\Google\Chrome\NativeMessagingHosts\xyz.crvzs.observerdl`
  - `Software\Microsoft\Edge\NativeMessagingHosts\xyz.crvzs.observerdl`
  - `Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\xyz.crvzs.observerdl`
  - `Software\Mozilla\NativeMessagingHosts\xyz.crvzs.observerdl`
- Registration helper tests use an isolated `registry_root` under `HKCU\Software\ObserverDLTests\...` and never touch real browser keys.

## Catch Modes & Ephemeral Cookies

- **Direct downloads (`downloads.onCreated`):** GET downloads auto-start immediately into the default downloads folder with a quiet Windows toast. POST/non-HTTP downloads stay in the browser.
- **Context menu (*Send to ObserverDL*):** Stages hoster or folder links in LinkGrabber and focuses the window for inspection.
- **Ephemeral session auth (`ADR-004`):** In-memory `Referer`, `User-Agent`, and single-URL `Cookie` headers live only for one transfer; verified in integration tests to never appear in SQLite, `settings.json`, `UiSnapshot.log`, or persisted files. On `401`/`403` or HTML login responses, a 60-second one-time bypass token is returned to the browser.
