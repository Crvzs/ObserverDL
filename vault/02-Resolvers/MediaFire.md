---
type: resolver
hoster: MediaFire
implementation: lua-script
status: implemented
milestone: M3
last_verified: "2026-12-17"
quirks: "Direct download button URL encoded/wrapped in page HTML; occasional CAPTCHA on burst requests."
---

# MediaFire

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single file pages resolved via sandboxed Lua (`mlua`).
- Extracts filename, optional size, and direct CDN download link.

## Implementation (v1)

- `resolvers/mediafire.lua` (embedded baseline + signed bundle manifest entry): `GET` landing page, extracts `a#downloadButton` with regex fallbacks, filename from `div.filename`/title/URL path, optional size from `span.file-size`/`div.file-size`, and returns a `Referer` header for the direct CDN URL.
- Captcha markers map to `CaptchaRequired`; removed-file markers map to `Offline`.

## Known Quirks

- Direct URL appears on the download landing page and may rotate per session.
- If a challenge or CAPTCHA is returned, emit `CaptchaRequired` honestly rather than attempting a bypass.
