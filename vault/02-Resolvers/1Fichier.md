---
type: resolver
hoster: 1Fichier
implementation: lua-script
status: implemented
milestone: M3
last_verified: "2026-12-17"
quirks: "Enforces wait timers / cooldowns between anonymous downloads; may restrict parallel ranges."
---

# 1Fichier

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public anonymous file links resolved via sandboxed Lua.

## Implementation (v1)

- `resolvers/1fichier.lua` (embedded baseline + signed bundle manifest entry): `GET` the file page, parses the first download form inputs, `POST`s the URL-encoded fields, then extracts the external download anchor (`location.href`/HTTP URL regex fallbacks).
- Returns a `Referer` header set to the original file URL.
- Captcha, removed-file, and rate-limit page markers map to `CaptchaRequired`, `Offline`, and `RateLimited` respectively.

## Known Quirks

- Free anonymous downloads frequently enforce IP cooldowns (`RateLimited`) and single-connection caps.
- Relies on [[HTTP-Engine]] per-host adaptive capping and non-range fallback when the server refuses multiple connections.
