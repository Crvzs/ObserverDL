---
type: resolver
hoster: Gofile
implementation: lua-script
status: planned
milestone: M3
last_verified: ""
quirks: "Requires ephemeral guest account token + websiteToken header against Gofile content API."
---

# Gofile

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single file and folder links resolved via Gofile JSON API in sandboxed Lua.
- Maps folder children into a grouped LinkGrabber package.

## Known Quirks

- API endpoints require an anonymous guest token and `Authorization: Bearer` + cookie/header pair scoped to the resolved session.
- Password-protected Gofile folders report `LoginRequired` / `Unsupported` cleanly in v1 unless handled via standard resolver failure types.
