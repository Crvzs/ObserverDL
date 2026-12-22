//! ObserverDL Observer OS desktop application binary.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
        // DX12 only on Windows (covers hardware GPUs and the inbox Microsoft Basic
        // Render Driver / WARP software adapter on bare VMs) without loading OpenGL
        // drivers alongside DX12.
        setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
    }
    setup.power_preference = eframe::wgpu::PowerPreference::LowPower;
    setup.device_descriptor = Arc::new(|adapter| {
        let base_limits = if adapter.get_info().backend == eframe::wgpu::Backend::Gl {
            eframe::wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            eframe::wgpu::Limits::default()
        };
        eframe::wgpu::DeviceDescriptor {
            label: Some("observerdl wgpu device"),
            required_features: eframe::wgpu::Features::default(),
            required_limits: eframe::wgpu::Limits {
                max_texture_dimension_2d: 8192,
                ..base_limits
            },
            memory_hints: eframe::wgpu::MemoryHints::MemoryUsage,
            trace: eframe::wgpu::Trace::Off,
        }
    });
    eframe::egui_wgpu::WgpuConfiguration {
        present_mode: eframe::wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: Some(1),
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

    // Single-instance enforcement for normal desktop launches: hold a per-user
    // kernel mutex for the process lifetime so concurrent launches can never
    // spawn multiple ObserverDL processes.
    let _instance_guard = if cli.data_dir.is_none() {
        let mutex_name = observerdl_native_host::pipe::default_instance_mutex_name();
        match observerdl_native_host::pipe::InstanceGuard::try_acquire(&mutex_name) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                if !cli.start_minimized {
                    let _ = handoff_focus_to_running_instance();
                }
                return Ok(());
            }
            Err(_) => {
                if !cli.start_minimized && handoff_focus_to_running_instance() {
                    return Ok(());
                }
                None
            }
        }
    } else {
        None
    };

    let paths = match cli.data_dir {
        Some(dir) => AppPaths::from_data_dir(dir),
        None => AppPaths::resolve_default().context("failed to resolve application paths")?,
    };

    let config = CoordinatorConfig::new(paths)
        .with_system_toasts(true)
        .with_browser_bridge(true)
        .with_autostart_sync(true)
        .with_catch_dialog(true);
    let mut handle = CoordinatorHandle::start(config).context("failed to start coordinator")?;
    let initial = handle
        .take_initial_snapshot()
        .unwrap_or_else(UiSnapshot::default);

    let start_minimized = cli.start_minimized;
    let mut focus_grabber = cli.focus_grabber && !start_minimized;
    let tray_notified = Arc::new(AtomicBool::new(false));
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let _ = observerdl_app::tray::start_tray_service(
        handle.command_sender(),
        handle.shutdown_complete_flag(),
        Some(wake_tx),
    );

    let mut show_now = !start_minimized;
    let mut last_snapshot = initial;
    let mut handle_opt = Some(handle);
    let mut wake_rx_opt = Some(wake_rx);

    // Open/close loop using `run_and_return: true`: closing to tray completely
    // destroys the winit/wgpu window (avoiding eframe 0.32's hidden ControlFlow::Poll
    // CPU spin) while keeping the background coordinator, named pipe, and custom
    // Observer OS tray menu running at 0.00% CPU.
    loop {
        if !show_now {
            observerdl_app::tray::trim_process_memory();
            let Some(rx) = wake_rx_opt.take() else {
                break;
            };
            if rx.recv().is_err() {
                break;
            }
            if let Some(h) = handle_opt.as_mut() {
                if h.take_focus_grabber_request() {
                    focus_grabber = true;
                }
                if let Some(fresh) = h.try_recv_snapshot() {
                    last_snapshot = fresh;
                }
            }
        }

        let Some(mut handle) = handle_opt.take() else {
            break;
        };
        if let Some(fresh) = handle.try_recv_snapshot() {
            last_snapshot = fresh;
        }
        let return_slot: Arc<Mutex<Option<CoordinatorHandle>>> = Arc::new(Mutex::new(None));
        let stay_in_tray = Arc::new(AtomicBool::new(false));
        let return_slot_for_app = return_slot.clone();
        let stay_in_tray_for_app = stay_in_tray.clone();
        let tray_notified_for_app = tray_notified.clone();
        let snapshot_for_app = last_snapshot.clone();
        let open_grabber = focus_grabber;
        focus_grabber = false;

        let native_options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(branding::APP_NAME)
                .with_icon(Arc::new(observerdl_app::theme::app_icon()))
                .with_inner_size([1280.0, 800.0])
                .with_min_inner_size([1024.0, 680.0])
                .with_visible(true)
                .with_active(true),
            renderer: eframe::Renderer::Wgpu,
            wgpu_options: wgpu_options(),
            run_and_return: true,
            ..Default::default()
        };

        let result = eframe::run_native(
            branding::APP_NAME,
            native_options,
            Box::new(move |cc| {
                observerdl_app::theme::install(&cc.egui_ctx);
                #[cfg(windows)]
                let main_hwnd = {
                    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                    cc.window_handle()
                        .ok()
                        .and_then(|wh| match wh.as_raw() {
                            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                            _ => None,
                        })
                };
                #[cfg(not(windows))]
                let main_hwnd: Option<isize> = None;
                observerdl_app::tray::attach_gui_window(cc.egui_ctx.clone(), main_hwnd);
                let app = ObserverApp::live(handle, snapshot_for_app).with_tray_handoff(
                    return_slot_for_app,
                    stay_in_tray_for_app,
                    tray_notified_for_app,
                );
                let app = if open_grabber {
                    app.with_grabber_focus()
                } else {
                    app
                };
                Ok(Box::new(app))
            }),
        );
        result.map_err(|err| anyhow::anyhow!("failed to run desktop window: {err}"))?;

        if !stay_in_tray.load(Ordering::SeqCst) {
            if let Some(mut h) = return_slot.lock().ok().and_then(|mut g| g.take()) {
                h.shutdown();
            }
            break;
        }

        handle_opt = return_slot.lock().ok().and_then(|mut g| g.take());
        let Some(ref h) = handle_opt else {
            break;
        };
        let (next_tx, next_rx) = std::sync::mpsc::sync_channel::<()>(1);
        observerdl_app::tray::detach_gui_window(next_tx);
        // Close the sub-millisecond window where a focus signal arrived right during teardown.
        let reopen_grabber = h.take_focus_grabber_request();
        let reopen_window = h.take_focus_window_request();
        if reopen_grabber || reopen_window {
            focus_grabber = reopen_grabber;
            show_now = true;
        } else {
            wake_rx_opt = Some(next_rx);
            show_now = false;
        }
    }

    if let Some(mut h) = handle_opt {
        h.shutdown();
    }
    Ok(())
}

fn handoff_focus_to_running_instance() -> bool {
    let pipe_name = observerdl_native_host::pipe::default_pipe_name();
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(2500);
        let mut backoff = Duration::from_millis(30);
        loop {
            match observerdl_native_host::pipe::connect_pipe(&pipe_name) {
                Ok(mut client) => {
                    let request = observerdl_native_host::protocol::BridgeRequest::FocusWindow;
                    let exchange = async {
                        observerdl_native_host::protocol::write_frame_async(&mut client, &request)
                            .await?;
                        let _ = observerdl_native_host::protocol::read_frame_async(&mut client)
                            .await?;
                        Ok::<(), observerdl_native_host::protocol::FrameError>(())
                    };
                    let _ = tokio::time::timeout(Duration::from_millis(1200), exchange).await;
                    return true;
                }
                Err(err)
                    if observerdl_native_host::pipe::is_pipe_not_found(&err)
                        || observerdl_native_host::pipe::is_pipe_busy(&err) =>
                {
                    if tokio::time::Instant::now() >= deadline {
                        return false;
                    }
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_millis(150));
                }
                Err(_) => return false,
            }
        }
    })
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
