---
type: milestone
milestone: M1
status: in-progress
plan: "2026-12-16-m1-foundation-vault-http-engine"
---

# M1: Foundation, Vault & HTTP Engine

See [[v1-Milestones]], [[System-Overview]], and [[HTTP-Engine]].

## Deliverables

- Cargo workspace (`observerdl-core`, `observerdl-engine`, `observerdl-cli`) and validated Obsidian `vault/`.
- `observerdl-core`: domain model, `TransferBackend` trait, centralized branding config, portable-flag path resolver, SQLite WAL migrations/store, and Windows DPAPI secret helper.
- `observerdl-engine`: dynamic segmented HTTP engine with work-stealing, per-host adaptive capping, NTFS sparse `.part` writes, `If-Range` resume validation, and local mock HTTP server tests.
