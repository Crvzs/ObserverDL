//! Deterministic offline fixtures for `--screenshot-state <state>` captures.

use std::path::PathBuf;

use observerdl_core::model::{BackendKind, DownloadId, DownloadState, PackageId, SegmentState};
use observerdl_core::settings::{CategoryFolders, Settings};
use observerdl_resolvers::YtDlpPreset;

use crate::snapshot::{
    Badge, BrowserHostEntryView, BrowserHostView, DownloadView, LogEntry, LogLevel, PackageView,
    PathsView, RegistryView, ResolverEntryView, SourceKind, ToolView, ToolsView, UiSnapshot, View,
};

/// Fixture bundle returned for a screenshot state.
#[derive(Debug, Clone)]
pub struct Fixture {
    pub snapshot: UiSnapshot,
    pub view: View,
    pub drawer_open: bool,
    pub selected_download: Option<DownloadId>,
}

/// Builds the fixture for one of the six documented screenshot states.
pub fn fixture_for_state(state: &str) -> Fixture {
    match state.trim().to_ascii_lowercase().as_str() {
        "grabber" => grabber_fixture(),
        "downloads" => downloads_fixture(false),
        "completed" => completed_fixture(),
        "resolvers" => resolvers_fixture(),
        "settings" => settings_fixture(),
        "drawer" => downloads_fixture(true),
        _ => grabber_fixture(),
    }
}

/// Snapshot states supported by `--screenshot-state`.
pub const SCREENSHOT_STATES: [&str; 6] = [
    "grabber",
    "downloads",
    "completed",
    "resolvers",
    "settings",
    "drawer",
];

fn base_settings() -> Settings {
    let default_download_dir = PathBuf::from(r"C:\Users\Alex\Downloads");
    Settings {
        max_connections_per_file: 8,
        min_split_bytes: 1_048_576,
        global_speed_limit_bps: None,
        default_download_dir: default_download_dir.clone(),
        auto_sort_by_category: true,
        category_folders: CategoryFolders::for_base_dir(&default_download_dir),
        auto_check_updates: false,
        clipboard_watch: false,
        minimize_to_tray_on_close: true,
        launch_on_startup: false,
        confirm_browser_downloads: true,
        auto_extract_archives: true,
        delete_archives_after_extract: false,
        proxy_pool_apply_to_http: false,
        encrypted_proxies: Vec::new(),
    }
}

fn base_paths() -> PathsView {
    PathsView {
        config_dir: PathBuf::from(r"C:\Users\Alex\AppData\Roaming\ObserverDL"),
        data_dir: PathBuf::from(r"C:\Users\Alex\AppData\Roaming\ObserverDL"),
        resolvers_dir: PathBuf::from(r"C:\Users\Alex\AppData\Roaming\ObserverDL\resolvers"),
        tools_dir: PathBuf::from(r"C:\Users\Alex\AppData\Roaming\ObserverDL\tools"),
        is_portable: false,
    }
}

fn registry_fixture() -> RegistryView {
    let entries = vec![
        ("mediafire", "1.2.0", vec!["mediafire.com"]),
        ("gofile", "1.1.0", vec!["gofile.io"]),
        (
            "pixeldrain",
            "1.3.0",
            vec!["pixeldrain.com", "pixeldrain.net"],
        ),
        (
            "google_drive",
            "1.0.0",
            vec!["drive.google.com", "docs.google.com"],
        ),
        ("1fichier", "1.1.0", vec!["1fichier.com"]),
    ]
    .into_iter()
    .map(|(id, version, domains)| ResolverEntryView {
        id: id.to_string(),
        version: version.to_string(),
        domains: domains.into_iter().map(str::to_string).collect(),
        source: "embedded".to_string(),
    })
    .collect();
    RegistryView {
        bundle_version: "2026.12.16".to_string(),
        entries,
        update_note: None,
        signing_key_provisioned: RegistryView::compiled_key_present(),
    }
}

fn tools_fixture() -> ToolsView {
    ToolsView {
        yt_dlp: ToolView {
            available: true,
            origin: Some("PATH".to_string()),
            path: Some(PathBuf::from(r"C:\Tools\yt-dlp.exe")),
        },
        ffmpeg: ToolView {
            available: false,
            origin: None,
            path: None,
        },
    }
}

fn log_fixture() -> Vec<LogEntry> {
    vec![
        LogEntry {
            timestamp: "14:02:08".into(),
            level: LogLevel::Info,
            message: "Loaded offline resolver baseline 2026.12.16 (5 scripts)".into(),
        },
        LogEntry {
            timestamp: "14:02:09".into(),
            level: LogLevel::Info,
            message: "Staged 4 link(s) into Grabber from pasted text".into(),
        },
        LogEntry {
            timestamp: "14:02:11".into(),
            level: LogLevel::Warn,
            message: "mediafire resolver reported RateLimited for Field_Notes_Complete.zip".into(),
        },
        LogEntry {
            timestamp: "14:02:14".into(),
            level: LogLevel::Info,
            message: "Mega folder \"Hollow Crown — Season 1\" resolved (4 files)".into(),
        },
    ]
}

fn base_snapshot() -> UiSnapshot {
    UiSnapshot {
        packages: Vec::new(),
        settings: base_settings(),
        proxies: Vec::new(),
        proxies_healthy: 0,
        registry: registry_fixture(),
        tools: tools_fixture(),
        paths: base_paths(),
        browser_host: BrowserHostView {
            host_exe: PathBuf::from(r"C:\Users\Alex\AppData\Local\ObserverDL\observerdl-native-host.exe"),
            manifest_dir: PathBuf::from(r"C:\Users\Alex\AppData\Roaming\observerdl\ObserverDL\native-host"),
            entries: observerdl_native_host::registration::BrowserKind::ALL
                .iter()
                .map(|browser| BrowserHostEntryView {
                    browser: browser.display_name().to_string(),
                    registered: matches!(
                        browser,
                        observerdl_native_host::registration::BrowserKind::Chrome
                            | observerdl_native_host::registration::BrowserKind::Firefox
                    ),
                    points_to_expected: matches!(
                        browser,
                        observerdl_native_host::registration::BrowserKind::Chrome
                            | observerdl_native_host::registration::BrowserKind::Firefox
                    ),
                    manifest_path: None,
                })
                .collect(),
            chromium_extension_id:
                observerdl_native_host::registration::CHROMIUM_EXTENSION_ID.to_string(),
            firefox_extension_id: observerdl_core::branding::FIREFOX_EXTENSION_ID.to_string(),
            status_note: None,
        },
        aggregate_speed_bps: 0,
        engine_state: crate::snapshot::EngineState::Idle,
        log: log_fixture(),
        toasts: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn item(
    id: i64,
    pkg: i64,
    filename: &str,
    backend: BackendKind,
    state: DownloadState,
    total_bytes: Option<u64>,
    downloaded_bytes: u64,
    bytes_per_sec: u64,
    source: SourceKind,
    badge: Badge,
) -> DownloadView {
    DownloadView {
        id: DownloadId(id),
        package_id: PackageId(pkg),
        filename: filename.to_string(),
        url: format!("https://example.invalid/{}", filename.replace(' ', "_")),
        backend,
        state,
        total_bytes,
        downloaded_bytes,
        bytes_per_sec,
        segments: Vec::new(),
        error: None,
        badge,
        source,
        preset: YtDlpPreset::Best,
        available_presets: if backend == BackendKind::YtDlp {
            crate::snapshot::all_ytdlp_presets()
        } else {
            Vec::new()
        },
        status_note: None,
        selected: true,
        created_at: "2026-12-21T14:02:00Z".into(),
        updated_at: "2026-12-21T14:15:00Z".into(),
    }
}

fn segmented_item(
    id: i64,
    pkg: i64,
    filename: &str,
    total: u64,
    downloaded: u64,
    speed: u64,
) -> DownloadView {
    let mut view = item(
        id,
        pkg,
        filename,
        BackendKind::HttpSegmented,
        DownloadState::Downloading,
        Some(total),
        downloaded,
        speed,
        SourceKind::Direct,
        Badge::Online,
    );
    let count = 8u32;
    let chunk = total / u64::from(count);
    let mut remaining = downloaded;
    for index in 0..count {
        let start = u64::from(index) * chunk;
        let end = if index + 1 == count {
            total.saturating_sub(1)
        } else {
            start + chunk - 1
        };
        let len = end - start + 1;
        let take = remaining.min(len);
        remaining -= take;
        view.segments.push(SegmentState {
            index,
            start_byte: start,
            end_byte: end,
            downloaded_bytes: take,
            done: take >= len,
        });
    }
    view
}

fn grabber_fixture() -> Fixture {
    let mut snapshot = base_snapshot();
    let downloads_dir = snapshot.settings.default_download_dir.clone();

    let pkg1 = PackageId(1);
    let season_files: [(&str, u64, bool); 8] = [
        ("Season 1/Disc 01/Episode_01.mkv", 2_523_000_000, true),
        ("Season 1/Disc 01/Episode_02.mkv", 2_373_000_000, true),
        ("Season 1/Disc 01/Episode_03.mkv", 2_620_000_000, true),
        ("Season 1/Disc 01/Episode_04.mkv", 2_410_000_000, true),
        ("Season 1/Disc 02/Episode_05.mkv", 2_480_000_000, true),
        ("Season 1/Disc 02/Episode_06.mkv", 2_530_000_000, true),
        ("Season 1/Extras/Behind_the_Scenes.zip", 193_000_000, false),
        ("Season 1/Extras/Deleted_Scenes.zip", 84_000_000, false),
    ];
    let mut season = Vec::new();
    for (offset, (name, size, selected)) in season_files.into_iter().enumerate() {
        let mut view = item(
            11 + offset as i64,
            pkg1.0,
            name,
            BackendKind::Mega,
            DownloadState::Grabbed,
            Some(size),
            0,
            0,
            SourceKind::MegaFolder,
            Badge::Online,
        );
        view.selected = selected;
        if offset == 1 {
            view.status_note = Some("Ready to download".into());
        }
        season.push(view);
    }
    snapshot.packages.push(PackageView {
        id: pkg1,
        name: "Hollow Crown — Season 1".into(),
        dest_dir: downloads_dir.clone(),
        auto_extract: true,
        source: SourceKind::MegaFolder,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T14:02:00Z".into(),
        updated_at: "2026-12-21T14:15:00Z".into(),
        downloads: season,
    });

    let pkg2 = PackageId(2);
    let mut rate_limited = item(
        21,
        pkg2.0,
        "Field_Notes_Complete.zip",
        BackendKind::HttpSegmented,
        DownloadState::Grabbed,
        Some(1_525_000_000),
        0,
        0,
        SourceKind::Hoster,
        Badge::RateLimited,
    );
    rate_limited.status_note =
        Some("Rate limited by mediafire — wait a few minutes, then start the download".into());
    snapshot.packages.push(PackageView {
        id: pkg2,
        name: "Field_Notes_Complete.zip".into(),
        dest_dir: downloads_dir.join("Compressed"),
        auto_extract: true,
        source: SourceKind::Hoster,
        badge: Badge::RateLimited,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: Some("Compressed".into()),
        created_at: "2026-12-21T14:05:00Z".into(),
        updated_at: "2026-12-21T14:05:00Z".into(),
        downloads: vec![rate_limited],
    });

    let pkg3 = PackageId(3);
    let mut video = item(
        31,
        pkg3.0,
        "Kestrel — Live at the Conservatory.mp4",
        BackendKind::YtDlp,
        DownloadState::Grabbed,
        Some(327_000_000),
        0,
        0,
        SourceKind::Video,
        Badge::Online,
    );
    video.preset = YtDlpPreset::P1080;
    snapshot.packages.push(PackageView {
        id: pkg3,
        name: "Kestrel — Live at the Conservatory".into(),
        dest_dir: downloads_dir.join("Videos"),
        auto_extract: true,
        source: SourceKind::Video,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: Some("Videos".into()),
        created_at: "2026-12-21T14:08:00Z".into(),
        updated_at: "2026-12-21T14:08:00Z".into(),
        downloads: vec![video],
    });

    let pkg4 = PackageId(4);
    let custom = item(
        41,
        pkg4.0,
        "Brand_Kit.zip",
        BackendKind::HttpSegmented,
        DownloadState::Grabbed,
        Some(48_000_000),
        0,
        0,
        SourceKind::Direct,
        Badge::Online,
    );
    snapshot.packages.push(PackageView {
        id: pkg4,
        name: "Brand_Kit.zip".into(),
        dest_dir: PathBuf::from(r"C:\Users\Alex\Work\Brand Kit"),
        auto_extract: true,
        source: SourceKind::Direct,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: true,
        category_label: None,
        created_at: "2026-12-21T14:10:00Z".into(),
        updated_at: "2026-12-21T14:10:00Z".into(),
        downloads: vec![custom],
    });

    snapshot.recompute_aggregates();
    Fixture {
        snapshot,
        view: View::Grabber,
        drawer_open: false,
        selected_download: None,
    }
}

fn downloads_fixture(drawer_open: bool) -> Fixture {
    let mut snapshot = base_snapshot();
    let downloads_dir = snapshot.settings.default_download_dir.clone();

    let pkg10 = PackageId(10);
    let active = segmented_item(
        101,
        pkg10.0,
        "Obsidian_Atlas_v2.iso",
        4_294_967_296,
        1_932_735_283,
        25_800_000,
    );
    snapshot.packages.push(PackageView {
        id: pkg10,
        name: "Obsidian_Atlas_v2.iso".into(),
        dest_dir: downloads_dir.clone(),
        auto_extract: false,
        source: SourceKind::Direct,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T13:45:00Z".into(),
        updated_at: "2026-12-21T14:12:00Z".into(),
        downloads: vec![active],
    });

    let pkg11 = PackageId(11);
    let mut quota = item(
        111,
        pkg11.0,
        "Vault/Part_A.mkv",
        BackendKind::Mega,
        DownloadState::PausedQuota,
        Some(2_147_483_648),
        1_288_490_189,
        0,
        SourceKind::MegaFolder,
        Badge::Online,
    );
    quota.segments = vec![
        SegmentState {
            index: 0,
            start_byte: 0,
            end_byte: 536_870_911,
            downloaded_bytes: 536_870_912,
            done: true,
        },
        SegmentState {
            index: 1,
            start_byte: 536_870_912,
            end_byte: 1_073_741_823,
            downloaded_bytes: 536_870_912,
            done: true,
        },
        SegmentState {
            index: 2,
            start_byte: 1_073_741_824,
            end_byte: 2_147_483_647,
            downloaded_bytes: 214_748_365,
            done: false,
        },
    ];
    let mut quota_part = item(
        112,
        pkg11.0,
        "Vault/Part_B.mkv",
        BackendKind::Mega,
        DownloadState::PausedQuota,
        Some(1_073_741_824),
        0,
        0,
        SourceKind::MegaFolder,
        Badge::Online,
    );
    quota_part.status_note = Some("Waiting for network change to resume".into());
    snapshot.packages.push(PackageView {
        id: pkg11,
        name: "Vault Archive".into(),
        dest_dir: downloads_dir.clone(),
        auto_extract: false,
        source: SourceKind::MegaFolder,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T13:10:00Z".into(),
        updated_at: "2026-12-21T13:58:00Z".into(),
        downloads: vec![quota, quota_part],
    });

    let pkg12 = PackageId(12);
    let mut locked = item(
        121,
        pkg12.0,
        "Family_Photos_Encrypted.zip",
        BackendKind::HttpSegmented,
        DownloadState::PasswordNeeded,
        Some(2_576_980_377),
        2_576_980_377,
        0,
        SourceKind::Direct,
        Badge::Online,
    );
    locked.error = Some("Password required".into());
    snapshot.packages.push(PackageView {
        id: pkg12,
        name: "Family_Photos_Encrypted.zip".into(),
        dest_dir: downloads_dir,
        auto_extract: true,
        source: SourceKind::Direct,
        badge: Badge::Online,
        extraction_note: Some("Password needed".into()),
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T12:30:00Z".into(),
        updated_at: "2026-12-21T13:20:00Z".into(),
        downloads: vec![locked],
    });

    snapshot.recompute_aggregates();
    Fixture {
        snapshot,
        view: View::Downloads,
        drawer_open,
        selected_download: if drawer_open {
            Some(DownloadId(101))
        } else {
            None
        },
    }
}

fn completed_fixture() -> Fixture {
    let mut snapshot = base_snapshot();
    let downloads_dir = snapshot.settings.default_download_dir.clone();

    let pkg20 = PackageId(20);
    let mut done = item(
        201,
        pkg20.0,
        "Blueprints_Pack.zip",
        BackendKind::HttpSegmented,
        DownloadState::Completed,
        Some(155_189_248),
        155_189_248,
        0,
        SourceKind::Direct,
        Badge::Online,
    );
    done.segments = vec![SegmentState {
        index: 0,
        start_byte: 0,
        end_byte: 155_189_247,
        downloaded_bytes: 155_189_248,
        done: true,
    }];
    snapshot.packages.push(PackageView {
        id: pkg20,
        name: "Blueprints_Pack.zip".into(),
        dest_dir: downloads_dir.clone(),
        auto_extract: true,
        source: SourceKind::Direct,
        badge: Badge::Online,
        extraction_note: Some("Extracted 24 files".into()),
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-20T18:10:00Z".into(),
        updated_at: "2026-12-20T18:14:00Z".into(),
        downloads: vec![done],
    });

    let pkg21 = PackageId(21);
    let mut photos = Vec::new();
    for (offset, name) in [
        "Vacation_Photos/Day 1/Beach.zip",
        "Vacation_Photos/Day 2/Hike.zip",
        "Vacation_Photos/Day 3/Street.zip",
    ]
    .into_iter()
    .enumerate()
    {
        photos.push(item(
            210 + offset as i64,
            pkg21.0,
            name,
            BackendKind::Mega,
            DownloadState::Completed,
            Some(1_100_000_000),
            1_100_000_000,
            0,
            SourceKind::MegaFolder,
            Badge::Online,
        ));
    }
    snapshot.packages.push(PackageView {
        id: pkg21,
        name: "Vacation Photos".into(),
        dest_dir: downloads_dir.clone(),
        auto_extract: true,
        source: SourceKind::MegaFolder,
        badge: Badge::Online,
        extraction_note: Some("Extracted 3 archives · 61 files".into()),
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T09:00:00Z".into(),
        updated_at: "2026-12-21T09:42:00Z".into(),
        downloads: photos,
    });

    let pkg22 = PackageId(22);
    let mut video = item(
        221,
        pkg22.0,
        "Lecture 04 — Distributed Systems.mp4",
        BackendKind::YtDlp,
        DownloadState::Completed,
        Some(1_717_986_918),
        1_717_986_918,
        0,
        SourceKind::Video,
        Badge::Online,
    );
    video.preset = YtDlpPreset::P1080;
    snapshot.packages.push(PackageView {
        id: pkg22,
        name: "Lecture Series 1080p".into(),
        dest_dir: downloads_dir,
        auto_extract: true,
        source: SourceKind::Video,
        badge: Badge::Online,
        extraction_note: None,
        custom_dest_dir: false,
        category_label: None,
        created_at: "2026-12-21T11:20:00Z".into(),
        updated_at: "2026-12-21T11:36:00Z".into(),
        downloads: vec![video],
    });

    snapshot.recompute_aggregates();
    Fixture {
        snapshot,
        view: View::Completed,
        drawer_open: false,
        selected_download: None,
    }
}

fn resolvers_fixture() -> Fixture {
    let mut snapshot = base_snapshot();
    snapshot.registry.update_note =
        Some("Manual checks fetch a signed bundle from GitHub Releases.".into());
    snapshot.recompute_aggregates();
    Fixture {
        snapshot,
        view: View::Resolvers,
        drawer_open: false,
        selected_download: None,
    }
}

fn settings_fixture() -> Fixture {
    let mut snapshot = base_snapshot();
    snapshot.settings.global_speed_limit_bps = Some(10 * 1024 * 1024);
    snapshot.proxies = vec![
        "http://127.0.0.1:8080".to_string(),
        "socks5://alex:<redacted>@203.0.113.7:1080".to_string(),
    ];
    snapshot.proxies_healthy = 2;
    snapshot.settings.proxy_pool_apply_to_http = false;
    snapshot.recompute_aggregates();
    Fixture {
        snapshot,
        view: View::Settings,
        drawer_open: false,
        selected_download: None,
    }
}
