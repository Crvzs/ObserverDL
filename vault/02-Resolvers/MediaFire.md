---
type: resolver
hoster: MediaFire
implementation: lua-script
status: planned
milestone: M3
last_verified: ""
quirks: "Direct download button URL encoded/wrapped in page HTML; occasional CAPTCHA on burst requests."
---

# MediaFire

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single file pages resolved via sandboxed Lua (`mlua`).
- Extracts filename, optional size, and direct CDN download link.

## Known Quirks

- Direct URL appears on the download landing page and may rotate per session.
- If a challenge or CAPTCHA is returned, emit `CaptchaRequired` honestly rather than attempting a bypass.
