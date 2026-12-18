# Chrome Web Store Submission Guide — ObserverDL Browser Bridge

Copy-paste-ready listing text, permission justifications, privacy disclosures, and a
publish checklist for the Chromium build of the ObserverDL Browser Bridge extension.

---

## 1. Store Listing

| Field | Value |
| --- | --- |
| **Extension name** | `ObserverDL Browser Bridge` |
| **Short name** | `ObserverDL` |
| **Short summary** (max 132 characters) | `Catch browser downloads and send webpage videos straight to your local ObserverDL download manager.` |
| **Category** | `Productivity` (alternate: `Tools`) |
| **Language** | `English` |
| **Homepage URL** | `https://github.com/Crvzs/ObserverDL` |
| **Support URL** | `https://github.com/Crvzs/ObserverDL/issues` |
| **Privacy policy URL** | `https://github.com/Crvzs/ObserverDL/blob/main/PRIVACY.md` |

### Full description (copy-paste)

```text
ObserverDL Browser Bridge connects your browser to the free ObserverDL desktop download manager for Windows 10 and 11. It catches downloads you start in your browser and hands them to ObserverDL so they finish faster, survive interruptions, and stay organized — while keeping everything on your own computer.

WHAT YOU GET

• Catch browser downloads — Start a download in Chrome, Edge, or Brave and ObserverDL picks it up automatically. Only when ObserverDL confirms it has taken the file does the browser copy disappear, so you never lose a download.

• Download videos with one click — Hover over a video on a webpage and a compact Download button appears at the corner of the player. Click Download to send the best available video or audio stream straight to ObserverDL. Open the small arrow to choose another quality or source, or choose "Send page to Grabber (yt-dlp)" to let ObserverDL find the video on pages that use protected or built-in players.

• Keep logged-in downloads working — For sites that require your signed-in browser session, the bridge passes the needed session along to the ObserverDL app on your PC in memory only, for that single download. Nothing is saved, logged, or sent anywhere else.

• Never lose a download to a stubborn site — If a website requires your browser's own login or anti-bot check, ObserverDL hands the download straight back to your browser so the file still saves.

• Send links and pages from anywhere — Right-click any link or selected text and choose "Send to ObserverDL" to add it to ObserverDL's Link Grabber. You can also send the current tab from the toolbar popup.

• Stay in control — The popup shows whether ObserverDL is connected and includes two simple switches: catch browser downloads and show the video hover button. Both are on by default and can be turned off at any time.

PRIVATE BY DESIGN

• No accounts, no sign-up, no ads, no analytics, no telemetry, and no ObserverDL cloud service.
• The extension talks only to the ObserverDL app installed on your own computer.
• Session cookies used for a download stay in memory for that one hand-off and are never stored on disk or in the browser's extension storage.
• Your browsing stays yours. ObserverDL does not sell, rent, or share your data.

ObserverDL Browser Bridge works alongside the free ObserverDL desktop app for Windows 10/11. Without ObserverDL running, downloads simply stay in your browser and nothing is interrupted.
```

---

## 2. Single-Purpose Statement

```text
ObserverDL Browser Bridge has one purpose: to hand downloads, links, and webpage media that you choose to save over to the local ObserverDL desktop app on the same computer, or back to your browser's own downloader when ObserverDL cannot handle the request.
```

---

## 3. Permission Justifications

Paste each justification into the matching field in the Chrome Web Store **Privacy practices** tab. All permissions exist to support the single purpose above.

| Permission / scope | Plain-English justification |
| --- | --- |
| `activeTab` | Lets the toolbar popup read the current tab's address only after you click the extension icon, so the "Send current tab to Grabber" button can send that page to ObserverDL. The address is used only for the action you clicked and is never collected or stored. |
| `downloads` | Used in two user-initiated ways: to cancel and remove a browser download only after the local ObserverDL app confirms it accepted that file, and to start a browser download when ObserverDL asks the browser to handle an authenticated or anti-bot-protected URL. The extension does not collect or share download history. |
| `cookies` | Reads the cookies that apply to a specific download or video URL at the moment you catch or download it, hands them in memory to the local ObserverDL app on your PC for that single transfer, and immediately discards them. Cookies are never written to storage, logged, or sent to any remote server. This is required so downloads behind a login work with ObserverDL. |
| `contextMenus` | Adds the right-click "Send to ObserverDL" menu item for links and selected text so you can stage links in ObserverDL's Link Grabber. |
| `nativeMessaging` | Connects only to the ObserverDL native host installed on the same computer so download and video requests can be passed to the local ObserverDL desktop app. No remote server is contacted. |
| `storage` | Saves two local on/off preferences (catch browser downloads and show the video hover button) in local extension storage. Also stores the short-lived list of detected media URLs for the hover menu in memory-only session storage, capped at 20 per tab and cleared when the tab closes or navigates. No personal data is stored. |
| `webRequest` | Read-only observation of response headers (content type and content length) for media requests on pages you visit, used solely to detect video and audio URLs so the hover video button can offer quality/source choices. The extension does not block, modify, or redirect any request and does not request blocking access. |
| Host permission: `http://*/*` | Allows the optional hover download button to appear over videos on HTTP pages, allows browser downloads from HTTP sites to be handed to ObserverDL, and lets the read-only media detector notice media responses on those pages. |
| Host permission: `https://*/*` | Same purpose for HTTPS pages, which is where nearly all video players and download links live. Without this, the hover button and media quality list could not work on arbitrary sites. |

**Note — `tabs` permission is intentionally not requested.** Tab identifiers arrive automatically with extension messages and user actions, the popup can read the active tab URL through `activeTab` and the site permissions above when you click the toolbar button, and tab-closed/navigated events used to clear the temporary media list work without the `tabs` permission. No extra permission is needed.

---

## 4. Data Use / Privacy Disclosures (Privacy Practices Tab)

### What user data do you plan to collect from users now or in the future?

Leave **every checkbox unchecked**:

- [ ] Personally identifiable information
- [ ] Health information
- [ ] Financial and payment information
- [ ] Authentication information
- [ ] Personal communications
- [ ] Location
- [ ] Web history
- [ ] User activity
- [ ] Website content

**Why all are unchecked:** ObserverDL does not collect or retain any user data. Cookies needed for a single download are read transiently in memory and handed only to the user's own local ObserverDL app; they are never stored, logged, analyzed, or transmitted off the device. Detected media URLs live only in memory-only session storage to populate the hover menu and are cleared on navigation/tab close. The two preference switches stay on the user's device.

### Certifications

- [x] **I certify that I do not sell or transfer user data to third parties, outside of the approved use cases.**
- [x] **I do not use or transfer user data for purposes that are unrelated to my item's single purpose.**
- [x] **I do not use or transfer user data to determine creditworthiness or for lending purposes.**

### Remote code

Select: **No, I am not using remote code.**

All code executed by the extension is included in the uploaded package. The extension does not load or execute scripts from remote servers. (Optional media tools such as `yt-dlp` and FFmpeg are managed separately by the ObserverDL desktop app on the user's PC, not by the extension.)

### Privacy policy

`https://github.com/Crvzs/ObserverDL/blob/main/PRIVACY.md`

### Reviewer notes (optional field)

```text
ObserverDL Browser Bridge is a companion for the free open-source ObserverDL desktop app for Windows 10/11 (https://github.com/Crvzs/ObserverDL). It catches browser downloads, shows a hover Download button over webpage videos, and forwards requests to the local app through native messaging. Without the desktop app installed, downloads remain in the browser and the video button shows "Start ObserverDL". No account is required. No data is collected, sold, or sent to any ObserverDL server.
```

---

## 5. Publish Checklist

1. **Confirm the branch is merged / version is final.** The extension manifest version is synced from the workspace `Cargo.toml` (three-part semver) by the packaging script; do not bump versions only for upload.
2. **Run the packaging script:**

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-extension.ps1
   ```

   This produces:

   - `dist/observerdl-chromium-cws-<version>.zip` — Chrome Web Store upload package.
   - `dist/observerdl-firefox-amo-<version>.zip` — Firefox AMO upload package.

   The script copies only runtime files, strips `"key"` from the packaged Chromium manifest (leaving `extension/chromium/manifest.json` on disk untouched for unpacked Developer Mode), preserves `browser_specific_settings.gecko.id` for Firefox, validates exact icon dimensions, and syncs the manifest version from `Cargo.toml`.
3. **Upload `dist/observerdl-chromium-cws-<version>.zip`** as a new item in the [Chrome Developer Dashboard](https://chrome.google.com/webstore/devconsole). Do **not** zip the unpacked folder manually with its `"key"` field — the Chrome Web Store rejects packages containing `"key"`.
4. **Copy the Store Extension ID.** After the first upload, the dashboard assigns a 32-character extension ID (letters `a`–`p`). Copy it from the extension's dashboard URL or item details.
5. **Authorize the Store ID in ObserverDL's native host** (a one-line change in each place):
   - `crates/native-host/src/registration.rs`:
     ```rust
     pub const CHROMIUM_STORE_EXTENSION_ID: Option<&str> = Some("<your-32-char-store-id>");
     ```
   - `installer/observerdl.iss` (inside `[Code]` constants):
     ```pascal
     ChromiumStoreExtensionId = '<your-32-char-store-id>';
     ```
   The unpacked Developer Mode ID (`hkmpepnonfpmdgmflficndmognnfpkcp`) always stays allowed alongside the Store ID. Rebuild ObserverDL (and the installer, if shipping one) so the generated `chromium-host.json` lists both origins in `allowed_origins`, then reinstall or use **Register Browser Host** in ObserverDL Settings.
6. **Fill in the listing** using Section 1 (name, short summary, full description, category, URLs).
7. **Upload store graphics** (see Section 6 below).
8. **Complete the Privacy practices tab** using Section 3 (permission justifications) and Section 4 (data-use checkboxes, certifications, remote-code answer, privacy policy URL).
9. **Submit for review.** Once approved and published, install the Store build in Chrome/Edge/Brave alongside the ObserverDL app and confirm the popup shows **Connected** and a test video download shows **Sent ✓** (or **Browser DL ✓** on a protected site).
10. **Future releases:** update code, bump `Cargo.toml` version, re-run `scripts/package-extension.ps1`, upload the new `dist/observerdl-chromium-cws-<version>.zip`. The Store Extension ID does not change, so no native-host ID update is needed.

---

## 6. Store Graphic Asset Checklist

| Asset | Requirement | Source in this repo |
| --- | --- | --- |
| **Store icon** | 128×128 PNG, square, opaque background | `extension/shared/icons/icon128.png` (identical copy in `extension/chromium/icons/icon128.png`) |
| **Screenshots** (1–5, required) | 1280×800 PNG (or 640×400), 24-bit, no alpha requirement | Resize from `docs/screenshots/` (source files are 1600×1000, same 16:10 aspect): `drawer.png`, `grabber.png`, `completed.png`, `resolvers.png`, `settings.png` |
| **Small promo tile** (optional) | 440×280 PNG/JPEG | Optional — dark ink tile with Sodium ring + Bone arrow mark from `assets/logo/observerdl.svg` |
| **Marquee promo tile** (optional) | 1400×560 PNG/JPEG | Optional — ObserverDL wordmark on `#111110` with the eight-band rainbow rule |
| **Promotional video** (optional) | YouTube URL | Optional — show hovering a video and clicking Download |

Suggested screenshot order for the listing: `grabber.png` (Link Grabber), `drawer.png` (active segmented download), `completed.png` (completed + auto-extract), `resolvers.png` (media tools), `settings.png` (settings).

---

## 7. Quick Reference: Permission List in `manifest.json`

```text
activeTab, downloads, cookies, contextMenus, nativeMessaging, storage, webRequest
host_permissions: http://*/*, https://*/*
```

Every permission above has a matching justification in Section 3. No `tabs` permission is declared.
