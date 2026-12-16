---
type: resolver
hoster: Pixeldrain
implementation: lua-script
status: planned
milestone: M3
last_verified: ""
quirks: "Simple `/api/file/{id}` and `/api/list/{id}` JSON; rate-limits high-volume IPs."
---

# Pixeldrain

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single files (`/u/<id>`) and lists/albums (`/l/<id>`) resolved via Pixeldrain public API.

## Known Quirks

- Free anonymous quota limits can return `429` / `RateLimited`; surface typed `RateLimited` status cleanly.
- Supports `Range` requests on direct file API endpoints for segmented downloads via [[HTTP-Engine]].
