---
type: milestone
milestone: M4
status: planned
plan: "TBD"
---

# M4: Browser Bridge & Archive Auto-Extractor

See [[v1-Milestones]] and [[Browser-Bridge]].

## Deliverables

- Unpacked MV3 extension (`extension/`) with deterministic Chromium key and Firefox `gecko.id`.
- `crates/native-host` (`stdio` <-> local Windows named pipe) with ephemeral in-memory cookies and `401`/`403` bypass tokens.
- Multi-part `.zip`, `.7z`, and `.rar` extractor with zip-slip canonical path checks, Windows reserved-name/`\\?\` safety, and non-destructive `Password needed` handling.
