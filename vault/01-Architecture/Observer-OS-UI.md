---
type: architecture
milestone: M5
status: planned
---

# Observer OS UI

Part of [[System-Overview]] | Decision context: [[ADR-001-egui-over-tauri]].

## Rendering & Visual Tokens

- Built with `eframe` / `egui` on `wgpu` (Direct3D 12 with automatic Windows WARP software fallback so VMs and RDP sessions render reliably).
- Ports the Observer OS palette (`theme.rs`: nocturnal surfaces, sodium accent) and bundled variable fonts (**Fraunces**, **Archivo**, **Departure Mono**) from `Audio-Music-Converter`.

## Layout Grammar

- **Left resizable rail:** Navigation (**Grabber**, **Downloads**, **Completed**, **Resolvers**, **Settings**), **+ Add Links**, aggregate speed readout, and pause-all / speed-limit controls.
- **Main observation deck:**
  - *Grabber:* Expandable grouped packages (including Mega folder trees), online/offline badges, total size, destination picker, auto-extract toggle, video quality selector, and **Start Download**.
  - *Downloads:* Calm package/file rows with live speed, per-segment activity bar, ETA, plain-English status, inline password field for encrypted archives, and open-folder controls.
- **Collapsible bottom detail/log drawer:** Hidden by default; reveals per-item segment map, resolver output, and exportable session log.
- **Paper footer strip:** Engine state, active proxy-pool indicator, resolver bundle version, and one-click clipboard-watch toggle (off by default).

## Visual Verification Contract

- Supports deterministic `--screenshot <file> --screenshot-state <state>` CLI capture for automated visual regression checks and documentation screenshots.
- Minimizes cleanly to the Windows system tray and emits Windows toast notifications (falling back gracefully to in-app alerts when running portable without a Start Menu AUMID shortcut).
