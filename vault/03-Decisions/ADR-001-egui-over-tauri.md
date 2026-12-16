---
type: adr
status: accepted
date: 2026-12-16
---

# ADR-001: Pure Rust + egui over Tauri 2

Part of [[00-Home]] | UI details: [[Observer-OS-UI]].

## Context

ObserverDL needs a Windows-first desktop UI that feels crisp at 60fps for live speed/segment bars, stays ultra-light when minimized to the system tray, ships a small (~15 MB) base binary, and maintains direct visual continuity with `Audio-Music-Converter` in the Observer OS family.

## Decision

Build the desktop app in pure Rust using `eframe` / `egui` on `wgpu` (Direct3D 12 with automatic Windows WARP software fallback) instead of Tauri 2 (WebView2 + Node/TS frontend).

## Consequences

- Single primary toolchain (`cargo`) with zero Node/TS frontend build or WebView2 runtime boundaries.
- Lower open-window memory footprint (~20 MB vs ~60 MB for WebView2) and minimal idle tray footprint.
- Complex nested LinkGrabber trees require deliberate hand-crafted `egui` widgets rather than HTML/CSS layout.
- Directly reuses Observer OS palette tokens (`theme.rs`), bundled variable fonts (Fraunces, Archivo, Departure Mono), and the deterministic `--screenshot` verification pipeline.
