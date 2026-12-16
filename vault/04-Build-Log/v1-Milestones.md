---
type: roadmap
status: active
date: 2026-12-16
---

# ObserverDL v1 Milestones

Back to [[00-Home]]. Live table: [[Roadmap.base]].

## Milestone Breakdown

1. **[[M1-Foundation-HTTP-Engine]]** — Git repository, Cargo workspace, Obsidian second-brain `vault/`, `crates/core` domain + SQLite WAL store + DPAPI + portable path boundaries, and `crates/engine` dynamic segmented HTTP downloader with work-stealing, NTFS sparse `.part` writes, and mock HTTP test harness.
2. **[[M2-Mega-Proxy-Pool]]** — Native [[Mega-Protocol]] public file/folder decryption, streaming AES-128-CTR offset math, HTTP `509` clean pause + Win32 local IP/route change auto-resume, and DPAPI-protected BYO HTTP/SOCKS5 proxy pool.
3. **[[M3-Lua-Resolvers-Media]]** — Locked-down `mlua` sandbox ([[Lua-Resolvers]]), Ed25519-signed GitHub Releases bundle loader, v1 hoster scripts ([[MediaFire]], [[Gofile]], [[Pixeldrain]], [[Google-Drive]], [[1Fichier]]), and on-demand checksum-verified `yt-dlp` + LGPL `ffmpeg`.
4. **[[M4-Browser-Bridge-Extractor]]** — Unpacked MV3 browser extension + `crates/native-host` named-pipe bridge ([[Browser-Bridge]]) with ephemeral session cookies, plus archive auto-extraction (`.zip`, `.7z`, `.rar`) with zip-slip protection and inline password handling.
5. **[[M5-Observer-OS-UI-Release]]** — [[Observer-OS-UI]] (`eframe`/`egui` + `wgpu` DX12/WARP), Observer OS theme & fonts, system tray + Windows toasts, `--screenshot` verification pipeline, Inno Setup installer, portable zip, `SHA256SUMS.txt`, and Winget manifest.
