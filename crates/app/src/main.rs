//! ObserverDL Observer OS desktop application binary.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::Parser;
use observerdl_app::coordinator::{CoordinatorConfig, CoordinatorHandle};
use observerdl_app::fixtures::SCREENSHOT_STATES;
use observerdl_app::snapshot::UiSnapshot;
use observerdl_app::ui::ObserverApp;
use observerdl_core::branding;
use observerdl_core::paths::AppPaths;
use observerdl_core::sanitize::to_windows_long_path;

const SCREENSHOT_FRAMES: u32 = 120;
const SCREENSHOT_INITIAL_DELAY_MS: u64 = 750;
const MAX_BLANK_RETRIES: u32 = 3;

fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::default();
    #[cfg(windows)]
    {
        // DX12 first (wgpu picks the inbox Microsoft Basic Render Driver / WARP
        // software adapter when a VM has no GPU) with OpenGL as the fallback.
        // Vulkan is deliberately excluded so no non-inbox driver or SDK is needed.
        setup.instance_descriptor.backends =
            eframe::wgpu::Backends::DX12 | eframe::wgpu::Backends::GL;
    }
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "observerdl",
    version,
    about = "ObserverDL — Observer OS desktop download manager"
)]
struct Cli {
    /// Override the application data/config directory instead of OS AppData.
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Render one deterministic offline UI state and save it as a PNG, then exit.
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,

    /// Screenshot fixture: grabber, downloads, completed, resolvers, settings, drawer.
    #[arg(long, value_name = "STATE", default_value = "grabber")]
    screenshot_state: String,

    /// Screenshot viewport size as WIDTHxHEIGHT (default 1280x800).
    #[arg(long, value_name = "WxH", default_value = "1280x800")]
    screenshot_size: String,

    /// Launch hidden/minimized to the system tray (used for quiet browser catch auto-launch).
    #[arg(long)]
    start_minimized: bool,

    /// Launch visible and focused on the Grabber view (used for context-menu links).
    #[arg(long)]
    focus_grabber: bool,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if let Some(path) = cli.screenshot.clone() {
        return run_screenshot(&path, &cli.screenshot_state, &cli.screenshot_size);
    }

    let paths = match cli.data_dir {
        Some(dir) => AppPaths::from_data_dir(dir),
        None => AppPaths::resolve_default().context("failed to resolve application paths")?,
    };

    let config = CoordinatorConfig::new(paths)
        .with_system_toasts(true)
        .with_browser_bridge(true);
    let mut handle = CoordinatorHandle::start(config).context("failed to start coordinator")?;
    let initial = handle
        .take_initial_snapshot()
        .unwrap_or_else(UiSnapshot::default);

    let start_minimized = cli.start_minimized;
    let focus_grabber = cli.focus_grabber && !start_minimized;
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(branding::APP_NAME)
            .with_icon(Arc::new(observerdl_app::theme::app_icon()))
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1024.0, 680.0])
            .with_visible(!start_minimized)
            .with_active(!start_minimized),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };

    let result = eframe::run_native(
        branding::APP_NAME,
        native_options,
        Box::new(move |cc| {
            observerdl_app::theme::install(&cc.egui_ctx);
            let _ = observerdl_app::tray::install_tray();
            let app = ObserverApp::live(handle, initial);
            let app = if focus_grabber {
                app.with_grabber_focus()
            } else {
                app
            };
            Ok(Box::new(app))
        }),
    );
    result.map_err(|err| anyhow::anyhow!("failed to run desktop window: {err}"))
}

fn run_screenshot(path: &Path, state: &str, size: &str) -> anyhow::Result<()> {
    let normalized = state.trim().to_ascii_lowercase();
    anyhow::ensure!(
        SCREENSHOT_STATES.contains(&normalized.as_str()),
        "unknown --screenshot-state `{state}`; expected one of: {}",
        SCREENSHOT_STATES.join(", ")
    );
    let (width, height) = parse_screenshot_size(size)?;
    anyhow::ensure!(
        width >= 800 && height >= 600,
        "--screenshot-size must be at least 800x600"
    );

    let app = ObserverApp::from_fixture(&normalized);
    let screenshot_path = path.to_path_buf();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("{} — {normalized}", branding::APP_NAME))
            .with_active(false)
            .with_inner_size([width as f32, height as f32])
            .with_min_inner_size([width as f32, height as f32]),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };

    let result = eframe::run_native(
        branding::APP_NAME,
        native_options,
        Box::new(move |cc| {
            observerdl_app::theme::install(&cc.egui_ctx);
            Ok(Box::new(ScreenshotApp::new(cc, app, screenshot_path)))
        }),
    );
    result.map_err(|err| anyhow::anyhow!("failed to open screenshot window: {err}"))
}

fn parse_screenshot_size(raw: &str) -> anyhow::Result<(u32, u32)> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let (w, h) = trimmed.split_once('x').ok_or_else(|| {
        anyhow::anyhow!("invalid --screenshot-size `{raw}`; expected WIDTHxHEIGHT")
    })?;
    let width = w
        .trim()
        .parse::<u32>()
        .with_context(|| format!("invalid width in --screenshot-size `{raw}`"))?;
    let height = h
        .trim()
        .parse::<u32>()
        .with_context(|| format!("invalid height in --screenshot-size `{raw}`"))?;
    anyhow::ensure!(
        width > 0 && height > 0,
        "screenshot dimensions must be positive"
    );
    Ok((width, height))
}

struct ScreenshotApp {
    app: ObserverApp,
    screenshot_path: PathBuf,
    frames_rendered: u32,
    screenshot_requested: bool,
    ready_at: Instant,
    blank_retries: u32,
}

impl ScreenshotApp {
    fn new(_cc: &eframe::CreationContext<'_>, app: ObserverApp, screenshot_path: PathBuf) -> Self {
        Self {
            app,
            screenshot_path,
            frames_rendered: 0,
            screenshot_requested: false,
            ready_at: Instant::now() + Duration::from_millis(SCREENSHOT_INITIAL_DELAY_MS),
            blank_retries: 0,
        }
    }
}

impl eframe::App for ScreenshotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let captured = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });

        if let Some(image) = captured {
            if is_uniform(&image) {
                self.blank_retries += 1;
                if self.blank_retries > MAX_BLANK_RETRIES {
                    eprintln!(
                        "Screenshot remained uniform after {} attempts; refusing to save a blank capture",
                        self.blank_retries
                    );
                    std::process::exit(1);
                }
                eprintln!("Ignoring uniform screenshot capture; retrying after more frames");
                self.screenshot_requested = false;
                self.frames_rendered = SCREENSHOT_FRAMES;
                self.ready_at = Instant::now() + Duration::from_millis(250);
            } else {
                match save_screenshot(&self.screenshot_path, &image) {
                    Ok(()) => {
                        println!("Screenshot saved to {}", self.screenshot_path.display());
                        std::process::exit(0);
                    }
                    Err(err) => {
                        eprintln!("Could not save screenshot: {err:#}");
                        std::process::exit(1);
                    }
                }
            }
        }

        self.app.draw(ctx);

        self.frames_rendered += 1;
        if self.frames_rendered >= SCREENSHOT_FRAMES
            && !self.screenshot_requested
            && Instant::now() >= self.ready_at
        {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

fn is_uniform(image: &egui::ColorImage) -> bool {
    let Some(first) = image.pixels.first() else {
        return true;
    };
    image.pixels.iter().all(|pixel| pixel == first)
}

fn save_screenshot(path: &Path, image: &egui::ColorImage) -> anyhow::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(to_windows_long_path(parent)).with_context(|| {
            format!("failed to create screenshot directory {}", parent.display())
        })?;
    }
    let file = std::fs::File::create(to_windows_long_path(path))
        .with_context(|| format!("failed to create screenshot {}", path.display()))?;
    let mut encoder = png::Encoder::new(file, image.width() as u32, image.height() as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .context("failed to write PNG header")?;
    let pixels: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_array())
        .collect();
    writer
        .write_image_data(&pixels)
        .context("failed to write PNG pixel data")?;
    writer.finish().context("failed to finalize PNG")?;
    Ok(())
}
