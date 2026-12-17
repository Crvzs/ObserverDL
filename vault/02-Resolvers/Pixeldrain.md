---
type: resolver
hoster: Pixeldrain
implementation: lua-script
status: implemented
milestone: M3
last_verified: "2026-12-17"
quirks: "Simple `/api/file/{id}` and `/api/list/{id}` JSON; rate-limits high-volume IPs."
---

# Pixeldrain

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public single files (`/u/<id>`) and lists/albums (`/l/<id>`) resolved via Pixeldrain public API.

## Implementation (v1)

- `resolvers/pixeldrain.lua` (embedded baseline + signed bundle manifest entry): `GET /api/file/{id}/info` for single files and `GET /api/list/{id}` for albums.
- Items point at `https://pixeldrain.com/api/file/{id}?download` with a `Referer` header; album items share the list title as `group`.
- `404`/upstream failures map to `Offline` and `429` maps to `RateLimited`.

## Known Quirks

- Free anonymous quota limits can return `429` / `RateLimited`; surface typed `RateLimited` status cleanly.
- Supports `Range` requests on direct file API endpoints for segmented downloads via [[HTTP-Engine]].
