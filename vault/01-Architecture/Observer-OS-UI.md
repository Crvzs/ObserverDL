---
type: architecture
milestone: M4
status: completed
---

# Observer OS UI

Part of [[System-Overview]] | Decision context: [[ADR-001-egui-over-tauri]]. Build log: [[M4-Browser-Bridge-Extractor]].

## Rendering & Visual Tokens

- Built with `eframe` / `egui` on `wgpu` (Direct3D 12 with automatic Windows WARP software fallback so VMs and RDP sessions render reliably).
- Ports the Observer OS palette (`theme.rs`: nocturnal surfaces, sodium accent) and bundled variable fonts (**Fraunces**, **Archivo**, **Departure Mono**) from `Audio-Music-Converter` (`crates/app/assets/fonts/`).

## Layout Grammar

- **Left resizable rail:** Navigation (**Grabber**, **Downloads**, **Completed**, **Resolvers**, **Settings**), **+ Add Links**, aggregate speed readout, pause-all / resume-all, and speed-limit control.
- **Main observation deck:**
  - *Grabber:* Expandable grouped packages (including Mega folder trees), online/offline badges, total size, destination picker, auto-extract toggle, video quality selector, and **Start Download**.
  - *Downloads:* Calm package/file rows with live speed, per-segment activity bar, ETA, plain-English status, inline password field for encrypted archives, and open-folder controls.
  - *Completed:* Finished package cards with **Open Folder** / **Reveal File** using validated paths through `explorer.exe` only.
  - *Resolvers:* Embedded/update bundle version, loaded Lua scripts, manual **Check for Updates**, and media-tool install status.
  - *Settings:* General, archives, privacy (update checks and clipboard watching off by default), local data, and DPAPI-protected proxy pool with redacted display URLs.
- **Collapsible bottom detail/log drawer:** Hidden by default; reveals per-item segment map, resolver details, and exportable session log.
- **Paper footer strip:** Engine state, active proxy-pool indicator, resolver bundle version, clipboard-watch toggle, and drawer toggle.

## Runtime & Verification

- Live `CoordinatorHandle` actor bridges `UiCommand`s and snapshots over Tokio channels; archive passwords stay in memory only, are zeroed best-effort via `drop_secret`, and are never logged or persisted.
- Windows tray/toasts are guarded behind `#[cfg(windows)]` and only enabled for live interactive runs; `--screenshot` and headless tests never start the coordinator, tray, toasts, or outbound network.
- Deterministic `--screenshot <file> --screenshot-state <state> --screenshot-size <WxH>` capture supports `grabber`, `downloads`, `completed`, `resolvers`, `settings`, and `drawer`; outputs real RGBA PNGs at ≥800×600 and rejects uniform captures.
