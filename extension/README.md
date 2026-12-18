# ObserverDL Browser Bridge Extension (Unpacked MV3)

The v1 browser extension ships as an **unpacked / developer-mode** Manifest V3 build for
Chromium browsers (Chrome, Edge, Brave) and Firefox. It talks to ObserverDL through the tiny
`observerdl-native-host.exe` local native-messaging relay, which forwards requests over a
current-user-scoped Windows named pipe to `observerdl.exe`.

No build step is required: `extension/chromium/` and `extension/firefox/` are directly loadable.
The canonical shared source lives in `extension/shared/`; the files inside `chromium/` and
`firefox/` are identical copies kept in sync (checked by a Rust test).

## What it does

- **Direct download catch (`downloads.onCreated`):** GET/file downloads from `http://` or
  `https://` are handed to ObserverDL with the browser's `Referer`, `User-Agent`, and a
  single-URL `Cookie` header. Cookies stay strictly in memory for that one transfer and are
  never written to extension storage, ObserverDL SQLite, settings, or logs.
- **POST / non-file downloads untouched:** `blob:`, `data:`, `file:`, extension-initiated
  downloads, and anything not an `http://`/`https://` URL are left entirely to the browser.
- **Safe cancellation:** the browser download item is cancelled and erased only after the
  native host replies `Accepted`. If ObserverDL rejects the link or the host is not reachable,
  the browser download proceeds undisturbed.
- **Login bypass (`401`/`403`/HTML login page):** ObserverDL replies with `BypassRequired` and a
  one-time token (60 s). The extension records a one-time in-memory bypass for that URL and
  re-triggers the browser's own downloader once, so there is no interception loop.
- **Context menu *Send to ObserverDL*:** right-click a link or selected text containing links
  to stage them in ObserverDL's **Grabber** and raise the window.
- **Hover video download button (`content.js`):** hovering any visible `<video>` (even under
  custom transparent player controls) shows a compact ObserverDL pill anchored to the player,
  isolated in a closed Shadow DOM. Click **Download** for the best detected stream, open the
  chevron menu to pick a quality/source (`1080p · MP4 · 14.2 MB`, etc.) or **Send page to
  Grabber (yt-dlp)**, or click **×** to dismiss it for that video/tab session. Direct media is
  sent to ObserverDL with in-memory session cookies and the page referer; if ObserverDL replies
  `bypass_required`, the browser downloader takes over once so the file still saves. `.m3u8`
  manifests and `blob:` players route to the Grabber (yt-dlp fallback).
- **Passive media sniffer (`background.js`):** read-only `webRequest.onResponseStarted`
  observation records direct video/audio responses per tab in memory-only session storage
  (`chrome.storage.session`, with an in-memory fallback), skipping tiny (< 100 KB) files and
  raw `.ts`/`.m4s` segments, capped at 20 deduplicated entries per tab, and cleared on tab
  close or navigation.
- **Toolbar popup:** shows live native-host connection status, on/off toggles for automatic
  catching and the video hover button (`videoOverlayEnabled`, enabled by default), and a
  *Send current tab to Grabber* button.

## Register the native host (no admin required)

1. Run ObserverDL (`observerdl.exe`). In the installed build the per-user Inno Setup installer
   already registers the host under `HKCU` and writes the manifests into
   `%APPDATA%\ObserverDL\native-host\`.
2. For portable or manual setups, open **Settings → BROWSER EXTENSION HOST (HKCU)** in
   ObserverDL and click **Register Browser Host**. This writes the Chromium and Firefox host
   manifests and registers `HKCU` keys for Chrome, Edge, Brave, and Firefox. No administrator
   rights or UAC prompt are needed. **Unregister Browser Host** removes them again.

You can also verify the manifests manually:

- Chromium manifest: `%APPDATA%\ObserverDL\native-host\chromium-host.json`
- Firefox manifest: `%APPDATA%\ObserverDL\native-host\firefox-host.json`

Registry keys written (all per-user `HKCU`):

- `HKCU\Software\Google\Chrome\NativeMessagingHosts\xyz.crvzs.observerdl`
- `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\xyz.crvzs.observerdl`
- `HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\xyz.crvzs.observerdl`
- `HKCU\Software\Mozilla\NativeMessagingHosts\xyz.crvzs.observerdl`

## Load the unpacked extension

### Chrome, Edge, or Brave

1. Open `chrome://extensions` (or `edge://extensions`, `brave://extensions`).
2. Enable **Developer mode**.
3. Click **Load unpacked** and select the `extension/chromium/` folder.
4. Confirm the extension ID is `hkmpepnonfpmdgmflficndmognnfpkcp` (derived from the
   deterministic public `"key"` in `manifest.json`; see note below).
5. Pin the ObserverDL toolbar icon for quick access to the popup.

### Firefox

1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on…** and select `extension/firefox/manifest.json`.
   (Temporary add-ons stay loaded until Firefox restarts; for a persistent unpacked install,
   sign the extension or use a Firefox Developer Edition/ESR profile with
   `xpinstall.signatures.required = false`.)
3. The add-on ID is fixed as `observerdl@crvzs.xyz`, matching the Firefox host manifest's
   `allowed_extensions`.

## Notes on the Chromium `"key"` and Chrome Web Store packaging

`extension/chromium/manifest.json` contains a fixed RSA-2048 public key (SPKI, base64) so the
unpacked extension always gets the deterministic ID `hkmpepnonfpmdgmflficndmognnfpkcp` and
matches the native-messaging host manifest's `allowed_origins`. No private key is stored in this
repository.

For Chrome Web Store uploads, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-extension.ps1
```

That writes clean upload archives under `dist/`: `observerdl-chromium-cws-<version>.zip`
(with `"key"` stripped from the packaged manifest only — the on-disk manifest is untouched) and
`observerdl-firefox-amo-<version>.zip` (preserving `browser_specific_settings.gecko.id`). The
Chrome Web Store assigns a Store Extension ID on first upload; paste it into
`CHROMIUM_STORE_EXTENSION_ID` in `crates/native-host/src/registration.rs` and
`ChromiumStoreExtensionId` in `installer/observerdl.iss` so both the Developer Mode ID and the
Store ID are allowed. See [CHROMEWEBSTORE.md](../CHROMEWEBSTORE.md) and
[PRIVACY.md](../PRIVACY.md).

## Troubleshooting

- **Popup says "ObserverDL host is not running":** launch `observerdl.exe`, or make sure
  `observerdl-native-host.exe` sits in the same folder as `observerdl.exe`, then click
  **Register Browser Host** again in Settings.
- **Extension ID mismatch:** only load `extension/chromium/` for Chromium browsers and
  `extension/firefox/` for Firefox; do not copy or rename the folders. If you installed the
  extension from the Chrome Web Store, make sure its assigned Store ID is set in
  `CHROMIUM_STORE_EXTENSION_ID` (and in the installer) and the native host was re-registered.
- **No interception:** check the popup's catch toggle and confirm the site uses an `http://`
  or `https://` URL (blob/data/file downloads intentionally stay in the browser).
- **No video hover button:** check the popup's **Video hover button** toggle; videos smaller
  than 160×90 or hidden tracking pixels are intentionally ignored.
