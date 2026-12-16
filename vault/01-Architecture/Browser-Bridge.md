---
type: architecture
milestone: M4
status: planned
---

# Browser Bridge

Part of [[System-Overview]] | Decision context: [[ADR-004-ephemeral-browser-cookies]].

## Unpacked MV3 Extension (`extension/`)

- Targets Chromium (Chrome, Edge, Brave) and Firefox using Manifest V3.
- Ships unpacked/developer-mode in v1 with a deterministic Chromium `"key"` and fixed Firefox `gecko.id` so `native-host.exe` can strictly allowlist exact extension IDs now and seamlessly transition to Chrome Web Store / AMO later.

## Native Messaging & Local Named Pipe

- `crates/native-host` speaks Chrome/Firefox length-prefixed JSON on `stdio` and forwards validated schemas over a Windows local named pipe to `crates/app`.
- If the desktop app is closed when a catch arrives, `native-host.exe` launches it (minimized to tray for direct auto-start downloads, or raised on LinkGrabber for context-menu links).
- In portable mode, Settings offers an unprivileged `HKCU` **Register / Unregister Browser Extension Host** toggle.

## Catch Modes & Ephemeral Cookies

- **Direct downloads (`downloads.onCreated`):** GET downloads auto-start immediately into the default downloads folder with a quiet Windows toast. POST-initiated downloads stay in the browser.
- **Context menu (*Send to ObserverDL*):** Stages hoster or folder links in LinkGrabber and focuses the window for inspection.
- **Ephemeral session auth:** Passes in-memory `Referer`, `User-Agent`, and single-URL `Cookie` headers for logged-in direct downloads. Never written to disk, SQLite, or logs; wiped immediately after completion/failure. On `401`/`403` or HTML login responses, issues a short-lived one-time bypass token back to the browser.
