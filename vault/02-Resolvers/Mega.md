---
type: resolver
hoster: Mega
implementation: native-rust
status: planned
milestone: M2
last_verified: ""
quirks: "Streaming AES-128-CTR decryption; HTTP 509 IP quota paused cleanly with Win32 IP-change auto-resume or BYO proxy pool."
---

# Mega

See [[Mega-Protocol]] and [[Resolvers.base]].

## Scope (v1)

- Public single file links (`#!<id>!<key>` and `/file/<id>#<key>`).
- Public folder links (`/folder/<id>#<key>`), expanding into grouped packages in LinkGrabber.
- No Mega Pro login or persistent account cookies in v1.

## Known Quirks

- Bandwidth quota triggers HTTP `509` on chunk fetches.
- Must pause cleanly with zero lost bytes and resume automatically when Windows detects a local interface/route change (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) or rotate across the user's BYO proxy pool.
