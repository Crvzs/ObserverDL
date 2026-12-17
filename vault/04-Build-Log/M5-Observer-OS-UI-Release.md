---
type: milestone
milestone: M5
status: planned
plan: "TBD"
---

# M5: Browser Bridge & Windows Release Packaging

See [[v1-Milestones]] and [[Browser-Bridge]].

## Deliverables

- Unpacked MV3 extension (`extension/`) with deterministic Chromium key and Firefox `gecko.id`.
- `crates/native-host` (`stdio` <-> local Windows named pipe) with ephemeral in-memory cookies and `401`/`403` bypass tokens.
- Per-user Inno Setup installer, portable zip, `SHA256SUMS.txt`, `THIRD_PARTY.md`/`NOTICE`/`SOURCE-OFFER.md`, and Winget manifest.
