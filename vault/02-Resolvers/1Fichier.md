---
type: resolver
hoster: 1Fichier
implementation: lua-script
status: planned
milestone: M3
last_verified: ""
quirks: "Enforces wait timers / cooldowns between anonymous downloads; may restrict parallel ranges."
---

# 1Fichier

See [[Lua-Resolvers]] and [[Resolvers.base]].

## Scope (v1)

- Public anonymous file links resolved via sandboxed Lua.

## Known Quirks

- Free anonymous downloads frequently enforce IP cooldowns (`RateLimited`) and single-connection caps.
- Relies on [[HTTP-Engine]] per-host adaptive capping and non-range fallback when the server refuses multiple connections.
