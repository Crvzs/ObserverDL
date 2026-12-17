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
    /// No-op toast on non-Windows hosts.
    pub fn show_toast(_title: &str, _body: &str) {}
}
