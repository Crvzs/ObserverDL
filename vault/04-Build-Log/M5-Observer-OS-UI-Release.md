---
type: milestone
milestone: M5
status: completed
plan: "delivered"
---

# M5: Browser Bridge & Windows Release Packaging

See [[v1-Milestones]] and [[Browser-Bridge]].

## Delivered

- **`crates/native-host`** (`observerdl-native-host.exe` / `observerdl_native_host`):
  - `protocol.rs`: 1 MiB-capped 4-byte little-endian framed JSON (`ping`/`pong`, `catch_download`, `grab_links`, `accepted`, `bypass_required`, `rejected`), strict http/https URL and CR/LF/NUL header validation, cookie-redacting `Debug`, and volatile secret wipe/drop.
  - `pipe.rs`: per-user pipe name derived from `SHA-256(current user SID)` with explicit `SYSTEM` + current-user DACL, first-instance + remote-client rejection; `client.rs` relays stdio with bounded auto-launch of sibling `observerdl.exe` (`--start-minimized` / `--focus-grabber`).
  - `registration.rs`: Chromium/Firefox host manifest generation for deterministic extension ID `hkmpepnonfpmdgmflficndmognnfpkcp` and Firefox ID `observerdl@crvzs.xyz`; isolated-root testable `HKCU` register/unregister/status for Chrome, Edge, Brave, Firefox.
- **`crates/app` bridge integration:** coordinator named-pipe server (OFF unless configured; live app enables default user pipe), quiet ephemeral-cookie `CatchDownload` auto-start with toast and 1.5 s probe settle, `BypassRequired` on 401/403 or HTML login page with immediate header wipe, `GrabLinks` staging + focus signal, CLI `--start-minimized` / `--focus-grabber`, and Settings **BROWSER EXTENSION HOST (HKCU)** section with live status, extension IDs, and register/unregister buttons.
- **Unpacked MV3 extension (`extension/`):** shared vanilla JS/CSS/HTML mirrored into `chromium/` (deterministic RSA-2048 public key, no private key committed) and `firefox/` (fixed Gecko ID), icons, popup, `downloads.onCreated` catch/bypass logic, context menu *Send to ObserverDL*, and `README.md` load instructions.
- **Release packaging & legal:** per-user `installer/observerdl.iss` (`PrivilegesRequired=lowest`, `{localappdata}\ObserverDL`, AUMID `ObserverDL.ObserverDL`, HKCU manifests + uninstall cleanup), `scripts/build-release.ps1` (four binaries, optional resolver pubkey hex, portable zip with `portable.flag`, optional Inno build, `SHA256SUMS.txt`), `NOTICE`, `THIRD_PARTY.md`, `SOURCE-OFFER.md`, Winget 1.6 manifests under `winget/Crvzs.ObserverDL/0.1.0/`, and Windows GitHub Actions `.github/workflows/ci.yml`.
- **Tests:** native-host framing/validation/redaction/ID-derivation/registration/extension-manifest/PowerShell-parser tests, offline end-to-end named-pipe Coordinator tests (`Ping`/`Pong`, cookie catch with zero cookie leakage into SQLite/settings/logs, 401 `BypassRequired`, `GrabLinks` focus signal, oversized/invalid frame rejection), and engine HTML-login detection test.
