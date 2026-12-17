---
type: resolver
hoster: Google-Drive
implementation: lua-script
status: implemented
milestone: M3
last_verified: "2026-12-17"
quirks: "Large public files trigger virus-scan confirmation HTML form requiring confirm token."
---

# Google Drive

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Publicly shared files (`Anyone with the link`) without Google account login.

## Implementation (v1)

- `resolvers/google_drive.lua` (embedded baseline + signed bundle manifest entry): `GET /file/d/{id}/view` (and `/open?id=` / `/uc?id=` forms), extracts the page title and `form#download-form` tokens (`confirm`, `uuid`, `at`), and builds `https://drive.google.com/uc?export=download&id=...` with any confirmation tokens.
- Returns a `Referer` header for the download URL.
- Quota markers (including `403` quota pages) map to `RateLimited`, access-request pages to `LoginRequired`, unusual-traffic captcha pages to `CaptchaRequired`, and missing files to `Offline`.

## Known Quirks

- Small files redirect directly; larger files return an HTML confirmation warning page (`confirm=` / `uuid=` token) that the Lua resolver parses and follows over HTTPS.
- Quota-exceeded public files (`403` / quota error) report `RateLimited` cleanly.
