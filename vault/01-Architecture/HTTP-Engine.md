---
type: architecture
milestone: M1
status: active
---

# HTTP Engine

Part of [[System-Overview]] | Decision context: [[ADR-002-custom-engine-over-aria2]].

## Dynamic Segmentation & Work-Stealing

- Supports up to $N$ parallel connections per file (default 8–16, configurable up to 32).
- When a worker finishes its assigned byte range, it inspects active workers and **steals half of the largest remaining unstarted/active range** above a minimum chunk threshold (1 MiB) so slow sockets never stall the tail at 99%.
- **Per-host adaptive capping:** Remembers hosts that reject parallel connections (`429`, `503`, or connection resets) and reduces concurrency gracefully.
- **Non-range fallback:** Falls back to a clean single-stream download when the server omits `Accept-Ranges: bytes` or ignores `Range` requests.

## Crash-Safe Disk Writes & Resume Invariants

- **Straight-to-disk writes:** Allocates or opens NTFS sparse files directly at the final destination with a `.part` suffix (avoiding slow post-download chunk concatenation).
- **SQLite WAL checkpoints:** Chunk progress offsets persist to SQLite (WAL mode) only **after** buffered bytes flush to disk.
- **Validator checks:** Resuming sends `If-Range` with stored `ETag` or `Last-Modified`. If the server returns `200 OK` (resource changed) instead of `206 Partial Content`, the transfer resets cleanly rather than corrupting the file.
- **Windows path safety:** Handles `\\?\` extended-length paths and reserved filenames (`CON`, `NUL`, etc.).

## Speed Limits & Proxy Scope

- Enforces global and per-item token-bucket bandwidth limits.
- General HTTP downloads stay direct by default; optional Settings toggle can route HTTP transfers through the user-supplied proxy pool (never applied silently to resolver/tool updates).
