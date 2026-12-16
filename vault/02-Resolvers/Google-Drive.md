---
type: resolver
hoster: Google-Drive
implementation: lua-script
status: planned
milestone: M3
last_verified: ""
quirks: "Large public files trigger virus-scan confirmation HTML form requiring confirm token."
---

# Google Drive

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Publicly shared files (`Anyone with the link`) without Google account login.

## Known Quirks

- Small files redirect directly; larger files return an HTML confirmation warning page (`confirm=` / `uuid=` token) that the Lua resolver parses and follows over HTTPS.
- Quota-exceeded public files (`403` / quota error) report `RateLimited` cleanly.
