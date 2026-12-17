//! Windows tray icon and toast notification helpers.
//!
//! Only constructed by the live GUI path (`--screenshot` and headless tests
//! explicitly opt out so no tray icon or toast is ever created there).

use std::cell::RefCell;

use observerdl_core::branding;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::theme;

/// Actions triggered from the Windows system tray icon or its context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Show and focus the main ObserverDL window.
    Open,
    /// Pause every active download transfer.
    PauseAll,
    /// Resume paused/failed downloads.
    ResumeAll,
    /// Cleanly flush active checkpoints and exit the application.
    Quit,
}

thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

/// Installs the system tray icon once for the live process.
///
/// Must be called on the same thread that owns the event loop. Returns `true`
/// when the tray icon was created.
pub fn install_tray() -> bool {
    TRAY.with(|slot| {
        if slot.borrow().is_some() {
            return true;
        }
        let icon = theme::app_icon();
        let icon = match tray_icon::Icon::from_rgba(icon.rgba, icon.width, icon.height) {
            Ok(icon) => icon,
            Err(_) => return false,
        };
        let menu = Menu::new();
        let _ = menu.append(&MenuItem::with_id(
            "open",
            format!("Open {}", branding::APP_NAME),
            true,
            None,
        ));
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id("pause_all", "Pause All", true, None));
        let _ = menu.append(&MenuItem::with_id("resume_all", "Resume All", true, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id(
            "quit",
            format!("Quit {}", branding::APP_NAME),
            true,
            None,
        ));
        match TrayIconBuilder::new()
            .with_tooltip(branding::APP_NAME)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()
        {
            Ok(tray) => {
                *slot.borrow_mut() = Some(tray);
                true
            }
            Err(_) => false,
        }
    })
}

/// Returns `true` when the Windows system tray icon is currently active.
pub fn is_tray_installed() -> bool {
    TRAY.with(|slot| slot.borrow().is_some())
}

/// Non-blocking drain of all pending system tray menu and icon click events.
pub fn poll_tray_actions() -> Vec<TrayAction> {
    let mut actions = Vec::new();
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        match event.id().as_ref() {
            "open" => actions.push(TrayAction::Open),
            "pause_all" => actions.push(TrayAction::PauseAll),
            "resume_all" => actions.push(TrayAction::ResumeAll),
            "quit" => actions.push(TrayAction::Quit),
            _ => {}
        }
    }
    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
        match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                actions.push(TrayAction::Open);
            }
            _ => {}
        }
    }
    actions
}

/// Delivers a Windows toast notification. Headless/screenshot runs never call
/// this because `CoordinatorConfig::enable_system_toasts` is false.
pub fn show_toast(title: &str, body: &str) {
    let aumid = format!("{}.{}", branding::APP_NAME, branding::APP_NAME);
    let _ = tauri_winrt_notification::Toast::new(&aumid)
        .title(title)
        .text1(body)
        .show();
}
