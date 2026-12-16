---
type: milestone
milestone: M3
status: planned
plan: "TBD"
---

# M3: Sandboxed Lua Resolvers & On-Demand Media Tools

See [[v1-Milestones]], [[Lua-Resolvers]], and [[Resolvers.base]].

## Deliverables

- Locked-down `mlua` sandbox with memory/instruction budgets and HTTPS-only Rust HTTP helpers.
- Embedded baseline scripts + Ed25519-signed GitHub Releases bundle updater (auto-check off by default).
- First-party v1 resolvers: [[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], and [[1Fichier]].
- On-demand checksum-verified `yt-dlp` and LGPL `ffmpeg` installer + `YtDlpBackend`.
