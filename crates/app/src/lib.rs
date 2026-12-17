//! ObserverDL Observer OS desktop application library.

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

/// Background system-toast shim used by the coordinator when compiled in
/// headless/offline test or screenshot configurations.
#[cfg(not(windows))]
pub mod tray {
    /// Tray menu / icon actions dispatched to the live desktop window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TrayAction {
        Open,
        PauseAll,
        ResumeAll,
        Quit,
    }

    /// No-op tray install on non-Windows hosts.
    pub fn install_tray() -> bool {
        false
    }

    /// Reports whether the system tray icon is installed.
    pub fn is_tray_installed() -> bool {
        false
    }

    /// Drains pending tray actions.
    pub fn poll_tray_actions() -> Vec<TrayAction> {
        Vec::new()
    }

    /// No-op toast on non-Windows hosts.
    pub fn show_toast(_title: &str, _body: &str) {}
}
