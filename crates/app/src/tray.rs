//! Windows tray icon, custom Observer OS popup menu, and clickable toast helpers.
//!
//! Only constructed by the live GUI path (`--screenshot` and headless tests
//! explicitly opt out so no tray icon or toast is ever created there).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use observerdl_core::branding;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DispatchMessageW, GetMessageW, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, ShowWindowAsync, TranslateMessage, MSG, SW_HIDE, SW_RESTORE,
    SW_SHOW,
};

use crate::coordinator::UiCommand;
use crate::snapshot::{EngineState, View};
use crate::theme;
pub use crate::tray_menu::TrayAction;
use crate::tray_menu::{self, TrayStatus};

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_INSTALLED: AtomicBool = AtomicBool::new(false);
static EGUI_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();
static GUI_WAKE_TX: OnceLock<Mutex<Option<SyncSender<()>>>> = OnceLock::new();
static PENDING_VIEW: OnceLock<Mutex<Option<View>>> = OnceLock::new();
static TRAY_STATUS: OnceLock<Mutex<TrayStatus>> = OnceLock::new();

fn egui_ctx_slot() -> &'static Mutex<Option<egui::Context>> {
    EGUI_CTX.get_or_init(|| Mutex::new(None))
}

fn gui_wake_slot() -> &'static Mutex<Option<SyncSender<()>>> {
    GUI_WAKE_TX.get_or_init(|| Mutex::new(None))
}

fn pending_view_slot() -> &'static Mutex<Option<View>> {
    PENDING_VIEW.get_or_init(|| Mutex::new(None))
}

fn tray_status_slot() -> &'static Mutex<TrayStatus> {
    TRAY_STATUS.get_or_init(|| Mutex::new(TrayStatus::default()))
}

fn read_tray_status() -> TrayStatus {
    tray_status_slot()
        .lock()
        .map(|guard| *guard)
        .unwrap_or_default()
}

/// Updates the live status mirrored into the custom tray popup header.
pub fn update_tray_status(engine_state: EngineState, speed_bps: u64, active_files: usize) {
    if let Ok(mut guard) = tray_status_slot().lock() {
        *guard = TrayStatus {
            engine_state,
            speed_bps,
            active_files,
        };
    }
}

/// Stores the main `eframe` window handle so hidden windows can be restored via Win32.
pub fn set_main_window_handle(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::SeqCst);
}

/// Associates the live `eframe` window with the tray service and clears any headless wake sender.
pub fn attach_gui_window(egui_ctx: egui::Context, main_hwnd: Option<isize>) {
    if let Ok(mut slot) = egui_ctx_slot().lock() {
        *slot = Some(egui_ctx);
    }
    if let Some(hwnd) = main_hwnd {
        set_main_window_handle(hwnd);
    }
    if let Ok(mut wake) = gui_wake_slot().lock() {
        *wake = None;
    }
}

/// Detaches the closed `eframe` window (hiding any lingering Win32 HWND from
/// `winit`'s pooled event loop immediately) and arms `gui_wake` so the next
/// tray, toast, browser, or single-instance wake reopens the window cleanly.
pub fn detach_gui_window(gui_wake: SyncSender<()>) {
    let raw = MAIN_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        // SAFETY: Called on the main thread (owner of the `eframe` HWND) right before
        // blocking in `wake_rx.recv()`, so synchronous `ShowWindow(SW_HIDE)` removes
        // any lingering frame immediately without waiting for another message pump.
        unsafe {
            ShowWindow(raw as HWND, SW_HIDE);
        }
    }
    if let Ok(mut slot) = egui_ctx_slot().lock() {
        *slot = None;
    }
    if let Ok(mut wake) = gui_wake_slot().lock() {
        *wake = Some(gui_wake);
    }
}

/// Returns `true` when the main desktop window exists and is currently visible.
pub fn is_main_window_visible() -> bool {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return false;
    }
    // SAFETY: `IsWindowVisible` safely returns 0 for any invalid or hidden HWND.
    unsafe { IsWindowVisible(raw as HWND) != 0 }
}

/// Requests an `egui` repaint **only** while the main window is visible.
///
/// Calling `request_repaint()` on a hidden (`SW_HIDE`) Windows window puts
/// `eframe` 0.32 into a permanent `ControlFlow::Poll` spin loop because Windows
/// drops `WM_PAINT` for hidden windows.
pub fn request_repaint_if_visible() {
    if !is_main_window_visible() {
        return;
    }
    if let Ok(guard) = egui_ctx_slot().lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Trims cold pages (e.g. GPU driver caches after hiding to tray) from the working set.
pub fn trim_process_memory() {
    // SAFETY: Passing `usize::MAX` for both min and max tells Windows to empty the working set.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Schedules a one-shot working-set trim shortly after the window hides to tray.
pub fn schedule_memory_trim_when_hidden() {
    let _ = std::thread::Builder::new()
        .name("observerdl-mem-trim".to_string())
        .spawn(|| {
            std::thread::sleep(Duration::from_millis(350));
            if !is_main_window_visible() {
                trim_process_memory();
            }
        });
}

/// Reliably restores and focuses the main ObserverDL window, or wakes the main
/// thread to lazily launch `eframe` when started with `--start-minimized`.
pub fn show_and_focus_main_window() {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        let hwnd = raw as HWND;
        // SAFETY: `ShowWindowAsync` avoids cross-thread deadlocks if winit is in a modal loop.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindowAsync(hwnd, SW_RESTORE);
            } else {
                ShowWindowAsync(hwnd, SW_SHOW);
            }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
        if let Ok(guard) = egui_ctx_slot().lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
        }
        return;
    }
    // Headless `--start-minimized` mode: signal the main thread to create the GUI now.
    if let Ok(guard) = gui_wake_slot().lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.try_send(());
        }
    }
}

/// Queues a navigation target view (if any) and restores the main window immediately.
pub fn navigate_and_show(target_view: Option<View>) {
    if let Some(view) = target_view {
        if let Ok(mut guard) = pending_view_slot().lock() {
            *guard = Some(view);
        }
    }
    show_and_focus_main_window();
}

/// Consumes a pending navigation view requested by a tray click or toast activation.
pub fn take_pending_view() -> Option<View> {
    pending_view_slot()
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
}

/// Starts the dedicated Win32 tray icon & custom Observer OS popup menu thread.
///
/// Works completely headlessly (no `eframe` / `wgpu` required) when `gui_wake` is
/// supplied for `--start-minimized` launches.
pub fn start_tray_service(
    commands: UnboundedSender<UiCommand>,
    shutdown_complete: Arc<AtomicBool>,
    gui_wake: Option<SyncSender<()>>,
) -> bool {
    if TRAY_INSTALLED.load(Ordering::SeqCst) {
        return true;
    }
    if let Ok(mut wake) = gui_wake_slot().lock() {
        *wake = gui_wake;
    }

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let spawn = std::thread::Builder::new()
        .name("observerdl-tray-ui".to_string())
        .spawn(move || {
            let icon_data = theme::app_icon();
            let icon =
                match tray_icon::Icon::from_rgba(icon_data.rgba, icon_data.width, icon_data.height)
                {
                    Ok(icon) => icon,
                    Err(_) => {
                        let _ = ready_tx.send(false);
                        return;
                    }
                };

            // Intentionally attach NO native Win32 menu so right-clicks open our
            // custom Observer OS popup window instead of Windows' gray default menu.
            let tray = match TrayIconBuilder::new()
                .with_tooltip(branding::APP_NAME)
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .with_menu_on_right_click(false)
                .build()
            {
                Ok(tray) => tray,
                Err(_) => {
                    let _ = ready_tx.send(false);
                    return;
                }
            };

            let quit_requested = Arc::new(AtomicBool::new(false));
            let quit_flag = quit_requested.clone();
            let cmd_tx = commands.clone();
            let popup_hwnd = tray_menu::create_popup_window(read_tray_status, move |action| {
                match action {
                    TrayAction::Open => {
                        show_and_focus_main_window();
                    }
                    TrayAction::OpenCompleted => {
                        navigate_and_show(Some(View::Completed));
                    }
                    TrayAction::PauseAll => {
                        let _ = cmd_tx.send(UiCommand::PauseAll);
                    }
                    TrayAction::ResumeAll => {
                        let _ = cmd_tx.send(UiCommand::ResumeAll);
                    }
                    TrayAction::Quit => {
                        quit_flag.store(true, Ordering::SeqCst);
                        let _ = cmd_tx.send(UiCommand::Shutdown);
                    }
                }
            });

            if popup_hwnd.is_none() {
                drop(tray);
                let _ = ready_tx.send(false);
                return;
            }

            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    show_and_focus_main_window();
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } => {
                    tray_menu::post_open_menu(position.x.round() as i32, position.y.round() as i32);
                }
                _ => {}
            }));

            TRAY_INSTALLED.store(true, Ordering::SeqCst);
            let _ = ready_tx.send(true);

            // Dedicated Win32 message loop for the tray icon and custom popup menu.
            // SAFETY: Standard message loop pumping messages for this thread's windows.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    if quit_requested.load(Ordering::SeqCst) {
                        break;
                    }
                }
            }

            if let Some(hwnd) = popup_hwnd {
                tray_menu::destroy_popup_window(hwnd);
            }
            // Drop the tray icon immediately so Windows removes it cleanly without a ghost icon.
            drop(tray);
            TRAY_INSTALLED.store(false, Ordering::SeqCst);

            if quit_requested.load(Ordering::SeqCst) {
                let deadline = Instant::now() + Duration::from_millis(2500);
                while !shutdown_complete.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(25));
                }
                std::process::exit(0);
            }
        });

    if spawn.is_err() {
        return false;
    }
    ready_rx.recv().unwrap_or(false)
}

/// Convenience wrapper attaching the GUI window and starting the tray service.
pub fn install_tray_live(
    egui_ctx: egui::Context,
    main_hwnd: Option<isize>,
    commands: UnboundedSender<UiCommand>,
    shutdown_complete: Arc<AtomicBool>,
) -> bool {
    attach_gui_window(egui_ctx, main_hwnd);
    start_tray_service(commands, shutdown_complete, None)
}

/// Returns `true` when the Windows system tray icon is currently active.
pub fn is_tray_installed() -> bool {
    TRAY_INSTALLED.load(Ordering::SeqCst)
}

/// Kept as a no-op compatibility helper (live tray events are handled on the tray thread).
pub fn poll_tray_actions() -> Vec<TrayAction> {
    Vec::new()
}

fn toast_button_for_view(view: View) -> (&'static str, &'static str) {
    match view {
        View::Grabber => ("Open Grabber", "grabber"),
        View::Downloads => ("Open Downloads", "downloads"),
        View::Completed => ("Open Completed", "completed"),
        View::Resolvers => ("Open Resolvers", "resolvers"),
        View::Settings => ("Open Settings", "settings"),
    }
}

/// Delivers a clickable Windows toast notification. Clicking anywhere on the
/// notification (or its action button) unhides ObserverDL and opens `target_view`.
/// Headless/screenshot runs never call this because `enable_system_toasts` is false.
pub fn show_toast(title: &str, body: &str, target_view: Option<View>) {
    let mut toast = tauri_winrt_notification::Toast::new(branding::APP_USER_MODEL_ID)
        .title(title)
        .text1(body);
    if let Some(view) = target_view {
        let (label, arg) = toast_button_for_view(view);
        toast = toast.add_button(label, arg);
    }
    let _ = toast
        .on_activated(move |_arg| {
            navigate_and_show(target_view);
            Ok(())
        })
        .show();
}
