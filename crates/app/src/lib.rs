//! ObserverDL Observer OS desktop application library.

pub mod catch_dialog;
pub mod coordinator;
pub mod fixtures;
pub mod fonts;
pub mod linkgrabber;
pub mod shell;
pub mod snapshot;
pub mod theme;
pub mod ui;
pub mod urls;

#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
mod tray_menu;

/// Background system-toast shim used by the coordinator when compiled in
/// headless/offline test or screenshot configurations.
#[cfg(not(windows))]
pub mod tray {
    use tokio::sync::mpsc::UnboundedSender;

    use crate::coordinator::UiCommand;
    use crate::snapshot::{EngineState, View};

    /// Tray menu / icon actions dispatched to the live desktop window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TrayAction {
        Open,
        OpenCompleted,
        PauseAll,
        ResumeAll,
        Quit,
    }

    /// No-op tray install on non-Windows hosts.
    pub fn install_tray() -> bool {
        false
    }

    /// No-op live tray service start on non-Windows hosts.
    pub fn start_tray_service(
        _commands: UnboundedSender<UiCommand>,
        _shutdown_complete: std::sync::Arc<std::sync::atomic::AtomicBool>,
        _gui_wake: Option<std::sync::mpsc::SyncSender<()>>,
    ) -> bool {
        false
    }

    /// No-op GUI window attachment on non-Windows hosts.
    pub fn attach_gui_window(_egui_ctx: egui::Context, _main_hwnd: Option<isize>) {}

    /// No-op GUI window detachment on non-Windows hosts.
    pub fn detach_gui_window(_gui_wake: std::sync::mpsc::SyncSender<()>) {}

    /// No-op live tray install on non-Windows hosts.
    pub fn install_tray_live(
        _egui_ctx: egui::Context,
        _main_hwnd: Option<isize>,
        _commands: UnboundedSender<UiCommand>,
        _shutdown_complete: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> bool {
        false
    }

    /// No-op visibility query on non-Windows hosts.
    pub fn is_main_window_visible() -> bool {
        true
    }

    /// No-op repaint request on non-Windows hosts.
    pub fn request_repaint_if_visible() {}

    /// No-op working-set trim on non-Windows hosts.
    pub fn trim_process_memory() {}

    /// No-op deferred trim on non-Windows hosts.
    pub fn schedule_memory_trim_when_hidden() {}

    /// No-op window focus on non-Windows hosts.
    pub fn show_and_focus_main_window() {}

    /// No-op pending view drain on non-Windows hosts.
    pub fn take_pending_view() -> Option<View> {
        None
    }

    /// No-op status update on non-Windows hosts.
    pub fn update_tray_status(_engine_state: EngineState, _speed_bps: u64, _active_files: usize) {}

    /// Reports whether the system tray icon is installed.
    pub fn is_tray_installed() -> bool {
        false
    }

    /// Drains pending tray actions.
    pub fn poll_tray_actions() -> Vec<TrayAction> {
        Vec::new()
    }

    /// No-op toast on non-Windows hosts.
    pub fn show_toast(_title: &str, _body: &str, _target_view: Option<View>) {}
}
