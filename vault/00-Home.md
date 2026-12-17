---
type: moc
status: active
date: 2026-12-16
---

# ObserverDL — Second Brain

**ObserverDL** (working codename) is a Windows-first, zero-bloat modern download manager built in pure Rust (`egui` + `wgpu` + sandboxed `mlua`) in the **Observer OS** visual family.

> [!info] Core Philosophy
> Paste or catch any messy link (Mega files/folders, file hosters, direct HTTP, or video), preview cleanly in LinkGrabber, download fast with crash-safe resume, and auto-extract archives — with zero telemetry and zero background network calls on fresh install.

## Architecture

- [[System-Overview]] — End-to-end data flow, crate layout, and `TransferBackend` seam
- [[Architecture.canvas]] — Visual system diagram linking browser, UI, core, engine, and resolvers
- [[HTTP-Engine]] — Dynamic segmentation, work-stealing, NTFS sparse `.part` writes, and SQLite checkpoints
- [[Mega-Protocol]] — Public file/folder links, streaming AES-128-CTR offset decryption, `509` handling, and proxy pool
- [[Lua-Resolvers]] — Locked-down `mlua` sandbox, Ed25519-signed GitHub Releases bundles, and on-demand `yt-dlp`/LGPL `ffmpeg`
- [[Browser-Bridge]] — Unpacked MV3 extension, Windows native-messaging host, named pipe, and tray catch UX
- [[Observer-OS-UI]] — Observer OS grammar, typography, layout, and `--screenshot` pipeline

## Architecture Decisions (ADRs)

- [[ADR-001-egui-over-tauri]]
- [[ADR-002-custom-engine-over-aria2]]
- [[ADR-003-lua-resolver-sandbox]]
- [[ADR-004-ephemeral-browser-cookies]]

## Resolvers

![[Resolvers.base]]

- [[Mega]] | [[MediaFire]] | [[Gofile]] | [[Pixeldrain]] | [[Google-Drive]] | [[1Fichier]]

## Build Log & Roadmap

See [[v1-Milestones]] for full milestone details. **v1 (M1–M5) is complete:** M4 delivered the native [[Observer-OS-UI]] desktop app in `crates/app`, and M5 delivered the [[Browser-Bridge]] extension/native-host plus Windows release packaging in [[M5-Observer-OS-UI-Release]].

![[Roadmap.base]]
