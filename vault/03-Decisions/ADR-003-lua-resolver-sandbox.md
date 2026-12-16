---
type: adr
status: accepted
date: 2026-12-16
---

# ADR-003: Sandboxed Lua (`mlua`) for Updatable Site Resolvers

Part of [[00-Home]] | Details: [[Lua-Resolvers]] | Catalog: [[Resolvers.base]].

## Context

File hosters change page markup and API endpoints more often than the core desktop app should release full binary updates. At the same time, running untrusted or remotely updated scripts on a user's machine creates supply-chain and sandbox-escape risks.

## Decision

Run hoster resolvers (such as [[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], and [[1Fichier]]) as Lua scripts inside a locked-down `mlua` VM, distributed with an offline embedded baseline and optional Ed25519-signed `resolvers-bundle.tar.gz` + `.sig` updates on GitHub Releases.

## Consequences

- Lua scripts have no filesystem, OS, process, or FFI access; strict memory and instruction budgets cap execution.
- Outbound network requests pass exclusively through Rust HTTP helpers enforcing HTTPS-only transport, redirect caps, and response size caps.
- Updates are verified against a compiled-in Ed25519 public key before extraction, and automatic update checks remain **off by default** (opt-in in Settings + manual check).
- The same signed manifest distributes pinned release URLs and SHA-256 checksums for on-demand `yt-dlp` and LGPL `ffmpeg`.
