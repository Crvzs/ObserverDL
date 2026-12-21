//! Immutable UI-facing snapshot types shared by the live app and screenshot fixtures.

use std::path::PathBuf;

use observerdl_core::model::{BackendKind, DownloadId, DownloadState, PackageId, SegmentState};
use observerdl_core::settings::Settings;
use observerdl_resolvers::{YtDlpPreset, EMBEDDED_PUBLIC_KEY_HEX};

/// Top-level navigation destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum View {
    Grabber,
    Downloads,
    Completed,
    Resolvers,
    Settings,
}

impl View {
    /// Numbered label used in section headers.
    pub fn number(self) -> &'static str {
        match self {
            Self::Grabber => "01",
            Self::Downloads => "02",
            Self::Completed => "03",
            Self::Resolvers => "04",
            Self::Settings => "05",
        }
    }

    /// Editorial view title.
    pub fn title(self) -> &'static str {
        match self {
            Self::Grabber => "Grabber",
            Self::Downloads => "Downloads",
            Self::Completed => "Completed",
            Self::Resolvers => "Resolvers",
            Self::Settings => "Settings",
        }
    }
}

/// How a package entered ObserverDL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    MegaFolder,
    MegaFile,
    Hoster,
    Video,
    Direct,
}

impl SourceKind {
    /// Short badge label.
    pub fn label(self) -> &'static str {
        match self {
            Self::MegaFolder => "MEGA FOLDER",
            Self::MegaFile => "MEGA",
            Self::Hoster => "HOSTER",
            Self::Video => "VIDEO",
            Self::Direct => "DIRECT",
        }
    }
}

/// Analysis / availability badge attached to grabbed items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    None,
    Online,
    Offline,
    LoginRequired,
    CaptchaRequired,
    RateLimited,
    Unsupported,
    Checking,
}

impl Badge {
    /// Human-readable badge label.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Online => "ONLINE",
            Self::Offline => "OFFLINE",
            Self::LoginRequired => "LOGIN REQUIRED",
            Self::CaptchaRequired => "CAPTCHA REQUIRED",
            Self::RateLimited => "RATE LIMITED",
            Self::Unsupported => "UNSUPPORTED",
            Self::Checking => "CHECKING…",
        }
    }

    /// Whether this badge represents a failure or blocked state.
    pub fn is_error(self) -> bool {
        matches!(
            self,
            Self::Offline
                | Self::LoginRequired
                | Self::CaptchaRequired
                | Self::RateLimited
                | Self::Unsupported
        )
    }
}

/// Aggregate engine state shown in the footer strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    Active,
    Paused,
    QuotaPaused,
}

impl EngineState {
    /// Footer label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::QuotaPaused => "QUOTA PAUSED",
        }
    }
}

/// Session log severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// A single session log line. Secrets, cookies, and passwords are never logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub message: String,
}

/// In-app toast banner message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub title: String,
    pub body: String,
    pub is_error: bool,
    /// Optional view to open when the user clicks this notification.
    pub target_view: Option<View>,
}

/// View of a single download item.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadView {
    pub id: DownloadId,
    pub package_id: PackageId,
    pub filename: String,
    pub url: String,
    pub backend: BackendKind,
    pub state: DownloadState,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub bytes_per_sec: u64,
    pub segments: Vec<SegmentState>,
    pub error: Option<String>,
    pub badge: Badge,
    pub source: SourceKind,
    pub preset: YtDlpPreset,
    /// Available `yt-dlp` quality presets probed for video items.
    pub available_presets: Vec<YtDlpPreset>,
    /// Extra plain-English status text supplied by the coordinator.
    pub status_note: Option<String>,
    /// Whether this grabbed file is selected to start (defaults to `true`).
    pub selected: bool,
    /// RFC 3339 UTC timestamp when this download was added.
    pub created_at: String,
    /// RFC 3339 UTC timestamp when this download was last updated.
    pub updated_at: String,
}

/// Human-readable status pill label for a [`DownloadState`].
pub fn state_pill_label(state: DownloadState) -> &'static str {
    match state {
        DownloadState::Queued => "QUEUED",
        DownloadState::Grabbed => "GRABBED",
        DownloadState::Downloading => "DOWNLOADING",
        DownloadState::Paused => "PAUSED",
        DownloadState::PausedQuota => "QUOTA PAUSED",
        DownloadState::Extracting => "EXTRACTING",
        DownloadState::PasswordNeeded => "PASSWORD NEEDED",
        DownloadState::Completed => "COMPLETED",
        DownloadState::Failed => "FAILED",
    }
}

/// Default full list of quality presets shown before a video is probed.
pub fn all_ytdlp_presets() -> Vec<YtDlpPreset> {
    vec![
        YtDlpPreset::Best,
        YtDlpPreset::P1080,
        YtDlpPreset::P720,
        YtDlpPreset::Audio,
    ]
}

impl DownloadView {
    /// Transfer progress in `0.0..=1.0` (estimates from per-segment totals when size is unknown).
    pub fn progress_fraction(&self) -> f32 {
        if let Some(total) = self.total_bytes.filter(|t| *t > 0) {
            return (self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32;
        }
        if !self.segments.is_empty() {
            let total: u64 = self
                .segments
                .iter()
                .map(|s| s.end_byte.saturating_sub(s.start_byte).saturating_add(1))
                .sum();
            if total > 0 {
                let done: u64 = self
                    .segments
                    .iter()
                    .map(|s| {
                        s.downloaded_bytes
                            .min(s.end_byte.saturating_sub(s.start_byte) + 1)
                    })
                    .sum();
                return (done as f64 / total as f64).clamp(0.0, 1.0) as f32;
            }
        }
        0.0
    }

    /// Estimated seconds remaining, if total size and speed are known.
    pub fn eta_seconds(&self) -> Option<u64> {
        let total = self.total_bytes?;
        if self.bytes_per_sec == 0 || self.downloaded_bytes >= total {
            return None;
        }
        Some((total - self.downloaded_bytes) / self.bytes_per_sec)
    }

    /// Whether this item is actively transferring.
    pub fn is_active(&self) -> bool {
        matches!(
            self.state,
            DownloadState::Downloading | DownloadState::Extracting | DownloadState::Queued
        )
    }

    /// Plain-English status line shown on cards.
    pub fn status_text(&self) -> String {
        if let Some(note) = &self.status_note {
            if !note.is_empty() {
                return note.clone();
            }
        }
        match self.state {
            DownloadState::Grabbed => match self.badge {
                Badge::Online => "Ready to download".to_string(),
                Badge::Offline => "Offline — host is unreachable".to_string(),
                Badge::LoginRequired => {
                    "Login required — this link needs a signed-in session".to_string()
                }
                Badge::CaptchaRequired => {
                    "Captcha required — open the link in a browser".to_string()
                }
                Badge::RateLimited => "Rate limited — try again later".to_string(),
                Badge::Unsupported => "Unsupported link format".to_string(),
                Badge::Checking => "Checking link…".to_string(),
                Badge::None => "Staged in Grabber".to_string(),
            },
            DownloadState::Queued => "Queued".to_string(),
            DownloadState::Downloading => "Downloading".to_string(),
            DownloadState::Paused => "Paused".to_string(),
            DownloadState::PausedQuota => {
                "Paused — Mega limit reached; toggle VPN or wait to resume".to_string()
            }
            DownloadState::Extracting => "Extracting archive…".to_string(),
            DownloadState::PasswordNeeded => {
                "Password needed — enter the archive password to extract".to_string()
            }
            DownloadState::Completed => "Completed".to_string(),
            DownloadState::Failed => self
                .error
                .clone()
                .unwrap_or_else(|| "Failed — retry to continue".to_string()),
        }
    }
}

/// View of a grouped package (Grabber, Downloads, or Completed).
#[derive(Debug, Clone, PartialEq)]
pub struct PackageView {
    pub id: PackageId,
    pub name: String,
    pub dest_dir: PathBuf,
    pub auto_extract: bool,
    pub source: SourceKind,
    /// Worst availability badge across grabbed items.
    pub badge: Badge,
    /// Extraction outcome label (e.g. `Extracted 12 files`).
    pub extraction_note: Option<String>,
    /// True when the user explicitly chose a destination folder for this package.
    pub custom_dest_dir: bool,
    /// Category label auto-applied at staging time (e.g. `Compressed`), if any.
    pub category_label: Option<String>,
    /// RFC 3339 UTC timestamp when this package was created.
    pub created_at: String,
    /// RFC 3339 UTC timestamp when this package was last updated.
    pub updated_at: String,
    pub downloads: Vec<DownloadView>,
}

/// Extracts a clean lowercase hostname from a URL (stripping a leading `www.`).
pub fn extract_source_host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    let host = parsed.host_str()?.trim().to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let stripped = host.strip_prefix("www.").unwrap_or(&host);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// Formats an RFC 3339 timestamp into local `YYYY-MM-DD HH:MM`.
pub fn format_local_timestamp(rfc3339: &str) -> Option<String> {
    let trimmed = rfc3339.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = chrono::DateTime::parse_from_rfc3339(trimmed).ok()?;
    Some(
        parsed
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

impl PackageView {
    /// Returns the distinct source host label across the package's downloads.
    pub fn source_host(&self) -> Option<String> {
        let mut hosts: Vec<String> = Vec::new();
        for download in &self.downloads {
            if let Some(host) = extract_source_host(&download.url) {
                if !hosts.contains(&host) {
                    hosts.push(host);
                }
            }
        }
        match hosts.len() {
            0 => None,
            1 => Some(hosts.remove(0)),
            n => Some(format!("{} +{}", hosts[0], n - 1)),
        }
    }

    /// Returns the latest raw RFC 3339 completion/update timestamp for sorting.
    pub fn sort_timestamp(&self) -> &str {
        if self.all_completed() {
            self.downloads
                .iter()
                .map(|d| d.updated_at.as_str())
                .filter(|s| !s.is_empty())
                .max()
                .unwrap_or(self.updated_at.as_str())
        } else {
            self.created_at.as_str()
        }
    }

    /// Formats the package's display timestamp (completion time when completed, else created time).
    pub fn display_timestamp(&self) -> Option<String> {
        format_local_timestamp(self.sort_timestamp())
            .or_else(|| format_local_timestamp(&self.updated_at))
            .or_else(|| format_local_timestamp(&self.created_at))
    }
    /// Sum of known file sizes.
    pub fn total_bytes(&self) -> u64 {
        self.downloads.iter().filter_map(|d| d.total_bytes).sum()
    }

    /// Sum of downloaded bytes.
    pub fn downloaded_bytes(&self) -> u64 {
        self.downloads.iter().map(|d| d.downloaded_bytes).sum()
    }

    /// Aggregate progress in `0.0..=1.0`.
    pub fn progress_fraction(&self) -> f32 {
        let total = self.total_bytes();
        if total > 0 {
            return (self.downloaded_bytes() as f64 / total as f64).clamp(0.0, 1.0) as f32;
        }
        if self.downloads.is_empty() {
            return 0.0;
        }
        let sum: f32 = self.downloads.iter().map(|d| d.progress_fraction()).sum();
        sum / self.downloads.len() as f32
    }

    /// Combined live speed across all files in the package.
    pub fn bytes_per_sec(&self) -> u64 {
        self.downloads.iter().map(|d| d.bytes_per_sec).sum()
    }

    /// True when every downloaded item reached `Completed`.
    pub fn all_completed(&self) -> bool {
        !self.downloads.is_empty()
            && self
                .downloads
                .iter()
                .all(|d| d.state == DownloadState::Completed)
    }

    /// True when every item is still in `Grabbed` state.
    pub fn all_grabbed(&self) -> bool {
        !self.downloads.is_empty()
            && self
                .downloads
                .iter()
                .all(|d| d.state == DownloadState::Grabbed)
    }

    /// True when any item in the package is waiting for an archive password.
    pub fn password_needed(&self) -> bool {
        self.downloads
            .iter()
            .any(|d| d.state == DownloadState::PasswordNeeded)
    }

    /// True when any item is in an active transfer state.
    pub fn is_active(&self) -> bool {
        self.downloads.iter().any(|d| d.is_active())
    }
}

/// Active resolver bundle entry rendered in the Resolvers view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolverEntryView {
    pub id: String,
    pub version: String,
    pub domains: Vec<String>,
    pub source: String,
}

/// Resolver bundle status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryView {
    pub bundle_version: String,
    pub entries: Vec<ResolverEntryView>,
    pub update_note: Option<String>,
    pub signing_key_provisioned: bool,
}

impl RegistryView {
    /// Whether a compile-time signing key is present.
    pub fn key_note(&self) -> String {
        if self.signing_key_provisioned {
            "Signed bundle verification ready".to_string()
        } else {
            "Signing key not provisioned in this dev build — embedded baseline only".to_string()
        }
    }

    /// Whether the build was compiled with a public key.
    pub fn compiled_key_present() -> bool {
        EMBEDDED_PUBLIC_KEY_HEX
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    }
}

/// Status of one on-demand media tool.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolView {
    pub available: bool,
    pub origin: Option<String>,
    pub path: Option<PathBuf>,
}

impl ToolView {
    /// Status text for the tool row.
    pub fn summary(&self) -> String {
        match (&self.path, &self.origin) {
            (Some(path), Some(origin)) => format!("{} [{}]", path.display(), origin),
            _ => "Not installed".to_string(),
        }
    }
}

/// On-demand media tools status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolsView {
    pub yt_dlp: ToolView,
    pub ffmpeg: ToolView,
}

impl ToolsView {
    /// True when `yt-dlp` is available.
    pub fn has_ytdlp(&self) -> bool {
        self.yt_dlp.available
    }
}

/// Filesystem locations displayed in Settings and the status check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PathsView {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub resolvers_dir: PathBuf,
    pub tools_dir: PathBuf,
    pub is_portable: bool,
}

/// Per-browser `HKCU` native-messaging registration status shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserHostEntryView {
    pub browser: String,
    pub registered: bool,
    pub points_to_expected: bool,
    pub manifest_path: Option<String>,
}

/// Live browser extension host registration status and fixed extension IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserHostView {
    pub host_exe: PathBuf,
    pub manifest_dir: PathBuf,
    pub entries: Vec<BrowserHostEntryView>,
    pub chromium_extension_id: String,
    pub firefox_extension_id: String,
    pub status_note: Option<String>,
}

impl Default for BrowserHostView {
    fn default() -> Self {
        Self {
            host_exe: PathBuf::new(),
            manifest_dir: PathBuf::new(),
            entries: observerdl_native_host::registration::BrowserKind::ALL
                .iter()
                .map(|browser| BrowserHostEntryView {
                    browser: browser.display_name().to_string(),
                    registered: false,
                    points_to_expected: false,
                    manifest_path: None,
                })
                .collect(),
            chromium_extension_id:
                observerdl_native_host::registration::CHROMIUM_EXTENSION_ID.to_string(),
            firefox_extension_id: observerdl_core::branding::FIREFOX_EXTENSION_ID.to_string(),
            status_note: None,
        }
    }
}

impl BrowserHostView {
    /// Converts live registration status into the UI snapshot view.
    pub fn from_status(
        status: &observerdl_native_host::registration::RegistrationStatus,
        note: Option<String>,
    ) -> Self {
        Self {
            host_exe: status.host_exe.clone(),
            manifest_dir: status.manifest_dir.clone(),
            entries: status
                .entries
                .iter()
                .map(|entry| BrowserHostEntryView {
                    browser: entry.browser.display_name().to_string(),
                    registered: entry.registered,
                    points_to_expected: entry.points_to_expected,
                    manifest_path: entry.manifest_path.as_ref().map(|path| path.display().to_string()),
                })
                .collect(),
            chromium_extension_id:
                observerdl_native_host::registration::CHROMIUM_EXTENSION_ID.to_string(),
            firefox_extension_id: observerdl_core::branding::FIREFOX_EXTENSION_ID.to_string(),
            status_note: note,
        }
    }

    /// True when every supported browser key points at the current host executable.
    pub fn all_registered(&self) -> bool {
        !self.entries.is_empty()
            && self
                .entries
                .iter()
                .all(|entry| entry.registered && entry.points_to_expected)
    }

    /// Human-readable status for one browser row.
    pub fn row_status(&self, entry: &BrowserHostEntryView) -> &'static str {
        if entry.registered && entry.points_to_expected {
            "REGISTERED"
        } else if entry.registered {
            "STALE — RE-REGISTER"
        } else {
            "NOT REGISTERED"
        }
    }
}

/// Complete snapshot sent from the coordinator to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct UiSnapshot {
    pub packages: Vec<PackageView>,
    pub settings: Settings,
    /// Redacted BYO proxy URLs (never plaintext credentials).
    pub proxies: Vec<String>,
    /// Number of currently healthy proxies in the pool.
    pub proxies_healthy: usize,
    pub registry: RegistryView,
    pub tools: ToolsView,
    pub paths: PathsView,
    pub browser_host: BrowserHostView,
    pub aggregate_speed_bps: u64,
    pub engine_state: EngineState,
    pub log: Vec<LogEntry>,
    pub toasts: Vec<ToastMessage>,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            packages: Vec::new(),
            settings: Settings::default(),
            proxies: Vec::new(),
            proxies_healthy: 0,
            registry: RegistryView::default(),
            tools: ToolsView::default(),
            paths: PathsView::default(),
            browser_host: BrowserHostView::default(),
            aggregate_speed_bps: 0,
            engine_state: EngineState::Idle,
            log: Vec::new(),
            toasts: Vec::new(),
        }
    }
}

impl UiSnapshot {
    /// Count of packages with at least one `Grabbed` download.
    pub fn grabber_count(&self) -> usize {
        self.packages
            .iter()
            .filter(|p| {
                p.downloads
                    .iter()
                    .any(|d| d.state == DownloadState::Grabbed)
            })
            .count()
    }

    /// Count of packages currently in Downloads (not grabbed, not fully completed).
    pub fn downloads_count(&self) -> usize {
        self.packages
            .iter()
            .filter(|p| {
                !p.all_grabbed()
                    && p.downloads.iter().any(|d| {
                        !matches!(d.state, DownloadState::Grabbed | DownloadState::Completed)
                    })
            })
            .count()
    }

    /// Count of packages completed (and history still present).
    pub fn completed_count(&self) -> usize {
        self.packages.iter().filter(|p| p.all_completed()).count()
    }

    /// Packages belonging to the Grabber view.
    pub fn grabber_packages(&self) -> Vec<&PackageView> {
        self.packages
            .iter()
            .filter(|p| {
                p.downloads
                    .iter()
                    .any(|d| d.state == DownloadState::Grabbed)
            })
            .collect()
    }

    /// Packages belonging to the Downloads view.
    pub fn download_packages(&self) -> Vec<&PackageView> {
        self.packages
            .iter()
            .filter(|p| {
                !p.all_grabbed()
                    && p.downloads.iter().any(|d| {
                        !matches!(d.state, DownloadState::Grabbed | DownloadState::Completed)
                    })
            })
            .collect()
    }

    /// Packages belonging to the Completed view.
    pub fn completed_packages(&self) -> Vec<&PackageView> {
        self.packages.iter().filter(|p| p.all_completed()).collect()
    }

    /// Recomputes aggregate speed and engine state from package views.
    pub fn recompute_aggregates(&mut self) {
        self.aggregate_speed_bps = self.packages.iter().map(|p| p.bytes_per_sec()).sum();
        let active = self.packages.iter().any(|p| {
            p.downloads.iter().any(|d| {
                matches!(
                    d.state,
                    DownloadState::Downloading | DownloadState::Extracting
                )
            })
        });
        let quota = self.packages.iter().any(|p| {
            p.downloads
                .iter()
                .any(|d| d.state == DownloadState::PausedQuota)
        });
        let paused = self
            .packages
            .iter()
            .any(|p| p.downloads.iter().any(|d| d.state == DownloadState::Paused));
        self.engine_state = if active {
            EngineState::Active
        } else if quota {
            EngineState::QuotaPaused
        } else if paused {
            EngineState::Paused
        } else {
            EngineState::Idle
        };
    }
}

/// Formats a byte count in compact human units.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Formats a transfer rate.
pub fn format_speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        "0 B/s".to_string()
    } else {
        format!("{}/s", format_bytes(bytes_per_sec))
    }
}

/// Formats an optional ETA as `mm:ss` or `h:mm:ss`.
pub fn format_eta(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes_speeds_and_etas() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.50 KiB");
        assert_eq!(format_bytes(15 * 1024 * 1024), "15.0 MiB");
        assert_eq!(format_speed(0), "0 B/s");
        assert_eq!(format_eta(65), "01:05");
        assert_eq!(format_eta(3661), "1:01:01");
    }

    #[test]
    fn package_progress_and_counts_work() {
        let snapshot = UiSnapshot {
            packages: vec![PackageView {
                id: PackageId(1),
                name: "pkg".into(),
                dest_dir: PathBuf::from("C:/tmp"),
                auto_extract: true,
                source: SourceKind::Direct,
                badge: Badge::Online,
                extraction_note: None,
                custom_dest_dir: false,
                category_label: None,
                created_at: "2026-12-21T12:00:00Z".into(),
                updated_at: "2026-12-21T12:05:00Z".into(),
                downloads: vec![DownloadView {
                    id: DownloadId(1),
                    package_id: PackageId(1),
                    filename: "a.bin".into(),
                    url: "https://example.test/a.bin".into(),
                    backend: BackendKind::HttpSegmented,
                    state: DownloadState::Downloading,
                    total_bytes: Some(1000),
                    downloaded_bytes: 250,
                    bytes_per_sec: 100,
                    segments: vec![],
                    error: None,
                    badge: Badge::Online,
                    source: SourceKind::Direct,
                    preset: YtDlpPreset::Best,
                    available_presets: Vec::new(),
                    status_note: None,
                    selected: true,
                    created_at: "2026-12-21T12:00:00Z".into(),
                    updated_at: "2026-12-21T12:05:00Z".into(),
                }],
            }],
            ..UiSnapshot::default()
        };
        assert_eq!(snapshot.downloads_count(), 1);
        assert_eq!(snapshot.completed_count(), 0);
        assert_eq!(snapshot.packages[0].progress_fraction(), 0.25);
        assert_eq!(snapshot.packages[0].downloads[0].eta_seconds(), Some(7));
        assert_eq!(
            snapshot.packages[0].source_host().as_deref(),
            Some("example.test")
        );
    }

    #[test]
    fn extracts_source_host_and_formats_rfc3339_timestamps() {
        assert_eq!(
            extract_source_host("https://www.GitHub.com/Crvzs/ObserverDL/releases"),
            Some("github.com".to_string())
        );
        assert_eq!(
            extract_source_host("https://pixeldrain.com/u/abc123"),
            Some("pixeldrain.com".to_string())
        );
        assert_eq!(
            extract_source_host("https://mega.nz/file/abc#key"),
            Some("mega.nz".to_string())
        );
        assert_eq!(extract_source_host("not-a-url"), None);
        assert_eq!(extract_source_host(""), None);

        let formatted = format_local_timestamp("2026-12-21T12:34:56Z").unwrap();
        assert_eq!(formatted.len(), 16);
        assert!(formatted.starts_with("2026-12-2"));
        assert!(formatted.contains(':'));
        assert_eq!(format_local_timestamp("invalid"), None);
        assert_eq!(format_local_timestamp(""), None);
    }
}
