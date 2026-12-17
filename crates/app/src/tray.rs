//! Windows tray icon and toast notification helpers.
//!
//! Only constructed by the live GUI path (`--screenshot` and headless tests
//! explicitly opt out so no tray icon or toast is ever created there).

use std::cell::RefCell;

use tray_icon::TrayIcon;

use crate::theme;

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
        let menu = tray_icon::menu::Menu::new();
        let _ = menu.append(&tray_icon::menu::MenuItem::with_id(
            "open",
            "Open ObserverDL",
            true,
            None,
        ));
        let _ = menu.append(&tray_icon::menu::MenuItem::with_id(
            "quit",
            "Quit ObserverDL",
            true,
            None,
        ));
        match tray_icon::TrayIconBuilder::new()
            .with_tooltip("ObserverDL")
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

/// Delivers a Windows toast notification. Headless/screenshot runs never call
/// this because `CoordinatorConfig::enable_system_toasts` is false.
pub fn show_toast(title: &str, body: &str) {
    let _ = tauri_winrt_notification::Toast::new("ObserverDL.ObserverDL")
        .title(title)
        .text1(body)
        .show();
}
