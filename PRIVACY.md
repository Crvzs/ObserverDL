# ObserverDL Privacy Policy

**Last updated:** December 18, 2026

This privacy policy covers both:

- **ObserverDL** — the local Windows 10/11 desktop download manager (`observerdl.exe` and its companion desktop binaries).
- **ObserverDL Browser Bridge** — the companion browser extension for Chromium browsers (Chrome, Edge, Brave) and Firefox.

ObserverDL is designed as a local, offline-first tool. **ObserverDL does not collect, transmit, sell, or share personal data.** There are no accounts, no analytics, no telemetry, no advertising, and no remote servers operated by ObserverDL.

## Summary

- **Zero personal data collection.** We do not collect names, email addresses, IP addresses, device identifiers, browsing history, or usage statistics.
- **Zero analytics or telemetry.** The desktop app and extension contain no tracking SDKs and send no usage reports.
- **Zero ObserverDL-operated servers.** Nothing is uploaded to us or to any ObserverDL cloud service.
- **Local-only browser communication.** The extension talks only to the ObserverDL app installed on the same computer.

## Desktop app (ObserverDL)

ObserverDL stores its configuration, download queue, download history, and recovery checkpoints locally on your PC (in `%APPDATA%\ObserverDL` for installed builds, or alongside the executable in portable mode).

- Proxy credentials you enter are encrypted at rest with Windows DPAPI and are never included in logs or telemetry.
- Archive passwords and browser session cookies used for a download are kept only in memory for that transfer and are never written to the database, settings files, logs, or crash reports.
- Network connections are made only to destinations you request: the download URLs you add, public hoster pages needed to resolve your links, and GitHub Releases when you explicitly check for or download optional components (such as signed resolver bundles, `yt-dlp`, or FFmpeg). ObserverDL makes no unsolicited startup network calls and has no background telemetry endpoint.
- ObserverDL does not operate any remote server that receives your data.

## Browser extension (ObserverDL Browser Bridge)

### Local-only communication

When you catch a download, use the hover video button, or choose **Send to ObserverDL**, the extension hands the request to the small ObserverDL native host (`observerdl-native-host.exe`) on the same computer using the browser's native-messaging feature. The native host forwards it over a Windows named pipe restricted to your current user account (current-user DACL). No data is sent to ObserverDL over the internet, because ObserverDL has no internet servers for this purpose.

### Ephemeral in-memory session cookies

For downloads that require your logged-in browser session, the extension reads the cookies that apply to that specific download URL only at the moment you download or catch it. Those cookies are:

- kept strictly in memory for that single hand-off to your own local ObserverDL app;
- never written to disk, extension storage, local storage, logs, or crash reports;
- never sent to ObserverDL or any other third party;
- discarded as soon as the request completes.

If ObserverDL cannot handle a site (for example, a strict anti-bot challenge or a download that must stay in the browser), the extension hands the URL back to your browser's own downloader so the download still succeeds. In that case the browser uses its normal cookie jar directly; the extension does not copy or store the cookies.

### What the extension stores locally

- **Preferences:** two on/off settings, `catchEnabled` (catch browser downloads) and `videoOverlayEnabled` (video hover button), saved in the browser's local extension storage on your device. Default: enabled.
- **Temporary media candidates:** while you browse, the extension passively notes media URLs that a page loads (for example, video files and stream playlists) together with basic technical details such as content type, size, and page title/filename. This list is kept in the browser's memory-only session storage (an in-memory cache is used where session storage is unavailable), capped at 20 entries per tab, and cleared when the tab closes or navigates to a new page. It is used only to populate the hover video quality/source menu and is never uploaded anywhere.
- **No cookie storage:** cookie values are never stored in extension storage, memory caches, or logs.

### Permissions and why they exist

- **Read your browsing activity on HTTP/HTTPS sites:** required to show the optional hover download button on pages with videos and to notice media responses so the quality menu can list them.
- **Downloads:** used to cancel a browser download only after ObserverDL accepts it, and to start a browser download when ObserverDL asks the browser to handle a URL.
- **Cookies:** used only to read the cookies for a specific download URL at the moment you request it, for the single in-memory hand-off described above.
- **Context menus:** adds the right-click **Send to ObserverDL** action for links and selected text.
- **Storage:** saves the two preference toggles and the temporary media-candidate list described above.
- **Native messaging:** communicates only with the ObserverDL desktop app on the same computer.

The extension does not request the `tabs` permission and does not read your browsing history.

## Data sharing and sale

ObserverDL does **not** sell, rent, trade, or share your data with third parties. We do not use your data for advertising, profiling, or creditworthiness decisions. We do not transfer data to any third party except when you explicitly download a file from a third-party URL that you chose, which connects your computer directly to that host.

## Children's privacy

ObserverDL is not directed to children under 13 and does not knowingly collect personal information from anyone, including children.

## Changes to this policy

If this policy changes, the updated version will be committed to this repository with a new **Last updated** date. Because ObserverDL collects no personal data, we do not anticipate substantive changes.

## Contact

Questions about this policy or ObserverDL's privacy practices can be filed at the public issue tracker: <https://github.com/Crvzs/ObserverDL/issues>.

ObserverDL is open-source software licensed under the MIT License. Source code: <https://github.com/Crvzs/ObserverDL>.
