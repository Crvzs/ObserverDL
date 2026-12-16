---
type: milestone
milestone: M1
status: completed
plan: "2026-12-16-m1-foundation-vault-http-engine"
---

# M1: Foundation, Vault & HTTP Engine

See [[v1-Milestones]], [[System-Overview]], and [[HTTP-Engine]].

## Deliverables

- Cargo workspace (`observerdl-core`, `observerdl-engine`, `observerdl-cli`) and validated Obsidian `vault/`.
- `observerdl-core`: domain model, centralized branding config, portable-flag path resolver, atomic settings, filename/path sanitizer, SQLite WAL migrations/store, and Windows DPAPI secret helper.
- `observerdl-engine`: `TransferBackend` trait, `SpeedLimiter` token bucket, dynamic segmented HTTP engine with work-stealing, per-host adaptive capping, NTFS sparse `.part` writes, `If-Range` resume validation, and local mock HTTP server tests.
- `observerdl-cli`: headless smoke binary supporting `--check`, `--data-dir`, `download`, `status`, `resume`, and graceful `Ctrl+C` pause handling.

## Verification

- `cargo test --workspace --all-features` (includes `vault_integrity`, `http_engine`, `throttle_and_server`, and `cli_e2e`)
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo clippy --workspace --all-targets -- -D warnings`
