---
type: resolver
hoster: Gofile
implementation: lua-script
status: implemented
milestone: M3
last_verified: "2026-12-17"
quirks: "Requires ephemeral guest account token + websiteToken header against Gofile content API."
---

# Gofile

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single file and folder links resolved via Gofile JSON API in sandboxed Lua.
- Maps folder children into a grouped LinkGrabber package.

## Implementation (v1)

- `resolvers/gofile.lua` (embedded baseline + signed bundle manifest entry): `POST /accounts` for a guest token, then `GET /contents/{id}?wt=4fd6sg89d7s6` with `Authorization: Bearer`, `Cookie: accountToken=`, and `X-Website-Token`.
- Recursively expands folders up to depth 2 / 500 items, returning `Referer` + `Cookie` headers per direct item and the folder name as `group`.
- Missing/forbidden/rate-limited responses map to typed `Offline`/`LoginRequired`/`RateLimited` failures.

## Known Quirks

- API endpoints require an anonymous guest token and `Authorization: Bearer` + cookie/header pair scoped to the resolved session.
- Password-protected Gofile folders report `LoginRequired` / `Unsupported` cleanly in v1 unless handled via standard resolver failure types.
